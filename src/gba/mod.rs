//! The system around the CPU: the bus, I/O registers, video, timers, DMA and
//! the event loop that interleaves them with instruction execution.
//!
//! Time is kept in CPU cycles since power-on. The CPU runs until its
//! `next_event` bound, then the event loop advances the timeline to
//! the earliest deadline, services every due device and hands the CPU a new
//! bound. Device callbacks see their lateness so they can keep their periods
//! absolute.

pub mod affine;
pub mod audio;
pub mod bios;
pub mod bus;
pub mod dma;
pub mod fifo;
pub mod io;
pub(crate) mod rtc;
pub mod save;
pub mod timers;
pub mod unpack;
pub mod video;

pub use bus::Block;

use crate::arm::{self, Cpu};
use crate::memory::Memory;
use crate::timeline::{Event, Timeline};

/// Visible screen width in pixels.
pub const WIDTH: usize = 240;
/// Visible screen height in pixels.
pub const HEIGHT: usize = 160;
/// 228 lines of 1232 cycles: the display pipeline's frame period.
pub const CYCLES_PER_FRAME: i64 = 280_896;
/// Frames per second as the reference declares it: the 16.78 MHz clock over
/// the frame period, rounded to single precision and widened.
pub const FRAME_RATE: f64 = ((1u64 << 24) as f32 / CYCLES_PER_FRAME as f32) as f64;
/// Delay between an interrupt request and the CPU taking it.
pub const IRQ_DELAY: i64 = 7;
/// Cartridge entry point.
pub const BASE_CART: u32 = 0x0800_0000;
/// KEYINPUT bits, in register order.
pub const KEY_A: u16 = 1 << 0;
/// B button (KEYINPUT bit).
pub const KEY_B: u16 = 1 << 1;
/// Select button (KEYINPUT bit).
pub const KEY_SELECT: u16 = 1 << 2;
/// Start button (KEYINPUT bit).
pub const KEY_START: u16 = 1 << 3;
/// D-pad right (KEYINPUT bit).
pub const KEY_RIGHT: u16 = 1 << 4;
/// D-pad left (KEYINPUT bit).
pub const KEY_LEFT: u16 = 1 << 5;
/// D-pad up (KEYINPUT bit).
pub const KEY_UP: u16 = 1 << 6;
/// D-pad down (KEYINPUT bit).
pub const KEY_DOWN: u16 = 1 << 7;
/// Right shoulder button (KEYINPUT bit).
pub const KEY_R: u16 = 1 << 8;
/// Left shoulder button (KEYINPUT bit).
pub const KEY_L: u16 = 1 << 9;
const IO_SIZE: usize = 0x400;

/// Devices and memory the CPU talks to.
pub struct System {
    /// Cartridge, work RAM, video memory and firmware.
    pub mem: Memory,
    /// Absolute-time event queue.
    pub timeline: Timeline,
    /// Raw I/O register file, 16-bit slots (side effects live in [`io`]).
    pub regs: [u16; IO_SIZE / 2],
    /// Display controller and the frame being presented.
    pub video: video::Video,
    /// Timers 0-3.
    pub timers: timers::Timers,
    /// Mixer output queue.
    pub audio: audio::Audio,
    /// DMA channels 0-3.
    pub dma: dma::Dma,
    /// Open-bus value: the word prefetched at the last event service.
    pub bus: u32,
    /// Last word prefetched from the firmware before leaving its region.
    pub bios_prefetch: u32,
    /// Cycle budget a stalling firmware service still owes.
    pub bios_stall: i32,
    /// Program counter of the last prefetch-buffer model update.
    pub last_prefetched_pc: u32,
    /// CPU halted by HALTCNT until an interrupt request.
    pub halted: bool,
    /// A device ended the frame early; the event loop returns.
    pub early_exit: bool,
    /// Active-low key state (bit set means released).
    pub keys: u16,
    pub(crate) keypad_match: Option<u16>,
    pub(crate) settings: crate::options::Settings,
    pub(crate) options_updated: bool,
    /// Program counter when the DMA in flight began, for open-bus reads.
    pub dma_pc: u32,
    /// Scratch PC for DMA arbitration. Keep zero outside callbacks for v4 states.
    pub cpu_pc: u32,
    /// True while a DMA element is being moved.
    pub performing_dma: bool,
    /// Set while a DMA transfer is in progress: the event loop spins without
    /// executing instructions.
    pub cpu_blocked: bool,
}

