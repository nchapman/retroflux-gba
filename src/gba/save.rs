//! Use aligned library tags before falling back to bus detection. DMA3 packets
//! select serial EEPROM; the parallel bus distinguishes Flash unlocks from SRAM.

/// Serial EEPROM, SRAM or command-driven Flash storage for one cartridge.
#[derive(Debug, Default)]
pub struct Save {
    // Frame-local mirror of the host buffer, never part of a snapshot.
    data: Vec<u8>,
    device: Device,
    // Only eligible between a first write to blank storage and the first
    // read or frame boundary. Never reinterpret imported battery bytes.
    testing_bus: bool,
    eeprom: Eeprom,
    phase: Phase,
    identify: bool,
    bank: usize,
    // The no-BIOS reference polls sector zero until an erase selects
    // another sector. Programming renews the deadline, not the selection.
    polling_sector: usize,
    busy_until: i64,
}

// Wire tags are explicit: never cast arbitrary snapshot bytes to an enum.
macro_rules! protocol {
    ($name:ident { $first:ident = 0, $($variant:ident = $tag:literal),+ $(,)? }) => {
        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
        enum $name {
            #[default]
            $first = 0, $($variant = $tag),+
        }

        retroflux_state::state_tags!(crate::state::Field, retroflux_sdk::CoreError,
            fn size, put, read_field;
            $name { $first = 0, $($variant = $tag),+ } invalid "unknown backup protocol tag".into());
    };
}

protocol!(Device {
    Unknown = 0, Sram = 1, Eeprom = 2, Flash = 3, Flash1M = 4,
    Unmarked = 5, RomOnly = 6,
});

impl Device {
    fn undecided(self) -> bool {
        matches!(self, Self::Unknown | Self::Unmarked)
    }
}
protocol!(Phase {
    Idle = 0, Unlock = 1, Command = 2, Program = 3, Bank = 4, Erase = 5,
    EraseUnlock = 6, EraseCommand = 7,
});

crate::state::record!(Save {
    device, eeprom, phase, identify, bank, polling_sector, busy_until,
} skip { data, testing_bus } check |s| (s.bank == 0 || (s.bank == BANK && s.device == Device::Flash1M))
    && s.polling_sector < BANK / SECTOR
    && (matches!(s.device, Device::Flash | Device::Flash1M)
        || (s.phase == Phase::Idle && !s.identify))
    && (s.device == Device::Eeprom || s.eeprom.remaining == 0));

/// The SDK samples size once, before bus traffic identifies the chip.
pub(crate) const BATTERY_BYTES: usize = 2 * BANK;
const BANK: usize = 0x10000;
const SECTOR: usize = 0x1000;

// Pinned reference Flash timings in system cycles. Only reads observe
// completion, so no scheduler callback is needed.
const PROGRAM_CYCLES: i64 = 650;
const SECTOR_ERASE_CYCLES: i64 = 30_000;
const BUSY: u8 = 0x5F;

// Some ROM-only boards are probed by writing a strided test pattern,
// then reading it back from the start. Require a complete byte ramp at
// nonadjacent addresses, not just the absence of an SDK signature.
fn parallel_bus_test(data: &[u8], start: usize) -> bool {
    if data[..start].iter().any(|&b| b != 0xff) {
        return false;
    }
    let tail = &data[start..];
    let Some(stride) = tail.iter().skip(1).position(|&b| b != 0xff).map(|n| n + 1) else {
        return false;
    };
    let step = tail[stride].wrapping_sub(tail[0]);
    let end = tail.iter().rposition(|&b| b != 0xff).unwrap_or(0);
    stride > 1
        && step & 1 != 0
        && end >= 255 * stride
        && tail[..=end].chunks(stride).enumerate().all(|(i, group)| {
            group[0] == tail[0].wrapping_add(step.wrapping_mul(i as u8))
                && group[1..].iter().all(|&b| b == 0xff)
        })
}

