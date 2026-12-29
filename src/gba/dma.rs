//! DMA channels 0-3: element deadlines interleaved with the CPU and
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

    // A non-interrupting DMA can change a polled flag without waking the
    // CPU. Include adjacent regions when the destination steps toward RAM;
    // repeated transfers can cross a boundary on a later trigger.
    pub(crate) fn may_write_work_ram(&self) -> bool {
        self.channel.iter().any(|ch| {
            ch.reg & REG_ENABLE != 0
                && match ch.next_dest >> 24 {
                    2 | 3 => true,
                    1 => matches!(dest_control(ch.reg), 0 | 3),
                    4 => dest_control(ch.reg) == 1,
                    _ => false,
                }
        })
    }

    /// Cycles from now until the first element of the armed channel, if any.
    pub fn first_element(&self, sys: &System) -> Option<i64> {
        self.active
            .map(|channel| self.channel[channel].when - sys.timeline.now())
    }

    fn schedule(&mut self, sys: &mut System, channel: usize, elapsed: i64) {
        let ch = &mut self.channel[channel];
        if timing(ch.reg) == TIMING_CUSTOM && matches!(channel, 1 | 2) {
            ch.reg = fifo_control(ch.reg);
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
        #[cfg(feature = "profile")]
        crate::profile::dma(crate::profile::Counter::ScalarDma, 1, u64::from(width));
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
    // The address registers are masked on write, but a running transfer
    // can step into unmapped space. Only the base bus cycle applies there.
    if region >= wait.seq32.len() {
        return 0;
    }
    match (width, first) {
        (4, true) => i64::from(wait.nonseq32[region]),
        (4, false) => i64::from(wait.seq32[region]),
        (_, true) => i64::from(wait.nonseq16[region]),
        (_, false) => i64::from(wait.seq16[region]),
    }
}

/// Coalesce sequential video writes while no device can observe the bus.
/// The first element (non-sequential waits) and last (finish delay) still
/// take the normal path, as do all transfers with competing DMA channels.
pub(super) fn video_burst(sys: &mut System) -> bool {
    let Some(index) = sys.dma.active else {
        profile_detail!(DmaInactive);
        return false;
    };
    let ch = sys.dma.channel[index];
    // Attribute only the first failed guard, not every ineligible condition.
    if !sys.cpu_blocked
        || ch.next_count < 3
        || ch.next_count >= ch.count
        || ch.reg & REG_ENABLE == 0
    {
        profile_detail!(DmaBoundary);
        return false;
    }
    if src_control(ch.reg) != 0 || dest_control(ch.reg) != 0 {
        profile_detail!(DmaControl);
        return false;
    }
    if ch.when != sys.timeline.now() {
        profile_detail!(DmaTiming);
        return false;
    }
    if sys.dma.channel.iter().filter(|c| c.next_count != 0).count() != 1 {
        profile_detail!(DmaCompetition);
        return false;
    }
    let source = ch.next_source;
    let dest = ch.next_dest;
    let width = width(ch.reg);
    if (source | dest) & (width - 1) != 0 || !matches!(dest >> 24, 5..=7) {
        profile_detail!(DmaAddress);
        return false;
    }
    let cycles = 2
        + element_wait(sys, (source >> 24) as usize, width, false)
        + element_wait(sys, (dest >> 24) as usize, width, false);
    // DMA loses ties to every other device. Only the start of an element
    // must precede the deadline, not the release of the bus.
    let until = sys.timeline.next(0).unwrap_or(i64::MAX);
    if until <= cycles {
        profile_detail!(DmaDeadline);
        return false;
    }
    let count = i64::from(ch.next_count - 1).min(1 + (until - 1) / cycles);
    let bytes = count as u32 * width;
    let Some(data) = sys.copy_to_video(source, dest, bytes) else {
        profile_detail!(DmaSpan);
        return false;
    };
    let value = if width == 4 {
        crate::memory::read_u32(data, bytes - 4)
    } else {
        u32::from(crate::memory::read_u16(data, bytes - 2)) * 0x1_0001
    };
    #[cfg(feature = "profile")]
    crate::profile::dma(
        crate::profile::Counter::BurstDma,
        count as u64,
        u64::from(bytes),
    );
    sys.bus = value;
    sys.dma.transfer_register = value;
    sys.dma_pc = sys.cpu_pc;
    let ch = &mut sys.dma.channel[index];
    ch.next_source += bytes;
    ch.next_dest += bytes;
    ch.next_count -= count as u32;
    ch.when += count * cycles;
    // Leave time at the last write, with the bus still occupied.
    sys.timeline.advance((count - 1) * cycles);
    sys.timeline.schedule_at(Event::Dma, ch.when);
    true
}

// Sound DMA overrides destination stepping and transfer width.
fn fifo_control(reg: u16) -> u16 {
    (reg & !(3 << 5)) | (2 << 5) | (1 << 10)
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
        // CNT_H can be rewritten while armed. Apply the FIFO overrides
        // to the transfer without changing the register readback.
        #[cfg(feature = "profile")]
        crate::profile::add(crate::profile::Counter::FifoDma, 1);
        ch.reg = fifo_control(ch.reg);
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

    // Stop at the second element, after the non-sequential waits.
    fn pending_copy(source: u32, dest: u32, control: u16) -> crate::gba::Gba {
        let mut gba = crate::gba::Gba::new((0..64).collect());
        let sys = &mut gba.sys;
        sys.timeline = crate::timeline::Timeline::new();
        sys.mem.iwram[..64].copy_from_slice(&sys.mem.rom);
        sys.mem.ewram[..64].copy_from_slice(&sys.mem.rom);
        sys.mem.vram[..64].copy_from_slice(&sys.mem.rom);
        gba.cpu.cycles = 0;
        sys.dma.write_sad(3, source);
        sys.dma.write_dad(3, dest);
        sys.dma.write_count(3, 8);
        sys.dma_write_control(3, REG_ENABLE | control, &mut gba.cpu);
        sys.timeline.advance(DMA_START_DELAY);
        assert_eq!(sys.timeline.pop_due(), Some((Event::Dma, 0)));
        sys.dma_service(&mut gba.cpu, 0);
        sys.timeline.advance(sys.timeline.next(0).unwrap());
        assert_eq!(sys.timeline.pop_due(), Some((Event::Dma, 0)));
        gba
    }

    #[test]
    fn split_source_writes_keep_the_offset_until_the_region_is_set() {
        let mut gba = crate::gba::Gba::new(vec![]);
        gba.cpu.cycles = 0;
        let sys = &mut gba.sys;
        let dma = 0x0400_0000 + io::DMA0SAD_LO + io::DMA_SPACING;
        sys.mem.iwram[0x24..0x28].copy_from_slice(&[1, 2, 3, 4]);
        sys.write16(&mut gba.cpu, dma, 0x24);
        assert_eq!(sys.dma.channel[1].source, 0); // Not yet a valid region.
        sys.write16(&mut gba.cpu, dma + 2, 0x0300);
        sys.write32(&mut gba.cpu, dma + 4, 0x0200_0000);
        sys.write32(&mut gba.cpu, dma + 8, 0x8400_0001);
        sys.timeline.advance(DMA_START_DELAY);
        gba.fire_due();
        assert_eq!(&gba.sys.mem.ewram[..4], &[1, 2, 3, 4]);
    }

    #[test]
    fn incrementing_past_the_game_pak_window_keeps_clocking_dma() {
        let mut gba = pending_copy(0x0300_0000, 0x0fff_fffc, 1 << 10);
        let sys = &mut gba.sys;
        sys.dma_service(&mut gba.cpu, 0);
        assert_eq!(sys.dma.channel[3].next_count, 6);
        assert_eq!(sys.bus, 0x0706_0504);
        assert_eq!(sys.timeline.until(Event::Dma, 0), Some(2));
    }

    #[test]
    fn video_bursts_match_single_steps_before_and_on_device_deadlines() {
        for (source, dest, control, cycles) in [
            (0x0300_0000, 0x0500_0000, 0, 2),
            (0x0200_0000, 0x0600_0010, 0, 4),
            (0x0300_0000, 0x0700_0000, 1 << 10, 2),
            (0x0800_0000, 0x0600_0000, 1 << 10, 8),
            (0x0600_0000, 0x0600_a000, 0, 2),
            (0x0600_0020, 0x0600_0000, 1 << 10, 4),
        ] {
            for (deadline, steps) in [(cycles, 1), (2 * cycles, 2), (2 * cycles + 1, 3), (100, 6)] {
                let mut burst = pending_copy(source, dest, control);
                let mut scalar = pending_copy(source, dest, control);
                for gba in [&mut burst, &mut scalar] {
                    gba.sys.timeline.schedule(Event::Timer0, deadline, 0);
                }
                burst.handle_event(Event::Dma, 0);
                let sys = &mut scalar.sys;
                for i in 0..steps {
                    if i > 0 {
                        sys.timeline.advance(cycles);
                        assert_eq!(sys.timeline.pop_due(), Some((Event::Dma, 0)));
                    }
                    sys.dma_service(&mut scalar.cpu, 0);
                }
                let actual = &mut burst.sys;
                assert_eq!(actual.timeline.now(), sys.timeline.now());
                assert_eq!(actual.timeline.until(Event::Dma, 0), Some(cycles));
                assert_eq!(actual.dma, sys.dma);
                assert_eq!(actual.bus, sys.bus);
                assert_eq!(actual.dma_pc, sys.dma_pc);
                assert_eq!(actual.cpu_blocked, sys.cpu_blocked);
                assert_eq!(actual.mem.palette, sys.mem.palette);
                assert_eq!(actual.mem.vram, sys.mem.vram);
                assert_eq!(actual.mem.oam, sys.mem.oam);
                for clock in [&mut actual.timeline, &mut sys.timeline] {
                    clock.advance(clock.next(0).unwrap());
                }
                assert_eq!(actual.timeline.pop_due(), sys.timeline.pop_due());
            }
        }
    }

    #[cfg(feature = "profile")]
    #[test]
    fn profile_counts_elements_on_both_sides_of_the_burst() {
        let mut gba = pending_copy(0x0300_0000, 0x0600_0000, 1 << 10);
        let (_, counts) = crate::profile::capture(|| {
            assert!(video_burst(&mut gba.sys));
            gba.sys.timeline.advance(gba.sys.timeline.next(0).unwrap());
            assert_eq!(gba.sys.timeline.pop_due(), Some((Event::Dma, 0)));
            gba.sys.dma_service(&mut gba.cpu, 0);
        });
        let counts: std::collections::BTreeMap<_, _> = counts.collect();
        assert_eq!(counts["dist.dma.element.video_burst"], 6);
        assert_eq!(counts["dist.dma.element.scalar"], 1);
        assert_eq!(counts["dma.bytes"], 28);
    }

    #[cfg(feature = "profile-detail")]
    #[test]
    fn rejected_bursts_report_only_the_first_failed_guard() {
        for (source, dest, control, expected) in [
            (0x0300_0000, 0x0400_00a0, 2 << 7, "address_control"),
            (0x0300_0000, 0x0400_00a0, 0, "address"),
            (0x0300_7ff8, 0x0600_0000, 0, "span"),
        ] {
            let mut gba = pending_copy(source, dest, control);
            let (burst, counts) = crate::profile::capture(|| video_burst(&mut gba.sys));
            assert!(!burst);
            let nonzero: Vec<_> = counts.filter(|(_, n)| *n != 0).collect();
            assert_eq!(
                nonzero,
                [(format!("dist.dma.reject.{expected}").as_str(), 1)]
            );
        }
    }

    #[test]
    fn bursts_reject_competition_side_effects_and_discontinuous_spans() {
        for (source, dest, control) in [
            (0x0300_7ff8, 0x0600_0000, 0),      // IWRAM wrap
            (0x0800_0038, 0x0600_0000, 0),      // ROM end
            (0x0d00_0000, 0x0600_0000, 0),      // EEPROM
            (0x0300_0000, 0x0601_7ff8, 0),      // VRAM mirror
            (0x0601_7ff8, 0x0600_0000, 0),      // mirrored VRAM source
            (0x0600_0000, 0x0600_0004, 0),      // forward overlap
            (0x0602_0000, 0x0600_0004, 0),      // overlap through an alias
            (0x0300_0000, 0x0400_00a0, 0),      // FIFO
            (0x0300_0000, 0x0600_0000, 2 << 7), // fixed source
            (0x0300_0000, 0x0600_0000, 2 << 5), // fixed destination
        ] {
            let mut gba = pending_copy(source, dest, control);
            assert!(!video_burst(&mut gba.sys));
        }
        let mut gba = pending_copy(0x0300_0000, 0x0600_0000, 0);
        gba.sys.dma_write_control(0, REG_ENABLE, &mut gba.cpu);
        assert_eq!(gba.sys.timeline.pop_due(), Some((Event::Dma, 0)));
        assert!(!video_burst(&mut gba.sys));
    }

    #[test]
    fn irq_refill_keeps_an_in_flight_copy_on_the_single_step_path() {
        let mut gba = pending_copy(0x0300_0000, 0x0600_0000, 0);
        let now = gba.sys.timeline.now();
        gba.cpu.cycles = 2;
        gba.handle_event(Event::Dma, 0);
        assert_eq!(gba.sys.timeline.now(), now);
        assert_eq!(gba.sys.dma.channel[3].next_count, 6);
        assert_eq!(gba.sys.timeline.next(0), Some(2));
    }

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

    #[test]
    fn hblank_sees_the_same_partial_scanline_with_burst_and_scalar_dma() {
        use crate::gba::video::color565;
        // pending_copy has written pixel 0; pixel 1 is due now, and the
        // rest cost two cycles each. Video wins a tie with the next pixel.
        for deadline in 3..=13 {
            let setup = || {
                let mut gba = pending_copy(0x0300_0000, 0x0600_0000, 0);
                gba.sys.mem.vram[2..64].fill(0);
                gba.sys.video.vcount = 0;
                gba.sys.write16(&mut gba.cpu, 0x0400_0000, 0x0403);
                gba.sys.timeline.schedule(Event::Video, deadline, 0);
                gba
            };
            let mut burst = setup();
            let mut scalar = setup();
            for (gba, batch) in [(&mut burst, true), (&mut scalar, false)] {
                let mut event = Event::Dma;
                loop {
                    if batch || event != Event::Dma {
                        gba.handle_event(event, 0);
                    } else {
                        gba.sys.dma_service(&mut gba.cpu, 0);
                    }
                    if event == Event::Video {
                        break;
                    }
                    let clock = &mut gba.sys.timeline;
                    clock.advance(clock.next(0).unwrap());
                    let (next, late) = clock.pop_due().unwrap();
                    assert_eq!(late, 0);
                    event = next;
                }
            }
            assert_eq!(burst.sys.timeline.now(), scalar.sys.timeline.now());
            assert_eq!(burst.sys.timeline.next(0), scalar.sys.timeline.next(0));
            assert_eq!(burst.sys.dma, scalar.sys.dma);
            assert_eq!(burst.sys.bus, scalar.sys.bus);
            assert_eq!(burst.sys.mem.vram, scalar.sys.mem.vram);
            assert_eq!(burst.sys.video.output, scalar.sys.video.output);
            let pixels = 1 + (deadline as usize).div_ceil(2);
            let row = &burst.sys.video.output;
            assert_eq!(
                row[pixels - 1],
                color565(crate::memory::read_u16(
                    &burst.sys.mem.iwram,
                    2 * (pixels as u32 - 1)
                ))
            );
            assert_eq!(row[pixels], 0);
        }
    }
}
