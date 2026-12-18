//! DMA channels 0-3: one element per event, interleaved with the CPU and
//! other devices exactly like the hardware's bus arbitration.
//!
//! Enabling a channel arms its first element three cycles later and stops
//! the CPU's run at that point; each element then costs two internal cycles
//! plus the source and destination waits, and the CPU is blocked while a
//! transfer is in flight.

use super::{System, io};
use crate::timeline::Event;

const OFFSETS: [i32; 4] = [1, -1, 0, 1];
const TIMING_NOW: u16 = 0;
const TIMING_VBLANK: u16 = 1 << 12;
const TIMING_HBLANK: u16 = 2 << 12;
const TIMING_CUSTOM: u16 = 3 << 12;
const REG_REPEAT: u16 = 1 << 9;
const REG_IRQ: u16 = 1 << 14;
const REG_ENABLE: u16 = 1 << 15;
const DMA_START_DELAY: i64 = 3;

/// One DMA channel's programmed state.
#[derive(Clone, Copy, Debug, Default)]
pub struct Channel {
    /// Source address of the next element.
    pub source: u32,
    /// Destination address of the next element.
    pub dest: u32,
    /// Elements in one repetition.
    pub count: u32,
    /// CNT_H control word.
    pub reg: u16,
    /// Source address to restore for the next repetition.
    pub next_source: u32,
    /// Destination address to restore for the next repetition.
    pub next_dest: u32,
    /// Elements remaining in the running repetition; 0 when idle.
    pub next_count: u32,
    /// Absolute time of the next element.
    pub when: i64,
}

/// The four DMA channels and the transfer in flight.
#[derive(Clone, Copy, Debug)]
pub struct Dma {
    /// Channels 0-3, lowest first in priority.
    pub channel: [Channel; 4],
    /// Index of the channel whose element fires next.
    pub active: Option<usize>,
    /// Last value moved, visible on the bus.
    pub transfer_register: u32,
}

impl Default for Dma {
    fn default() -> Self {
        let mut dma = Self {
            channel: [Channel::default(); 4],
            active: None,
            transfer_register: 0,
        };
        // CNT_L powers up at zero, which encodes a full-length transfer.
        for index in 0..4 {
            dma.write_count(index, 0);
        }
        dma
    }
}

fn timing(reg: u16) -> u16 {
    reg & TIMING_CUSTOM
}

fn src_control(reg: u16) -> usize {
    (reg >> 7 & 3) as usize
}

fn dest_control(reg: u16) -> usize {
    (reg >> 5 & 3) as usize
}

fn width(reg: u16) -> u32 {
    2 << (reg >> 10 & 1)
}

impl Dma {
    /// CNT_SAD write: masks to a valid source, or zero when out of range.
    pub fn write_sad(&mut self, channel: usize, address: u32) -> u32 {
        let valid = address >= 0x0200_0000
            && !(channel == 0 && (0x0800_0000..0x0E00_0000).contains(&address));
        self.channel[channel].source = if valid { address & 0x0FFF_FFFE } else { 0 };
        self.channel[channel].source
    }

    /// CNT_DAD write: masks to a valid destination.
    pub fn write_dad(&mut self, channel: usize, address: u32) -> u32 {
        let address = address & 0x0FFF_FFFE;
        if channel == 3 || address < 0x0800_0000 {
            self.channel[channel].dest = address;
        }
        self.channel[channel].dest
    }

    /// CNT_L write: a zero count means the maximum for the channel.
    pub fn write_count(&mut self, channel: usize, count: u16) {
        self.channel[channel].count = match count {
            0 if channel == 3 => 0x1_0000,
            0 => 0x4000,
            count => u32::from(count),
        };
    }

    /// CNT_H write: arming a disabled channel starts it. `elapsed` is the
    /// CPU's cycle count at the write.
    pub(crate) fn write_control(
        &mut self,
        channel: usize,
        control: u16,
        sys: &mut System,
        elapsed: i64,
    ) -> u16 {
        let mask = if channel < 3 { 0xF7E0 } else { 0xFFE0 };
        let control = control & mask;
        let was_enabled = self.channel[channel].reg & REG_ENABLE != 0;
        self.channel[channel].reg = control;
        if !was_enabled && control & REG_ENABLE != 0 {
            let width = width(control);
            let ch = &mut self.channel[channel];
            ch.next_source = ch.source & !(width - 1);
            ch.next_dest = ch.dest & !(width - 1);
            self.schedule(sys, channel, elapsed);
            self.update(sys);
        }
        self.channel[channel].reg
    }

    /// Cycles from now until the first element of the armed channel, if any.
    pub fn first_element(&self, sys: &System) -> Option<i64> {
        self.active
            .map(|channel| self.channel[channel].when - sys.timeline.now())
    }