impl Save {
    // Word-aligned SDK library signatures can identify the chip before
    // bus traffic: stray parallel writes can precede the first serial packet,
    // and software can query the Flash ID before switching banks.
    pub(super) fn detect_backup(&mut self, rom: &[u8]) {
        let mut sram = false;
        let mut flash = false;
        for offset in (0..rom.len()).step_by(4) {
            if !matches!(rom[offset], b'E' | b'F' | b'S') {
                continue;
            }
            let tag = &rom[offset..];
            let has_version = |prefix: &[u8]| {
                tag.strip_prefix(prefix)
                    .and_then(|s| s.get(..3))
                    .is_some_and(|v| v.iter().all(u8::is_ascii_digit))
            };
            if has_version(b"FLASH1M_V") {
                self.select(Device::Flash1M);
                return;
            }
            if has_version(b"EEPROM_V") {
                self.select(Device::Eeprom);
                return;
            }
            sram |= has_version(b"SRAM_V") || has_version(b"SRAM_F_V");
            flash |= has_version(b"FLASH_V") || has_version(b"FLASH512_V");
        }
        match (sram, flash) {
            (true, false) => self.select(Device::Sram),
            (false, true) => self.select(Device::Flash),
            (false, false) => self.device = Device::Unmarked,
            // Conflicting parallel libraries still need a bus transaction.
            (true, true) => self.device = Device::Unknown,
        }
    }

    pub(crate) fn inherit_data(&mut self, live: &mut Self) {
        self.data = std::mem::take(&mut live.data);
        if self.device != Device::Unknown && self.data.is_empty() {
            self.data.resize(BATTERY_BYTES, 0xff);
        }
    }

    pub(crate) fn import(&mut self, bytes: &[std::cell::Cell<u8>]) -> Result<(), &'static str> {
        // The protocol can index either Flash bank regardless of how many
        // bytes the guest has used so far. Never accept a partial mirror.
        if bytes.len() != BATTERY_BYTES {
            return Err("wrong GBA battery size");
        }
        self.data.resize(BATTERY_BYTES, 0xff);
        retroflux_sdk::read_cells(bytes, &mut self.data)
    }

    pub(crate) fn export(&self, bytes: &[std::cell::Cell<u8>]) -> Result<(), &'static str> {
        retroflux_sdk::write_cells(bytes, &self.data)
    }

    fn select(&mut self, device: Device) {
        self.device = device;
        // Standalone machines without an SDK host allocate on first access.
        if self.data.is_empty() {
            self.data.resize(BATTERY_BYTES, 0xff);
        }
    }

    pub(super) fn finish_frame(&mut self) {
        self.testing_bus = false;
    }

    /// Return to array reads on bank zero without erasing stored bytes.
    pub fn reset(&mut self) {
        self.testing_bus = false;
        self.eeprom = Eeprom::default();
        self.phase = Phase::Idle;
        self.identify = false;
        self.bank = 0;
        self.polling_sector = 0;
        self.busy_until = 0;
    }

    /// Read a byte from the selected bank or the identification registers.
    pub fn read(&mut self, address: u32, now: i64) -> u8 {
        let offset = address as u16 as usize;
        if std::mem::take(&mut self.testing_bus) && parallel_bus_test(&self.data, offset) {
            self.device = Device::RomOnly;
            self.data.fill(0xff);
        }
        // A parallel read before the Flash unlock sequence identifies SRAM.
        if self.device == Device::RomOnly {
            return 0xff;
        }
        if self.device.undecided() {
            self.select(Device::Sram);
        }
        if self.device == Device::Eeprom {
            return 0;
        }
        if self.identify && offset < 2 {
            let id = if self.device == Device::Flash1M {
                0x1362_u16
            } else {
                0x1B32
            };
            return id.to_le_bytes()[offset];
        }
        if matches!(self.device, Device::Flash | Device::Flash1M)
            && now < self.busy_until
            && offset / SECTOR == self.polling_sector
        {
            return BUSY;
        }
        self.data.get(self.bank + offset).copied().unwrap_or(0)
    }

    /// Write an SRAM byte or advance the Flash command sequence.
    pub fn write(&mut self, address: u32, value: u8, now: i64) {
        let offset = address as u16 as usize;
        if self.device.undecided() {
            if (offset, value) == (0x5555, 0xAA) {
                self.select(Device::Flash);
            } else {
                self.testing_bus =
                    self.device == Device::Unmarked && self.data.iter().all(|&b| b == 0xff);
                self.select(Device::Sram);
            }
        }
        if matches!(self.device, Device::Eeprom | Device::RomOnly) {
            return;
        }
        if self.device == Device::Sram {
            self.data[offset] = value;
            return;
        }
        let index = self.bank + offset;
        self.phase = match (&self.phase, offset, value) {
            (Phase::Idle, 0x5555, 0xAA) => Phase::Unlock,
            (Phase::Unlock, 0x2AAA, 0x55) => Phase::Command,
            (Phase::Command, 0x5555, 0x90) => {
                self.identify = true;
                Phase::Idle
            }
            (Phase::Command, 0x5555, 0xA0) => Phase::Program,
            (Phase::Program, _, _) => {
                self.data[index] = value;
                self.busy_until = now + PROGRAM_CYCLES;
                Phase::Idle
            }
            (Phase::Command, 0x5555, 0xB0) => Phase::Bank,
            (Phase::Bank, 0, 0..=1) => {
                self.bank = usize::from(value) * BANK;
                if self.bank != 0 {
                    self.device = Device::Flash1M;
                }
                Phase::Idle
            }
            (Phase::Command, 0x5555, 0x80) => Phase::Erase,
            (Phase::Erase, 0x5555, 0xAA) => Phase::EraseUnlock,
            (Phase::EraseUnlock, 0x2AAA, 0x55) => Phase::EraseCommand,
            (Phase::EraseCommand, 0x5555, 0x10) => {
                let size = if self.device == Device::Flash1M {
                    2 * BANK
                } else {
                    BANK
                };
                self.data[..size].fill(0xFF);
                Phase::Idle
            }
            (Phase::EraseCommand, _, 0x30) => {
                self.polling_sector = offset / SECTOR;
                self.busy_until = now + SECTOR_ERASE_CYCLES;
                let start = index & !(SECTOR - 1);
                self.data[start..start + SECTOR].fill(0xFF);
                Phase::Idle
            }
            (_, _, 0xF0) => {
                self.reset();
                Phase::Idle
            }
            _ => Phase::Idle,
        };
    }
}