impl System {
    /// A machine at the firmware hand-off for a cartridge image (empty for
    /// none).
    pub fn new(rom: Vec<u8>) -> Self {
        let mut mem = Memory::new(rom);
        mem.bios.copy_from_slice(bios::image());
        let mut sys = Self {
            mem,
            timeline: Timeline::new(),
            regs: [0; IO_SIZE / 2],
            video: video::Video::new(),
            timers: timers::Timers::default(),
            audio: audio::Audio::default(),
            dma: dma::Dma::default(),
            bus: 0,
            bios_prefetch: 0,
            bios_stall: 0,
            last_prefetched_pc: 0,
            halted: false,
            early_exit: false,
            keys: 0x3FF,
            keypad_match: None,
            settings: crate::options::Settings::default(),
            options_updated: false,
            dma_pc: 0,
            cpu_pc: 0,
            performing_dma: false,
            cpu_blocked: false,
        };
        sys.reset_registers();
        sys
    }

    /// Power-on register defaults and the skipped-firmware video phase.
    fn reset_registers(&mut self) {
        self.regs.fill(0);
        self.set_reg(io::DISPCNT, 0x0080);
        self.set_reg(io::KEYINPUT, 0x3FF);
        self.set_reg(io::SOUNDBIAS, 0x0200);
        self.set_reg(io::RCNT, io::RCNT_INITIAL);
        for reg in [io::BG2PA, io::BG2PD, io::BG3PA, io::BG3PD] {
            self.set_reg(reg, 0x0100);
        }
        self.video.reset();
        self.set_reg(io::VCOUNT, self.video.vcount);
        self.timeline
            .schedule(Event::Video, video::SKIP_BIOS_DELAY, 0);
        self.timeline.schedule(Event::Audio, 0, 0);
        self.timeline
            .schedule(Event::Sequencer, audio::SEQUENCER_INTERVAL, 0);
        self.set_reg(io::POSTFLG, 1);
    }

    /// Raw 16-bit register slot at an I/O offset, without side effects.
    pub fn reg(&self, address: u32) -> u16 {
        self.regs[(address as usize & (IO_SIZE - 1)) >> 1]
    }

    /// Store a 16-bit register slot at an I/O offset, without side effects.
    pub fn set_reg(&mut self, address: u32, value: u16) {
        self.regs[(address as usize & (IO_SIZE - 1)) >> 1] = value;
    }

    /// CNT_H write: returns the stored control word. Arming a channel ends
    /// the CPU's run at its first element.
    pub fn dma_write_control(&mut self, channel: usize, control: u16, cpu: &mut Cpu) -> u16 {
        let mut dma = self.dma;
        self.cpu_pc = cpu.r[15];
        let stored = dma.write_control(channel, control, self, cpu.cycles);
        self.cpu_pc = 0;
        if let Some(first) = dma.first_element(self) {
            cpu.next_event = cpu.next_event.min(first);
        }
        self.dma = dma;
        stored
    }

    /// Fire the pending DMA element event.
    pub fn dma_service(&mut self, cpu: &mut Cpu, late: i64) {
        let mut dma = self.dma;
        self.cpu_pc = cpu.r[15];
        dma.service(cpu, self, late);
        self.cpu_pc = 0;
        self.dma = dma;
    }

    /// Fire timer `timer`'s overflow event.
    pub fn timer_tick(&mut self, timer: usize, late: i64) {
        self.timer_tick_after(timer, late, 0);
    }

