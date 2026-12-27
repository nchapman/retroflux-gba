//! Fixed little-endian machine snapshots. Battery bytes belong to the SDK,
//! not to the rewindable machine. Buffer lengths are defined by the loaded
//! hardware, never by values from the image. Bump VERSION on layout changes.
use crate::{
    Core, Drain,
    arm::Cpu,
    gba,
    memory::{self, Memory},
    timeline::Event,
};
use retroflux_sdk::CoreError;
use retroflux_state::{Reader, State, Writer};
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

const MAGIC: &[u8; 4] = b"RFGA";
const VERSION: u16 = 4;
const HASH: usize = 32;
const HEADER: usize = MAGIC.len() + u16::SIZE + HASH;

pub(crate) trait Field {
    fn size(&self) -> usize;
    fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError>;
    fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError>;
}

// Keep each component's wire order in one place, next to its private fields.
// Decode only into fresh power-on objects; omitted scratch buffers stay cold.
macro_rules! record {
    ($ty:ty { $($field:tt),+ $(,)? } $(skip $ignored:tt)? $(check |$value:ident| $valid:expr)?) => {
        retroflux_state::state_record!($crate::state::Field, retroflux_sdk::CoreError,
            fn size, put, read_field;
            $ty { $($field),+ } $(skip $ignored)?
            $(check |$value| $valid => concat!("invalid snapshot: ", stringify!($ty)).into())?);
    };
}
pub(crate) use record;

macro_rules! scalar {
    ($($ty:ty),+) => {$(
        impl Field for $ty {
            fn size(&self) -> usize { Self::SIZE }
            fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError> {
                Ok(out.write(self)?)
            }
            fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError> {
                *self = input.read()?;
                Ok(())
            }
        }
    )+};
}
scalar!(bool, u8, i8, u16, u32, i32, u64, i64, u128, f32);

// Only small hardware indices and byte offsets use host-sized integers.
impl Field for usize {
    fn size(&self) -> usize {
        u32::SIZE
    }
    fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError> {
        Ok(out.write(&u32::try_from(*self)?)?)
    }
    fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError> {
        *self = usize::try_from(input.read::<u32>()?)?;
        Ok(())
    }
}

impl<T: Field + Default> Field for Option<T> {
    fn size(&self) -> usize {
        1 + T::default().size()
    }
    fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError> {
        out.write(&self.is_some())?;
        self.as_ref().unwrap_or(&T::default()).put(out)
    }
    fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError> {
        let present = input.read::<bool>()?;
        let mut item = T::default();
        item.read_field(input)?;
        *self = present.then_some(item);
        Ok(())
    }
}

impl<T: Field> Field for [T] {
    fn size(&self) -> usize {
        self.len() * self.first().map_or(0, Field::size)
    }
    fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError> {
        for value in self {
            value.put(out)?;
        }
        Ok(())
    }
    fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError> {
        for value in self {
            value.read_field(input)?;
        }
        Ok(())
    }
}

// Arrays and preallocated sample/pixel vectors use the same slice codec.
macro_rules! slice_fields {
    () => {
        fn size(&self) -> usize {
            self.as_slice().size()
        }
        fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError> {
            self.as_slice().put(out)
        }
        fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError> {
            self.as_mut_slice().read_field(input)
        }
    };
}

impl<T: Field, const N: usize> Field for [T; N] {
    slice_fields!();
}

impl Field for Vec<i32> {
    slice_fields!();
}

impl Field for Vec<u16> {
    slice_fields!();
}

impl Field for Vec<u8> {
    fn size(&self) -> usize {
        self.len()
    }
    fn put(&self, out: &mut Writer<'_>) -> Result<(), CoreError> {
        Ok(out.bytes(self)?)
    }
    fn read_field(&mut self, input: &mut Reader<'_>) -> Result<(), CoreError> {
        input.bytes_into(self)?;
        Ok(())
    }
}

record!(([u32; 8], u32, u32) { 0, 1, 2 } skip { .. });
record!(Drain { average, filtered } check |d| (0.0..=2048.0).contains(&d.average)
    && d.filtered.iter().all(|v| i16::try_from(*v).is_ok()));
record!(gba::Gba { cpu, sys } skip { download });
record!(gba::System {
    mem, timeline, regs, video, timers, audio, dma, bus, bios_prefetch, bios_stall,
    last_prefetched_pc, halted, early_exit, keys, keypad_match, settings, options_updated, dma_pc, cpu_pc, performing_dma, cpu_blocked,
} check |s| {
    let control = s.reg(gba::io::WAITCNT);
    let mut expected = crate::memory::WaitStates::new();
    expected.apply_waitcnt(control);
    // Power-on timings differ from explicitly writing WAITCNT=0.
    let waits_ok = s.mem.wait == expected
        || (control == 0 && s.mem.wait == crate::memory::WaitStates::new());
    waits_ok && s.mem.prefetch == (control & 0x4000 != 0)
        && s.keypad_match.is_none_or(|keys| keys <= 0x3ff) && s.keys <= 0x3ff
        && !s.performing_dma && s.audio.valid_at(s.timeline.now())
        && valid_devices(s)
});
record!(Memory {
    ewram,
    iwram,
    palette,
    vram,
    oam,
    wait,
    prefetch,
    save,
    rtc,
    print_control,
    print_protect
} skip { bios, rom, rom_mask });
record!(crate::memory::WaitStates {
    nonseq16,
    seq16,
    nonseq32,
    seq32
});
record!(gba::timers::Timer { reload, flags, last_event } check |t| t.flags & !0xc7 == 0);
record!(gba::timers::Timers { timer });
record!(gba::dma::Channel { source, dest, count, reg, next_source, next_dest, next_count, when }
    check |c| (1..=0x1_0000).contains(&c.count) && (c.next_count <= 0x1_0000 || c.next_count == 0x8000_0000)
    && c.source < 0x1000_0000 && c.dest < 0x1000_0000 && (0..=i64::MAX / 2).contains(&c.when));
