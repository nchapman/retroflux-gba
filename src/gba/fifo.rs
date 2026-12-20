//! Timer-clocked Direct Sound channels.

use super::{System, dma, io};

const WORDS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stream {
    words: [u32; WORDS],
    head: usize,
    queued: usize,
    // Bytes already fetched from the queue survive a FIFO reset.
    pending: u32,
    remaining: u8,
    sample: i8,
    dma: Option<usize>,
}

crate::state::record!(Fifo { streams });
crate::state::record!(Stream { words, head, queued, pending, remaining, sample, dma }
    check |s| s.head < WORDS && s.queued < WORDS && s.remaining <= 4 && s.dma.is_none_or(|i| i < 4));

impl Stream {
    fn push(&mut self, word: u32) -> u32 {
        self.words[(self.head + self.queued) % WORDS] = word;
        // The pin uses wrapping cursors: a complete lap looks empty.
        self.queued = (self.queued + 1) % WORDS;
        self.words[(self.head + self.queued) % WORDS]
    }

    fn clock(&mut self, latch: bool) -> Option<usize> {
        let refill = if self.queued < 4 { self.dma } else { None };
        if self.remaining == 0 && self.queued != 0 {
            self.pending = self.words[self.head];
            self.remaining = 4;
            self.head = (self.head + 1) % WORDS;
            self.queued -= 1;
        }
        if latch {
            self.sample = self.pending as i8;
        }
        self.pending >>= 8;
        self.remaining = self.remaining.saturating_sub(1);
        refill
    }
}

/// Direct Sound A and B queues and their timer-held output samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fifo {
    streams: [Stream; 2],
}

impl Fifo {
    /// Left and right contributions before bias/clipping. Half gain gives two
    /// mixer units per signed PCM step, full gain gives four.
    pub fn levels(&self, control: u16) -> (i32, i32) {
        let mut left = 0;
        let mut right = 0;
        for (index, stream) in self.streams.iter().enumerate() {
            let gain = if control & (4 << index) == 0 { 2 } else { 4 };
            let sample = gain * i32::from(stream.sample);
            let routing = control >> (8 + 4 * index);
            if routing & 2 != 0 {
                left += sample;
            }
            if routing & 1 != 0 {
                right += sample;
            }
        }
        (left, right)
    }

    pub(super) fn reset(&mut self, control: u16) {
        for (index, stream) in self.streams.iter_mut().enumerate() {
            if control & (0x0800 << (4 * index)) != 0 {
                stream.head = 0;
                stream.queued = 0;
            }
        }
    }

    pub(super) fn bind(&mut self, index: usize, channel: usize) {
        self.streams[index].dma = Some(channel);
    }

    /// Return the next slot's contents for subsequent partial I/O writes.
    pub(super) fn write(&mut self, index: usize, value: u32) -> u32 {
        self.streams[index].push(value)
    }
}