    fn timer_tick_after(&mut self, timer: usize, late: i64, elapsed: i64) {
        if timer < 2 {
            let callback = self.timeline.now() + self.timeline.until(Event::Audio, 0).unwrap_or(0);
            let phase = callback % audio::SAMPLE_INTERVAL;
            // IRQ entry can refill the pipeline earlier in this same event
            // batch. The FIFO sees those cycles even though the timer keeps
            // its absolute overflow deadline.
            self.audio.before_timer(
                self.timeline.now() + elapsed - phase,
                self.reg(io::SOUNDBIAS),
                self.reg(io::SOUNDCNT_HI),
            );
        }
        let mut timers = self.timers;
        timers.tick(timer, self, late, elapsed);
        self.timers = timers;
    }

    /// Timer registers see time as the reference does: the scheduler's clock
    /// plus the cycles of the instruction in flight.
    pub fn timer_write_control(&mut self, timer: usize, control: u16, cpu: &Cpu) {
        let now = self.sys_time(cpu);
        let mut timers = self.timers;
        timers.write_control(timer, control, self, now);
        self.timers = timers;
    }

    /// TMCNT_L read.
    pub fn timer_read_counter(&mut self, timer: usize, cpu: &Cpu) -> u16 {
        let now = self.sys_time(cpu);
        let mut timers = self.timers;
        let value = timers.read_counter(timer, self, now);
        self.timers = timers;
        value
    }

    /// Time seen by devices during an instruction.
    pub fn sys_time(&self, cpu: &Cpu) -> i64 {
        self.timeline.now() + cpu.cycles
    }

    /// Raise an interrupt flag and arm the delayed CPU interrupt if enabled.
    pub fn raise_irq(&mut self, irq: u16, late: i64) {
        let flags = self.reg(io::IF) | irq;
        self.set_reg(io::IF, flags);
        self.test_irq(late);
    }

    /// Perform a firmware service: a high-level call, or the exception the
    /// firmware image handles.
    pub fn swi(&mut self, cpu: &mut Cpu, immediate: u8) {
        bios::swi(cpu, self, immediate);
    }

    /// An instruction can unmask an interrupt between event callbacks.
    pub(crate) fn test_cpu_irq(&mut self, cpu: &mut Cpu, late: i64) {
        self.test_irq(late - cpu.cycles);
        if let Some(when) = self.timeline.until(Event::Irq, 0) {
            cpu.next_event = cpu.next_event.min(when);
        }
    }

    /// Arm the IRQ event when IE and IF overlap. The delay is measured from
    /// the last event service and shortens by the requesting event's lateness.
    pub fn test_irq(&mut self, late: i64) {
        if self.reg(io::IE) & self.reg(io::IF) != 0 && !self.timeline.is_scheduled(Event::Irq) {
            self.timeline.schedule(Event::Irq, IRQ_DELAY - late, 0);
        }
    }
}

/// A complete machine.
pub struct Gba {
    /// The processor.
    pub cpu: Cpu,
    /// Memory, peripherals and the clock.
    pub sys: System,
    // Immutable download, distinct from both cartridge space and live EWRAM.
    pub(crate) download: Vec<u8>,
}

// mGBA 26b7884, GBAIsMB: small downloads share the cartridge header.
// Prefer an explicit second entry branch, then look for relocation literals
// in the startup code when that slot is empty or ambiguous.
fn is_multiboot(image: &[u8]) -> bool {
    if !(0xc4..=crate::memory::EWRAM_SIZE).contains(&image.len())
        || image[3] != 0xea
        || image[0xb2] != 0x96
    {
        return false;
    }
    let entry = u32::from_le_bytes(image[0xc0..0xc4].try_into().unwrap());
    if entry >> 24 == 0xea {
        match entry & 0xffffff {
            0 | 7 | 0x800000.. => return false,
            6 => {}
            _ => return true,
        }
    }
    let mut ram = false;
    let mut cart = 0;
    for word in image[0xc4..].as_chunks::<4>().0.iter().take(128) {
        match u32::from_le_bytes(*word) {
            0x0200_0000..=0x0201_ffff => ram = true,
            0x0800_0000..=0x0801_ffff => cart += 1,
            _ => {}
        }
    }
    ram && cart < 2
}