record!(gba::dma::Dma { channel, active, transfer_register } check |d| d.active.is_none_or(|i| i < 4 && d.channel[i].next_count != 0));

fn valid_devices(sys: &gba::System) -> bool {
    let now = sys.timeline.now();
    if sys.mem.rtc.as_ref().is_some_and(|rtc| !rtc.valid_at(now)) {
        return false;
    }
    // A periodic event can pick up the two cycles of a coincident IRQ
    // refill. Timer-scale gaps here would starve the display or mixer.
    for (event, period) in [
        (Event::Video, gba::video::HDRAW_LENGTH),
        (Event::Audio, gba::audio::SAMPLE_INTERVAL),
        (Event::Sequencer, gba::audio::SEQUENCER_INTERVAL),
    ] {
        if sys
            .timeline
            .until(event, 0)
            .is_none_or(|delay| delay > period + 2)
        {
            return false;
        }
    }
    let timers = [Event::Timer0, Event::Timer1, Event::Timer2, Event::Timer3];
    for (event, timer) in timers.into_iter().zip(sys.timers.timer) {
        let clocked = timer.flags & 0x84 == 0x80;
        if clocked != sys.timeline.is_scheduled(event)
            || (clocked && timer.last_event.abs_diff(now) > 1 << 27)
        {
            return false;
        }
    }
    let active = sys.dma.active;
    sys.dma.first_element(sys) == sys.timeline.until(Event::Dma, 0)
        && (!sys.cpu_blocked || active.is_some())
}

// The fetch window is latched (not necessarily the region of today's PC).
// Check it against physical backing before attaching the live cartridge.
fn valid_window(cpu: &Cpu, live: &Memory) -> bool {
    let mask = match (cpu.active_region, cpu.active_offset) {
        (0, 0) => memory::BIOS_SIZE as u32 - 1,
        (2, 0) => memory::EWRAM_SIZE as u32 - 1,
        (3, 0) => memory::IWRAM_SIZE as u32 - 1,
        (5, 0) => memory::PALETTE_SIZE as u32 - 1,
        (6, 0) => 0xffff,
        (6, 0x1_0000) => 0x7fff,
        (7, 0) => memory::OAM_SIZE as u32 - 1,
        (8..=13, 0) if !live.rom.is_empty() => live.rom_mask,
        (0xff, 0) => return matches!(cpu.active_mask, 0 | 2),
        _ => return false,
    };
    cpu.active_mask == mask & if cpu.thumb() { !1 } else { !3 }
}

impl Core {
    pub(crate) fn snapshot_size(&self) -> usize {
        HEADER + self.machine.size() + self.drain.size() + HASH
    }

    pub(crate) fn capture(&self, bytes: &mut [u8]) -> Result<(), CoreError> {
        if bytes.len() != self.snapshot_size() {
            return Err("wrong snapshot size".into());
        }
        let (body, digest) = bytes.split_at_mut(bytes.len() - HASH);
        let mut out = Writer::new(body);
        out.bytes(MAGIC)?;
        out.version(VERSION)?;
        out.bytes(&self.content_id)?;
        self.machine.put(&mut out)?;
        self.drain.put(&mut out)?;
        out.finish()?;
        digest.copy_from_slice(&Sha256::digest(body));
        Ok(())
    }

    pub(crate) fn restore(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        if bytes.len() != self.snapshot_size() {
            return Err("wrong snapshot size".into());
        }
        let (body, digest) = bytes.split_at(bytes.len() - HASH);
        let mut input = Reader::new(body);
        if input.bytes(MAGIC.len())? != MAGIC {
            return Err("not a GBA snapshot".into());
        }
        input.version(VERSION)?;
        if input.bytes(HASH)? != self.content_id {
            return Err("snapshot belongs to another cartridge".into());
        }
        if digest != Sha256::digest(body).as_slice() {
            return Err("corrupt snapshot".into());
        }

        // The ROM and the built-in firmware are immutable. Rebuild scratch
        // state off to the side, transferring the ROM only after all checks.
        let mut machine = gba::Gba {
            cpu: Cpu::new(),
            sys: gba::System::new(Vec::new()),
            download: Vec::new(),
        };
        let mut drain = Drain::new();
        machine.read_field(&mut input)?;
        drain.read_field(&mut input)?;
        input.finish()?;
        if machine.sys.settings != self.machine.sys.settings {
            return Err("snapshot uses different GBA options".into());
        }
        let mem = &mut machine.sys.mem;
        let live = &mut self.machine.sys.mem;
        // Earlier v4 snapshots stored the OBJ window base in halfwords.
        if machine.cpu.active_region == 6 && machine.cpu.active_offset == 0x8000 {
            machine.cpu.active_offset = 0x1_0000;
        }
        if !valid_window(&machine.cpu, live) {
            return Err("invalid snapshot fetch window".into());
        }
        if mem.rtc.is_some() != live.rtc.is_some() {
            return Err("snapshot has different cartridge hardware".into());
        }
        machine.download = std::mem::take(&mut self.machine.download);
        mem.save.inherit_data(&mut live.save);
        mem.rom_mask = live.rom_mask;
        mem.rom = std::mem::take(&mut live.rom);
        self.machine = machine;
        self.drain = drain;
        Ok(())
    }
}