#[derive(Debug, Default)]
struct Eeprom {
    packet: u128,
    last_data_cycle: i64,
    response: u64,
    remaining: u8,
}

crate::state::record!(Eeprom { packet, last_data_cycle, response, remaining }
    check |e| e.remaining <= 68 && (0..=i64::MAX / 2).contains(&e.last_data_cycle));

// Pinned reference interval from the last programmed data bit, not the stop bit.
const EEPROM_PROGRAM_CYCLES: i64 = 115_000;

impl Save {
    /// DMA3 clocks D0 once per halfword. Its length distinguishes the 6- and
    /// 14-bit address formats and whether there is a 64-bit payload.
    pub(super) fn write_serial(&mut self, value: u16, count: u32, left: u32, now: i64) {
        let capacity = match count {
            9 | 73 => 64,
            17 | 81 => 1024,
            _ => return,
        };
        if !self.device.undecided() && self.device != Device::Eeprom {
            return;
        }
        let chip = &mut self.eeprom;
        if count == left {
            chip.packet = 0;
        }
        if left > 1 {
            chip.packet = chip.packet << 1 | u128::from(value & 1);
            chip.last_data_cycle = now;
            return;
        }
        // The pin clocks the last halfword but ignores its value.
        let opcode = chip.packet >> (count - 3);
        let write = matches!(count, 73 | 81);
        if !matches!((opcode, write), (0b10, true) | (0b11, false)) {
            return;
        }
        if self.device.undecided() {
            self.select(Device::Eeprom);
        }
        let chip = &mut self.eeprom;
        let address = if write {
            chip.packet >> 64
        } else {
            chip.packet
        };
        let index = address as usize & (capacity - 1);
        let block = &mut self.data.as_chunks_mut::<8>().0[index];
        if write {
            block.copy_from_slice(&(chip.packet as u64).to_be_bytes());
            chip.remaining = 0;
            self.busy_until = chip.last_data_cycle + EEPROM_PROGRAM_CYCLES;
        } else {
            chip.response = u64::from_be_bytes(*block);
            chip.remaining = 68;
        }
    }