    fn schedule(&mut self, sys: &mut System, channel: usize, elapsed: i64) {
        let ch = &mut self.channel[channel];
        if timing(ch.reg) == TIMING_CUSTOM && matches!(channel, 1 | 2) {
            // Sound DMA overrides destination stepping and transfer width.
            ch.reg = (ch.reg & !(3 << 5)) | (2 << 5) | (1 << 10);
            for (index, port) in [io::FIFO_A_LO, io::FIFO_B_LO].into_iter().enumerate() {
                if ch.dest == 0x0400_0000 + port {
                    sys.audio.fifo.bind(index, channel);
                }
            }
        } else if timing(ch.reg) == TIMING_NOW {
            ch.when = sys.timeline.now() + elapsed + DMA_START_DELAY;
            ch.next_count = ch.count;
        }
    }

    /// Pick the armed channel with the earliest element and schedule it.
    fn update(&mut self, sys: &mut System) {
        self.update_after(sys, i64::MIN);
    }

    // No channel can start before the current element releases the bus.
    // Apply that delay while arbitrating, not in a separate scan per word.
    fn update_after(&mut self, sys: &mut System, bus_free: i64) {
        self.active = None;
        let mut earliest = i64::MAX;
        for (i, ch) in self.channel.iter_mut().enumerate() {
            if ch.reg & REG_ENABLE == 0 || ch.next_count == 0 {
                continue;
            }
            ch.when = ch.when.max(bus_free);
            if self.active.is_none() || ch.when < earliest {
                earliest = ch.when;
                self.active = Some(i);
            }
        }
        match self.active {
            Some(_) => {
                sys.dma_pc = sys.cpu_pc;
                sys.timeline.schedule_at(Event::Dma, earliest);
            }
            None => sys.cpu_blocked = false,
        }
    }

    /// The DMA event: move one element or finish the transfer.
    #[inline]
    pub(crate) fn service(&mut self, cpu: &mut crate::arm::Cpu, sys: &mut System, late: i64) {
        let Some(channel) = self.active else {
            return;
        };
        if self.channel[channel].next_count == self.channel[channel].count {
            // A higher-priority IRQ may have refilled the pipeline this tick.
            self.channel[channel].when = sys.sys_time(cpu);
        }
        if self.channel[channel].next_count & 0xF_FFFF != 0 {
            self.transfer_one(cpu, sys, channel);
        } else {
            self.finish(sys, channel, late);
        }
    }

    fn transfer_one(&mut self, cpu: &mut crate::arm::Cpu, sys: &mut System, channel: usize) {
        sys.cpu_blocked = true;
        let ch = self.channel[channel];
        let reg = ch.reg;
        let width = width(reg);
        let source = ch.next_source;
        let dest = ch.next_dest;
        let source_region = (source >> 24) as usize;
        let dest_region = (dest >> 24) as usize;
        let first = ch.next_count == ch.count;
        let cycles = 2
            + element_wait(sys, source_region, width, first)
            + element_wait(sys, dest_region, width, first);
        sys.performing_dma = true;
        if width == 4 {
            let value = if source != 0 {
                sys.read32(cpu, source)
            } else {
                self.transfer_register
            };
            self.transfer_register = value;
            sys.bus = value;
            sys.write32(cpu, dest, value);
        } else {
            if source != 0 {
                let value = sys.read16(cpu, source);
                self.transfer_register = u32::from(value) | u32::from(value) << 16;
            }
            let value = self.transfer_register as u16;
            if channel == 3 && sys.mem.eeprom_port(dest) {
                sys.mem
                    .save
                    .write_serial(value, ch.count, ch.next_count, sys.timeline.now());
            } else {
                sys.write16(cpu, dest, value);
            }
            sys.bus = self.transfer_register;
        }
        sys.performing_dma = false;
        let cartridge = (0x0800_0000..0x0E00_0000).contains(&source);
        let source_step = if cartridge && src_control(reg) < 3 {
            1
        } else {
            OFFSETS[src_control(reg)]
        };
        let dest_step = OFFSETS[dest_control(reg)];
        let remaining = ch.next_count - 1;
        let next_source = if source != 0 {
            source.wrapping_add((source_step * width as i32) as u32)
        } else {
            0
        };
        let next_dest = dest.wrapping_add((dest_step * width as i32) as u32);
        let when = ch.when + cycles;
        let ch = &mut self.channel[channel];
        ch.next_count = remaining;
        ch.next_source = next_source;
        ch.next_dest = next_dest;
        ch.when = when;
        if remaining == 0 {
            ch.next_count |= 0x8000_0000;
            if source_region < 8 || dest_region < 8 {
                ch.when += 2;
            }
        }
        self.update_after(sys, when);
    }