impl Gba {
    /// Start a cartridge or Multiboot download at the firmware hand-off.
    pub fn new(mut rom: Vec<u8>) -> Self {
        let download = if is_multiboot(&rom) {
            std::mem::take(&mut rom)
        } else {
            Vec::new()
        };
        let mut gba = Self {
            download,
            cpu: Cpu::new(),
            sys: System::new(rom),
        };
        gba.sys.mem.save.detect_backup(&gba.sys.mem.rom);
        gba.sys.mem.rtc = rtc::Rtc::detect(&gba.sys.mem.rom);
        gba.reset();
        gba
    }

    /// Reset to the firmware hand-off, repeating any Multiboot transfer.
    pub fn reset(&mut self) {
        let rom = std::mem::take(&mut self.sys.mem.rom);
        self.cpu = Cpu::new();
        let mut save = std::mem::take(&mut self.sys.mem.save);
        save.reset();
        let mut sys = System::new(rom);
        // The skipped-firmware reset clears palette and OAM but leaves VRAM
        // intact until software overwrites it. Only power-on starts with zeros.
        sys.mem.vram = std::mem::take(&mut self.sys.mem.vram);
        sys.audio.inherit_dac(&self.sys.audio);
        sys.settings = self.sys.settings;
        sys.options_updated = self.sys.options_updated;
        sys.mem.save = save;
        sys.mem.rtc = self.sys.mem.rtc.take();
        if let Some(rtc) = &mut sys.mem.rtc {
            rtc.reset();
        }
        self.sys = sys;
        if !self.download.is_empty() {
            // mGBA 26b7884 force-skips the firmware for downloads. No reset
            // instructions have set LR, raised carry or advanced the clock.
            self.sys.mem.ewram[..self.download.len()].copy_from_slice(&self.download);
            let entry = if self.sys.mem.ewram[0xc0..0xc4] == [0; 4] {
                0x0200_0000
            } else {
                0x0200_00c0
            };
            self.cpu.cpsr = arm::MODE_SYSTEM;
            self.cpu.jump(&mut self.sys, entry);
            return;
        }
        let entry = if self.sys.mem.rom_len() >= 0xC4 {
            BASE_CART
        } else {
            0x0200_0000
        };
        self.cpu.r[arm::LR] = entry;
        self.cpu.jump(&mut self.sys, entry);
        if entry == BASE_CART {
            // mGBA 26b7884 hle-bios.s resetBase: the cartridge branch
            // leaves the speculative LDR r1, [lr] on the protected BIOS bus.
            self.sys.bios_prefetch = 0xe59e_1000;
        }
        // The no-BIOS handoff precedes the first instruction, but the
        // free-running DAC already counts these startup cycles.
        self.cpu.cycles = 28;
        self.cpu.next_event = 0;
    }

    /// Apply pressed keys (KEYINPUT bits set means pressed).
    pub fn set_keys(&mut self, pressed: u16) {
        let keys = 0x3FF & !pressed;
        self.sys.keys = keys;
        self.sys.set_reg(io::KEYINPUT, keys);
        io::test_keypad_irq(&mut self.sys);
    }

    /// Run until the display enters VBlank of the next frame.
    pub fn run_frame(&mut self) {
        self.sys.video.frame_done = false;
        loop {
            arm::run(&mut self.cpu, &mut self.sys);
            self.process_events();
            if self.sys.video.frame_done || self.cpu.halted {
                break;
            }
        }
        self.sys.mem.save.finish_frame();
        let now = self.sys.sys_time(&self.cpu);
        if let Some(rtc) = &mut self.sys.mem.rtc {
            rtc.advance(now);
        }
    }