    /// A status read has no side effects, but programming finishes without
    /// a scheduler event. Never fold across completion or clock a reply bit.
    pub(crate) fn stable_serial_status(&self, now: i64, end: i64) -> bool {
        self.device == Device::Eeprom
            && self.eeprom.remaining == 0
            && (self.busy_until <= now || self.busy_until >= end)
    }

    /// Four dummy zeroes precede each block, most significant bit first.
    /// Before detection the bus still returns ordinary ROM data.
    pub(super) fn read_serial(&mut self, now: i64) -> Option<u16> {
        let chip = &mut self.eeprom;
        if self.device != Device::Eeprom {
            return None;
        }
        if chip.remaining == 0 {
            return Some(u16::from(now >= self.busy_until));
        }
        chip.remaining -= 1;
        Some(if chip.remaining >= 64 {
            0
        } else {
            (chip.response >> chip.remaining) as u16 & 1
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::state::Field;
    use std::cell::Cell;

    #[test]
    fn flash_wire_tags_and_indices_are_fixed_width() {
        let save = Save {
            device: Device::Flash1M,
            phase: Phase::EraseCommand,
            bank: BANK,
            polling_sector: 13,
            busy_until: 0x1234,
            ..Save::default()
        };
        let mut bytes = [0; 52];
        let mut out = retroflux_state::Writer::new(&mut bytes);
        save.put(&mut out).unwrap();
        out.finish().unwrap();
        assert_eq!(bytes[0], 4);
        // The empty serial packet occupies bytes 1..34, then phase, identify,
        // two little-endian u32 indices and the i64 completion deadline.
        assert_eq!(&bytes[1..34], &[0; 33]);
        assert_eq!(
            &bytes[34..],
            &[7, 0, 0, 0, 1, 0, 13, 0, 0, 0, 0x34, 0x12, 0, 0, 0, 0, 0, 0]
        );
        for index in [0, 34] {
            let mut bad = bytes;
            bad[index] = 0xff;
            let error = Save::default()
                .read_field(&mut retroflux_state::Reader::new(&bad))
                .unwrap_err();
            assert_eq!(error.to_string(), "unknown backup protocol tag");
        }
    }

    fn round_trip(protocol: &Save, battery: &[Cell<u8>]) -> Save {
        let mut bytes = vec![0; protocol.size()];
        let mut out = retroflux_state::Writer::new(&mut bytes);
        protocol.put(&mut out).unwrap();
        out.finish().unwrap();
        let mut restored = Save::default();
        restored
            .read_field(&mut retroflux_state::Reader::new(&bytes))
            .unwrap();
        restored.import(battery).unwrap();
        restored
    }

    fn unmarked_cartridge() -> Vec<u8> {
        vec![0; 0x100]
    }

    fn write_test_pattern(save: &mut Save, stride: u32) {
        for i in 0..256 {
            save.write(0x1200 + stride * i, (17 * i + 3) as u8, 0);
        }
    }

    #[test]
    fn frame_boundary_commits_writes_before_the_host_can_take_a_snapshot() {
        let mut gba = crate::gba::Gba::new(unmarked_cartridge());
        write_test_pattern(&mut gba.sys.mem.save, 2);
        gba.run_frame();
        let save = &mut gba.sys.mem.save;
        let battery = vec![Cell::new(0xff); BATTERY_BYTES];
        save.export(&battery).unwrap();
        let mut restored = round_trip(save, &battery);
        assert_eq!(save.read(0x1200, 1), 3);
        assert_eq!(restored.read(0x1200, 1), 3);
    }

    #[test]
    fn blind_parallel_probe_does_not_create_a_battery_on_a_rom_only_board() {
        let mut gba = crate::gba::Gba::new(unmarked_cartridge());
        for stride in [2, 5] {
            let save = &mut gba.sys.mem.save;
            write_test_pattern(save, stride);
            assert_eq!(save.read(0x1200, 1), 0xff);
            assert!(save.data.iter().all(|&b| b == 0xff));
            gba.reset();
        }
    }

    #[test]
    fn unmarked_write_first_sram_keeps_ordinary_data() {
        let mut gba = crate::gba::Gba::new(unmarked_cartridge());
        let save = &mut gba.sys.mem.save;
        save.write(0x1200, 0x45, 0);
        assert_eq!(save.read(0x1200, 1), 0x45);
    }

    #[test]
    fn unmarked_cartridges_can_still_identify_storage_on_the_bus() {
        let mut gba = crate::gba::Gba::new(unmarked_cartridge());
        let save = &mut gba.sys.mem.save;
        assert_eq!(save.read(0, 0), 0xff);
        save.write(1, 42, 1);
        assert_eq!(save.read(1, 2), 42);

        let mut gba = crate::gba::Gba::new(unmarked_cartridge());
        let save = &mut gba.sys.mem.save;
        save.write(0x5555, 0xaa, 0);
        save.write(0x2aaa, 0x55, 0);
        save.write(0x5555, 0x90, 0);
        assert_eq!(save.read(0, 1), 0x32);
    }

    #[test]
    fn sram_tags_and_existing_batteries_accept_write_first_access() {
        for tag in [b"SRAM_V112".as_slice(), b"SRAM_F_V102", b""] {
            let mut rom = unmarked_cartridge();
            rom.extend_from_slice(tag);
            let mut gba = crate::gba::Gba::new(rom);
            let save = &mut gba.sys.mem.save;
            if tag.is_empty() {
                let battery = vec![Cell::new(0xff); BATTERY_BYTES];
                battery[0].set(1);
                save.import(&battery).unwrap();
            }
            write_test_pattern(save, 4);
            assert_eq!(save.read(0x1200, 1), 3);
        }
    }

    #[test]
    fn flash_capacity_is_reported_before_the_first_bank_switch() {
        for (marker, id) in [
            (b"FLASH1M_V103", 0x1362),
            (b"FLASH1M_V???", 0x1b32),
            (b"FLASH512_V13", 0x1b32),
        ] {
            let mut rom = vec![0; 0x100];
            rom.extend_from_slice(marker);
            let mut gba = crate::gba::Gba::new(rom);
            let save = &mut gba.sys.mem.save;
            save.write(0x5555, 0xaa, 0);
            save.write(0x2aaa, 0x55, 0);
            save.write(0x5555, 0x90, 0);
            assert_eq!(u16::from_le_bytes([save.read(0, 0), save.read(1, 0)]), id);
        }
    }

    #[test]
    fn pending_flash_program_keeps_its_bank_but_not_old_battery_bytes() {
        let mut save = Save::default();
        for command in [0xb0, 0xa0] {
            save.write(0x5555, 0xaa, 0);
            save.write(0x2aaa, 0x55, 0);
            save.write(0x5555, command, 0);
            if command == 0xb0 {
                save.write(0, 1, 0);
            }
        }
        let battery = vec![Cell::new(0xff); BATTERY_BYTES];
        battery[BANK + 7].set(0x42);
        let mut restored = round_trip(&save, &battery);
        restored.write(8, 0x55, 1);
        assert_eq!(restored.read(7, 2), BUSY);
        assert_eq!(restored.read(7, 1 + PROGRAM_CYCLES), 0x42);
        restored.export(&battery).unwrap();
        assert_eq!(battery[8].get(), 0xff);
        assert_eq!(battery[BANK + 8].get(), 0x55);
    }

    #[test]
    fn eeprom_restores_shifted_reply_and_cold_loads_serial_byte_order() {
        fn send(save: &mut Save, packet: u128, len: u32) {
            for left in (1..=len).rev() {
                save.write_serial((packet >> (left - 1)) as u16, len, left, 0);
            }
        }
        let mut save = Save::default();
        let payload = u64::from_be_bytes(*b"block 03");
        send(
            &mut save,
            (0x83_u128 << 65) | (u128::from(payload) << 1),
            73,
        );
        let battery = vec![Cell::new(0xff); BATTERY_BYTES];
        save.export(&battery).unwrap();
        assert!(battery[24..32].iter().map(Cell::get).eq(*b"block 03"));

        let mut cold = Save::default();
        cold.import(&battery).unwrap();
        send(&mut cold, 0xc3 << 1, 9);
        for _ in 0..4 {
            assert_eq!(cold.read_serial(0), Some(0));
        }
        let mut reply = 0_u64;
        for bit in 0..64 {
            if bit == 13 {
                battery[31].set(0x00);
                cold = round_trip(&cold, &battery);
            }
            reply = (reply << 1) | u64::from(cold.read_serial(0).unwrap());
        }
        assert_eq!(reply, payload);
    }

    #[test]
    fn first_parallel_read_selects_erased_sram() {
        let mut save = Save::default();
        assert_eq!(save.read(0x0e00_0000, 0), 0xff);
        save.write(0x0e00_5555, 0xaa, 1);
        assert_eq!(save.read(0x0e00_5555, 2), 0xaa);
        assert_eq!(save.read(0x0e00_5556, 2), 0xff);
    }

    #[test]
    fn marked_sram_keeps_a_first_byte_that_looks_like_a_flash_unlock() {
        for marker in [b"SRAM_V112".as_slice(), b"SRAM_F_V102"] {
            let mut rom = unmarked_cartridge();
            rom.extend_from_slice(marker);
            let mut gba = crate::gba::Gba::new(rom);
            let save = &mut gba.sys.mem.save;
            save.write(0x5555, 0xaa, 0);
            save.write(0x2aaa, 0x55, 0);
            save.write(0x5555, 0x90, 0);
            assert_eq!(save.read(0x5555, 0), 0x90);
            assert_eq!(save.read(0x2aaa, 0), 0x55);
        }
    }

    #[test]
    fn marked_flash_array_read_does_not_turn_later_commands_into_sram_writes() {
        for marker in [b"FLASH_V123".as_slice(), b"FLASH512_V130"] {
            let mut rom = unmarked_cartridge();
            rom.extend_from_slice(marker);
            let mut gba = crate::gba::Gba::new(rom);
            let battery = vec![Cell::new(0xff); BATTERY_BYTES];
            battery[0x5555].set(0x42);
            let save = &mut gba.sys.mem.save;
            save.import(&battery).unwrap();
            assert_eq!(save.read(0x5555, 0), 0x42);
            save.write(0x5555, 0xaa, 0);
            save.write(0x2aaa, 0x55, 0);
            save.write(0x5555, 0x90, 0);
            assert_eq!(save.read(0, 1), 0x32);
            save.export(&battery).unwrap();
            assert_eq!(battery[0x5555].get(), 0x42);
            assert_eq!(battery[0x2aaa].get(), 0xff);
        }
    }

    #[test]
    fn malformed_battery_lengths_leave_both_sides_unchanged() {
        let mut save = Save::default();
        save.write(0xffff, 0x42, 0);
        for len in [0, 1, BATTERY_BYTES - 1, BATTERY_BYTES + 1] {
            let cells = vec![Cell::new(0); len];
            assert!(save.export(&cells).is_err());
            assert!(
                cells.iter().all(|cell| cell.get() == 0),
                "partial export: {len}"
            );
            assert!(save.import(&cells).is_err());
            assert_eq!(save.read(0xffff, 1), 0x42);
            assert_eq!(save.data.len(), BATTERY_BYTES);
        }
    }

    #[test]
    fn truncated_and_unaligned_parallel_markers_do_not_force_a_device() {
        for tag in [b"SRAM_F_V102".as_slice(), b"FLASH512_V130"] {
            for length in 0..tag.len() {
                let mut rom = unmarked_cartridge();
                rom.extend_from_slice(&tag[..length]);
                let mut save = Save::default();
                save.detect_backup(&rom);
                assert_eq!(save.device, Device::Unmarked);
            }
            let mut rom = unmarked_cartridge();
            rom.push(0);
            rom.extend_from_slice(tag);
            let mut save = Save::default();
            save.detect_backup(&rom);
            assert_eq!(save.device, Device::Unmarked);
        }
    }

    #[test]
    fn conflicting_parallel_markers_leave_the_bus_in_charge() {
        for tags in [
            b"SRAM_V112\0\0\0FLASH_V123".as_slice(),
            b"FLASH_V123\0\0SRAM_V112",
        ] {
            let mut rom = unmarked_cartridge();
            rom.extend_from_slice(tags);
            let mut save = Save::default();
            save.detect_backup(&rom);
            assert_eq!(save.device, Device::Unknown);
            save.write(0x5555, 0xaa, 0);
            save.write(0x2aaa, 0x55, 0);
            save.write(0x5555, 0x90, 0);
            assert_eq!(save.read(0, 0), 0x32);
        }
    }
}