    fn finish(&mut self, sys: &mut System, channel: usize, late: i64) {
        let ch = &mut self.channel[channel];
        ch.next_count = 0;
        let reg = ch.reg;
        let no_repeat = reg & REG_REPEAT == 0
            || timing(reg) == TIMING_NOW
            || (channel == 3 && timing(reg) == TIMING_CUSTOM && sys.video.vcount == 161);
        if no_repeat {
            ch.reg &= !REG_ENABLE;
            let address = io::DMA0CNT_HI + channel as u32 * 12;
            sys.set_reg(address, sys.reg(address) & 0x7FE0);
        }
        if dest_control(reg) == 3 {
            ch.next_dest = ch.dest;
        }
        if reg & REG_IRQ != 0 {
            sys.raise_irq(1 << (8 + channel), late);
        }
        self.update(sys);
    }
}

fn element_wait(sys: &System, region: usize, width: u32, first: bool) -> i64 {
    let wait = &sys.mem.wait;
    match (width, first) {
        (4, true) => i64::from(wait.nonseq32[region]),
        (4, false) => i64::from(wait.seq32[region]),
        (_, true) => i64::from(wait.nonseq16[region]),
        (_, false) => i64::from(wait.seq16[region]),
    }
}

/// A sound request is already due at the timer overflow, not three cycles later.
pub(super) fn run_fifo(sys: &mut System, channel: usize, index: usize, late: i64) {
    let mut dma = sys.dma;
    let ch = &mut dma.channel[channel];
    let port = [io::FIFO_A_LO, io::FIFO_B_LO][index];
    if ch.reg & REG_ENABLE != 0
        && timing(ch.reg) == TIMING_CUSTOM
        && ch.next_dest == 0x0400_0000 + port
    {
        ch.when = sys.timeline.now() - late;
        ch.next_count = 4;
        dma.update(sys);
        sys.dma = dma;
    }
}

/// Start VBlank-timed channels.
pub fn run_vblank(sys: &mut System, cycles: i64) {
    run(sys, TIMING_VBLANK, cycles);
}

/// Start HBlank-timed channels.
pub fn run_hblank(sys: &mut System, cycles: i64) {
    run(sys, TIMING_HBLANK, cycles);
}

/// Start channel 3 when a video frame or capture begins.
pub fn run_display_start(sys: &mut System, cycles: i64) {
    let mut dma = sys.dma;
    if let Some(ch) = dma.channel.get_mut(3)
        && ch.reg & REG_ENABLE != 0
        && timing(ch.reg) == TIMING_CUSTOM
        && ch.next_count == 0
    {
        ch.when = sys.timeline.now() + DMA_START_DELAY + cycles;
        ch.next_count = ch.count;
        dma.update(sys);
    }
    sys.dma = dma;
}

fn run(sys: &mut System, trigger: u16, cycles: i64) {
    let mut dma = sys.dma;
    let mut found = false;
    for ch in &mut dma.channel {
        if ch.reg & REG_ENABLE != 0 && timing(ch.reg) == trigger && ch.next_count == 0 {
            ch.when = sys.timeline.now() + DMA_START_DELAY + cycles;
            ch.next_count = ch.count;
            found = true;
        }
    }
    if found {
        dma.update(sys);
    }
    sys.dma = dma;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contenders_share_the_bus_release_time_but_not_the_finish_delay() {
        let mut sys = System::new(vec![]);
        let mut cpu = crate::arm::Cpu::new();
        let mut dma = Dma::default();
        sys.timeline = crate::timeline::Timeline::new();
        for (channel, elapsed) in [(2, 0), (1, 1), (0, 1)] {
            dma.write_sad(channel, 0x0300_0000);
            dma.write_dad(channel, 0x0300_0010);
            dma.write_count(channel, 1);
            dma.write_control(channel, REG_ENABLE, &mut sys, elapsed);
        }
        sys.timeline.advance(3);
        assert_eq!(sys.timeline.pop_due(), Some((Event::Dma, 0)));
        assert_eq!(dma.active, Some(2));
        dma.service(&mut cpu, &mut sys, 0);
        // Two cycles for the element, then two more for channel 2 to finish.
        assert_eq!(dma.channel[2].when, 7);
        assert_eq!(dma.channel[1].when, 5);
        assert_eq!(dma.channel[0].when, 5);
        assert_eq!(dma.active, Some(0));
        assert_eq!(sys.timeline.next(0), Some(2));
    }

    #[test]
    fn enabling_before_the_first_count_write_transfers_the_channel_maximum() {
        for (index, expected) in [0x4000, 0x4000, 0x4000, 0x10000].into_iter().enumerate() {
            let mut sys = System::new(vec![]);
            let mut dma = Dma::default();
            dma.write_control(index, REG_ENABLE, &mut sys, 0);
            assert_eq!(dma.channel[index].next_count, expected);
            assert_eq!(dma.first_element(&sys), Some(DMA_START_DELAY));
        }
    }
}