    /// Service every event due at or before the CPU's current cycle count.
    fn process_events(&mut self) {
        self.sys.bus = self.cpu.prefetch[1];
        if self.cpu.thumb() {
            self.sys.bus |= self.sys.bus << 16;
        }
        let mut next_event = self.cpu.next_event;
        while self.cpu.cycles >= next_event {
            self.cpu.next_event = i64::MAX;
            next_event = 0;
            loop {
                let advance = self.cpu.cycles.max(next_event);
                self.cpu.cycles = 0;
                self.sys.timeline.advance(advance);
                next_event = self.fire_due();
                if !self.sys.cpu_blocked || self.sys.early_exit {
                    break;
                }
            }
            self.cpu.next_event = next_event;
            if self.cpu.halted {
                self.cpu.cycles = next_event;
                if self.sys.reg(io::IME) & 1 == 0 || self.sys.reg(io::IE) == 0 {
                    break;
                }
            }
            if self.sys.early_exit {
                break;
            }
        }
        self.sys.early_exit = false;
        if self.sys.cpu_blocked {
            self.cpu.cycles = self.cpu.next_event;
        }
    }

    /// Pop due events in priority order; returns the time to the next deadline.
    fn fire_due(&mut self) -> i64 {
        // VBlank ends the frame after this batch. An instruction may also
        // have crossed an audio deadline, so finish all callbacks due now.
        while let Some((event, late)) = self.sys.timeline.pop_due() {
            self.handle_event(event, late);
        }
        self.sys.cpu_pc = 0;
        self.sys.timeline.next(0).unwrap_or(i64::MAX)
    }

    fn handle_event(&mut self, event: Event, late: i64) {
        // mGBA 26b7884 GBADMAUpdate captures the pipeline PC whenever it
        // schedules a beat, including video and timer-triggered requests.
        self.sys.cpu_pc = self.cpu.r[15];
        #[cfg(feature = "profile")]
        crate::profile::add(crate::profile::Counter::Events, 1);
        match event {
            Event::Irq => self.trigger_irq(),
            Event::Video => video::tick_after(&mut self.sys, late, self.cpu.cycles),
            Event::Dma => {
                if late != 0 || self.cpu.cycles != 0 || !dma::video_burst(&mut self.sys) {
                    self.sys.dma_service(&mut self.cpu, late);
                }
            }
            Event::Timer0 => self.sys.timer_tick_after(0, late, self.cpu.cycles),
            Event::Timer1 => self.sys.timer_tick_after(1, late, self.cpu.cycles),
            Event::Timer2 => self.sys.timer_tick(2, late),
            Event::Timer3 => self.sys.timer_tick(3, late),
            Event::Sequencer => {
                self.sys.audio.sequencer(
                    self.sys.sys_time(&self.cpu),
                    self.sys.reg(io::SOUNDBIAS),
                    self.sys.reg(io::SOUNDCNT_HI),
                );
                self.sys.timeline.schedule(
                    Event::Sequencer,
                    audio::SEQUENCER_INTERVAL - late,
                    self.cpu.cycles,
                );
            }
            Event::Audio => {
                let deadline = self.sys.timeline.now() - late;
                self.sys.audio.sample(
                    deadline - deadline % audio::SAMPLE_INTERVAL,
                    self.sys.reg(io::SOUNDBIAS),
                    self.sys.reg(io::SOUNDCNT_HI),
                );
                self.sys.timeline.schedule(
                    Event::Audio,
                    audio::SAMPLE_INTERVAL - late,
                    self.cpu.cycles,
                );
            }
        }
    }

    /// The delayed IRQ: wake the CPU and take the exception if maskable.
    fn trigger_irq(&mut self) {
        self.cpu.halted = false;
        let pending = self.sys.reg(io::IE) & self.sys.reg(io::IF) != 0;
        let enabled = self.sys.reg(io::IME) & 1 != 0 && self.cpu.cpsr & arm::PSR_I == 0;
        if pending && enabled {
            self.cpu.raise_irq(&mut self.sys);
        }
    }
}