pub(super) fn overflow(sys: &mut System, timer: usize, late: i64, elapsed: i64) {
    if timer > 1 || sys.reg(io::SOUNDCNT_X) & 0x80 == 0 {
        return;
    }
    // Instruction overshoot or IRQ refill can exhaust the DAC block. The
    // FIFO still consumes a byte, but no slot can latch its value.
    let latch = !sys
        .timeline
        .until(crate::timeline::Event::Audio, elapsed)
        .is_some_and(|delay| delay <= 0 && (late > 0 || elapsed > 0));
    let control = sys.reg(io::SOUNDCNT_HI);
    for index in 0..2 {
        let routing = control >> (8 + 4 * index);
        if routing & 3 != 0
            && usize::from(routing >> 2 & 1) == timer
            && let Some(channel) = sys.audio.fifo.streams[index].clock(latch)
        {
            dma::run_fifo(sys, channel, index, late);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{arm::Cpu, gba::System, timeline::Event};

    const CONTROL: u32 = 0x0400_0082;
    const MASTER: u32 = 0x0400_0084;
    const A: u32 = 0x0400_00A0;
    const B: u32 = 0x0400_00A4;

    fn levels(sys: &System) -> (i32, i32) {
        sys.audio.fifo.levels(sys.reg(0x82))
    }

    #[test]
    fn fifo_clocks_signed_samples_and_cascaded_timer() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write32(&mut cpu, A, 0x7F01_FF80);
        sys.write32(&mut cpu, B, 0x0204_0803);
        sys.write16(&mut cpu, MASTER, 0x80);
        sys.write16(&mut cpu, CONTROL, 0x7304);
        sys.write32(&mut cpu, 0x0400_0104, 0x0084_FFFF);
        for expected in [-512 + 6, -4 + 16, 4 + 8, 508 + 4, 0] {
            sys.timer_tick(0, 0);
            assert_eq!(levels(&sys), (expected, expected));
        }
    }

    #[test]
    fn fifo_partial_writes_reset_and_routing() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, MASTER, 0x80);
        sys.write16(&mut cpu, A, 0x0605);
        sys.write16(&mut cpu, A + 2, 0x4321);
        sys.write8(&mut cpu, B + 1, 0xFE);
        sys.write16(&mut cpu, CONTROL, 0x1008);
        sys.timer_tick(0, 0);
        assert_eq!(levels(&sys), (0, 0));
        sys.write16(&mut cpu, CONTROL, 0x1208);
        sys.timer_tick(0, 0);
        assert_eq!(levels(&sys), (10, -8));
        sys.write16(&mut cpu, CONTROL, 0x1A08);
        assert_eq!(levels(&sys), (10, -8));
        sys.timer_tick(0, 0);
        assert_eq!(levels(&sys), (12, 0));
        for _ in 0..6 {
            sys.timer_tick(0, 0);
            assert_eq!(levels(&sys), (0, 0));
        }
    }

    #[test]
    fn fifo_wrapped_cursor_and_partial_write_use_the_next_slot() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, MASTER, 0x80);
        sys.write16(&mut cpu, CONTROL, 0x0100);
        sys.write32(&mut cpu, A, 0x8123_4567);
        for _ in 1..8 {
            sys.write32(&mut cpu, A, 0x1234_5678);
        }
        sys.timer_tick(0, 0);
        assert_eq!(levels(&sys), (0, 0));
        sys.write16(&mut cpu, A + 2, 0xFF02);
        for sample in [0x67, 0x45, 2, -1, 0] {
            sys.timer_tick(0, 0);
            assert_eq!(levels(&sys), (0, sample * 2));
        }
    }

    #[test]
    fn fifo_dma_uses_destination_not_channel_number() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, MASTER, 0x80);
        sys.write32(&mut cpu, 0x0400_00C0, B);
        sys.write16(&mut cpu, 0x0400_00C6, 0xB000);
        sys.write16(&mut cpu, CONTROL, 0x0300);
        sys.timer_tick(0, 0);
        assert_eq!(sys.dma.active, None);
        sys.write16(&mut cpu, CONTROL, 0x3000);
        sys.timer_tick(0, 0);
        assert_eq!(sys.dma.active, Some(1));
    }

    #[test]
    fn fifo_control_masks_reserved_and_reset_bits() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, CONTROL, 0xFFFF);
        assert_eq!(sys.read16(&cpu, CONTROL), 0x770F);
        sys.write8(&mut cpu, CONTROL + 1, 0x82);
        assert_eq!(sys.read16(&cpu, CONTROL), 0x020F);
    }

    #[test]
    fn fifo_dma_waits_for_routed_timer_then_moves_four_words() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.timeline.deschedule(Event::Audio);
        sys.write32(&mut cpu, 0x0300_0000, 0xFEDC_1122);
        sys.write32(&mut cpu, 0x0400_00C8, 0x0300_0000);
        sys.write32(&mut cpu, 0x0400_00CC, B);
        sys.write32(&mut cpu, 0x0400_00D0, 0xF200_0001);
        assert_eq!(sys.read16(&cpu, 0x0400_00D2), 0xF640);
        // Rewriting CNT_H while enabled must not let destination reload
        // walk the four words across adjacent I/O registers.
        sys.write16(&mut cpu, 0x0400_00D2, 0xF660);
        sys.write16(&mut cpu, CONTROL, 0x5000);
        sys.timer_tick(1, 0);
        assert_eq!(sys.dma.active, None);
        sys.write16(&mut cpu, MASTER, 0x80);
        sys.timer_tick(0, 0);
        assert_eq!(sys.dma.active, None);
        #[cfg(not(feature = "profile"))]
        sys.timer_tick(1, 2);
        #[cfg(feature = "profile")]
        {
            let (_, counts) = crate::profile::capture(|| sys.timer_tick(1, 2));
            let counts: std::collections::BTreeMap<_, _> = counts.collect();
            assert_eq!(counts["apu.fifo_dma_requests"], 1);
        }
        assert_eq!(sys.dma.active, Some(2));
        assert_eq!(sys.timeline.until(Event::Dma, 0), Some(-2));
        assert_eq!(sys.dma.channel[2].next_count, 4);
        assert_eq!(sys.read16(&cpu, 0x0400_00D2), 0xF660);
        for _ in 0..5 {
            let delay = sys.timeline.until(Event::Dma, 0).unwrap();
            sys.timeline.advance(delay.max(0));
            let (event, late) = sys.timeline.pop_due().unwrap();
            assert_eq!(event, Event::Dma);
            sys.dma_service(&mut cpu, late);
        }
        assert_eq!(sys.dma.active, None);
        assert_eq!(sys.dma.channel[2].next_source, 0x0300_0010);
        assert_eq!(sys.dma.channel[2].next_dest, B);
        assert_ne!(sys.reg(0x202) & 0x400, 0);
        sys.timer_tick(1, 0);
        assert_eq!(sys.dma.active, None);
        assert_eq!(levels(&sys), (0, 0x22 * 2));
        sys.timer_tick(1, 0);
        assert_eq!(levels(&sys), (0, 0x11 * 2));
        assert_eq!(sys.dma.active, Some(2));
    }
}