#[cfg(test)]
mod deadlines;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiboot_with_empty_second_entry_starts_at_the_image_base() {
        let mut image = vec![0; 512];
        image[..4].copy_from_slice(&0xea00_0036u32.to_le_bytes()); // b 0x020000e0
        image[0xb2] = 0x96;
        let program = [
            0xe3a0_1301u32, // mov r1, #0x04000000
            0xe3a0_2502,    // mov r2, #0x00800000
            0xe581_2100,    // str r2, [r1, #0x100] (start timer 0)
            0xeaff_fffe,    // b .
            0x0200_00e0,    // relocation literal
        ];
        for (slot, word) in image[0xe0..].as_chunks_mut::<4>().0.iter_mut().zip(program) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        let mut gba = Gba::new(image);
        for _ in 0..2 {
            assert_eq!(gba.cpu.prefetch[0], 0xea00_0036);
            gba.run_frame();
            assert_eq!(gba.sys.timers.timer[0].last_event, 30);
            assert_eq!(gba.cpu.r[arm::LR], 0);
            assert_eq!(gba.cpu.cpsr, arm::MODE_SYSTEM);
            gba.sys.mem.ewram[0xc0] = 1;
            gba.reset();
        }
    }

    #[test]
    fn multiboot_reloads_the_download_into_work_ram_on_reset() {
        let mut image = vec![0; 512];
        image[3] = 0xea;
        image[0xb2] = 0x96;
        image[0xc0..0xc4].copy_from_slice(&0xea00_0008u32.to_le_bytes());
        let mut gba = Gba::new(image.clone());
        for _ in 0..2 {
            assert_eq!(&gba.sys.mem.ewram[..image.len()], image);
            assert!(gba.sys.mem.rom.is_empty());
            assert_eq!(gba.cpu.prefetch[0], 0xea00_0008);
            assert_eq!(gba.cpu.r[arm::LR], 0);
            assert_eq!(gba.cpu.cpsr, arm::MODE_SYSTEM);
            assert_eq!(gba.cpu.cycles, 0);
            gba.sys.mem.ewram.fill(0xff);
            gba.reset();
        }
    }

    #[test]
    fn bios_byte_stores_can_mask_interrupts_and_halt() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.jump(&mut gba.sys, 0x1f0);
        gba.sys.set_reg(io::IME, 1);
        gba.sys.write8(&mut gba.cpu, 0x0400_0208, 0);
        assert_eq!(gba.sys.reg(io::IME), 0);
        gba.sys.write8(&mut gba.cpu, 0x0400_0301, 0);
        assert!(gba.cpu.halted);
    }

    #[test]
    fn enabling_a_pending_irq_uses_the_writing_instruction_time() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.sys.set_reg(io::IF, 1);
        gba.cpu.cycles = 100;
        gba.cpu.next_event = 500;
        io::write(&mut gba.sys, &mut gba.cpu, io::IE, 1);
        assert_eq!(gba.sys.timeline.until(Event::Irq, 100), Some(6));
        assert_eq!(gba.cpu.next_event, 106);
    }

    #[test]
    fn sequencer_closes_dac_slots_before_a_delayed_audio_callback() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        gba.sys.timeline.deschedule(Event::Video);
        gba.fire_due();
        gba.sys.timeline.schedule(Event::Audio, 32774, 0);
        gba.sys.timeline.advance(32768);
        gba.fire_due();
        assert_eq!(gba.sys.audio.available(), 64);
    }

    #[test]
    fn first_unmapped_read_after_dma_sees_the_transfer_not_the_prefetch() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        gba.sys.mem.iwram[..4].copy_from_slice(&0x5678_1234u32.to_le_bytes());
        gba.sys.write32(&mut gba.cpu, 0x0400_00D4, 0x0300_0000);
        gba.sys.write32(&mut gba.cpu, 0x0400_00D8, 0x0300_0010);
        gba.sys.write32(&mut gba.cpu, 0x0400_00DC, 0x8000_0002);
        gba.cpu.r[15] += 4;
        for _ in 0..3 {
            let delay = gba.sys.timeline.until(Event::Dma, 0).unwrap();
            gba.sys.timeline.advance(delay);
            gba.fire_due();
        }
        gba.cpu.r[15] += 4;
        assert_eq!(io::load_bad(&gba.sys, &gba.cpu), 0x5678_5678);
        gba.cpu.r[15] += 4;
        assert_eq!(io::load_bad(&gba.sys, &gba.cpu), gba.cpu.prefetch[1]);
    }

    #[test]
    fn dma_start_shares_a_deadline_with_irq_entry() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        gba.sys.set_reg(io::IE, 1);
        gba.sys.set_reg(io::IF, 1);
        gba.sys.set_reg(io::IME, 1);
        gba.cpu.cpsr &= !arm::PSR_I;
        gba.sys.write32(&mut gba.cpu, 0x0400_00D4, 0x0300_0000);
        gba.sys.write32(&mut gba.cpu, 0x0400_00D8, 0x0300_0010);
        gba.sys.write32(&mut gba.cpu, 0x0400_00DC, 0x8000_0002);
        gba.sys.timeline.schedule(Event::Irq, 3, 0);
        gba.sys.timeline.advance(3);
        gba.fire_due();
        assert_eq!(gba.cpu.cycles, 2);
        assert_eq!(gba.sys.dma.channel[3].next_count, 1);
        // Two cycles to refill the IRQ pipeline, then two for IWRAM to IWRAM.
        assert_eq!(gba.sys.timeline.until(Event::Dma, 0), Some(4));
    }

    #[test]
    fn irq_refill_delays_the_next_display_edge() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        gba.sys.set_reg(io::IE, 1);
        gba.sys.set_reg(io::IF, 1);
        gba.sys.set_reg(io::IME, 1);
        let edge = video::SKIP_BIOS_DELAY;
        gba.sys.timeline.schedule(Event::Irq, edge - 2, 0);
        gba.sys.timeline.advance(edge);
        gba.fire_due();
        assert_eq!(gba.cpu.cycles, 2);
        assert_eq!(
            gba.sys.timeline.until(Event::Video, 0),
            Some(video::HBLANK_LENGTH + 2)
        );
    }

    #[test]
    fn irq_refill_can_exhaust_the_last_fifo_slot() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        gba.sys.set_reg(io::IE, 1);
        gba.sys.set_reg(io::IF, 1);
        gba.sys.set_reg(io::IME, 1);
        gba.cpu.cpsr &= !arm::PSR_I;
        gba.sys.set_reg(io::SOUNDCNT_X, 0x80);
        gba.sys.set_reg(io::SOUNDCNT_HI, 0x0300);
        gba.sys.audio.fifo.write(0, 0x0302_0100);
        gba.sys.timeline.schedule(Event::Irq, 1016, 0);
        gba.sys.timeline.schedule(Event::Timer0, 1016, 0);
        gba.sys.timeline.schedule(Event::Audio, 1024, 0);
        gba.sys.timeline.deschedule(Event::Video);
        gba.sys.timer_tick(0, 0);
        gba.sys.timeline.advance(1022);
        gba.fire_due();
        assert_eq!(gba.cpu.cycles, 2);
        assert_eq!(gba.sys.audio.fifo.levels(0x0300), (0, 0));
        gba.sys.timer_tick(0, 0);
        assert_eq!(gba.sys.audio.fifo.levels(0x0300), (4, 4));
    }

    #[test]
    fn irq_refill_delays_the_next_audio_callback() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.sys.set_reg(io::IE, 1);
        gba.sys.set_reg(io::IF, 1);
        gba.sys.set_reg(io::IME, 1);
        gba.cpu.cpsr &= !arm::PSR_I;
        gba.cpu.cycles = 0;
        gba.sys.timeline.schedule(Event::Irq, 1023, 0);
        gba.sys.timeline.schedule(Event::Audio, 1024, 0);
        gba.sys.timeline.deschedule(Event::Video);
        gba.sys.timeline.advance(1025);
        gba.fire_due();
        assert_eq!(gba.cpu.cycles, 2);
        assert_eq!(gba.sys.timeline.until(Event::Audio, 0), Some(1025));
    }
}
