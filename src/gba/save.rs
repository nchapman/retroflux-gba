//! DMA3 packets select serial EEPROM. On the parallel bus, a first write to
//! the Flash unlock address selects Flash; ordinary SRAM writes are data.

/// Serial EEPROM, SRAM or command-driven Flash storage for one cartridge.
#[derive(Debug, Default)]
pub struct Save {
    // Frame-local mirror of the host buffer, never part of a snapshot.
    data: Vec<u8>,
    device: Device,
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

        impl crate::state::Field for $name {
            fn size(&self) -> usize { 1 }
            fn put(&self, out: &mut retroflux_state::Writer<'_>) -> Result<(), retroflux_sdk::CoreError> {
                Ok(out.write(&(*self as u8))?)
            }
            fn read_field(&mut self, input: &mut retroflux_state::Reader<'_>) -> Result<(), retroflux_sdk::CoreError> {
                *self = match input.read::<u8>()? {
                    0 => Self::$first, $($tag => Self::$variant,)+
                    _ => return Err("unknown backup protocol tag".into()),
                };
                Ok(())
            }
        }
    };
}

protocol!(Device { Unknown = 0, Sram = 1, Eeprom = 2, Flash = 3, Flash1M = 4 });
protocol!(Phase {
    Idle = 0, Unlock = 1, Command = 2, Program = 3, Bank = 4, Erase = 5,
    EraseUnlock = 6, EraseCommand = 7,
});

crate::state::record!(Save {
    device, eeprom, phase, identify, bank, polling_sector, busy_until,
} check |s| (s.bank == 0 || (s.bank == BANK && s.device == Device::Flash1M))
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

impl Save {
    pub(crate) fn inherit_data(&mut self, live: &mut Self) {
        self.data = std::mem::take(&mut live.data);
        if self.device != Device::Unknown && self.data.is_empty() {
            self.data.resize(BATTERY_BYTES, 0xff);
        }
    }

    pub(crate) fn import(&mut self, bytes: &[std::cell::Cell<u8>]) {
        if bytes.is_empty() {
            return;
        }
        self.data.resize(bytes.len(), 0xff);
        for (byte, cell) in self.data.iter_mut().zip(bytes) {
            *byte = cell.get();
        }
    }

    pub(crate) fn export(&self, bytes: &[std::cell::Cell<u8>]) {
        for (cell, byte) in bytes.iter().zip(&self.data) {
            cell.set(*byte);
        }
    }

    fn select(&mut self, device: Device) {
        self.device = device;
        // Standalone machines without an SDK host allocate on first access.
        if self.data.is_empty() {
            self.data.resize(BATTERY_BYTES, 0xff);
        }
    }

    /// Return to array reads on bank zero without erasing stored bytes.
    pub fn reset(&mut self) {
        self.eeprom = Eeprom::default();
        self.phase = Phase::Idle;
        self.identify = false;
        self.bank = 0;
        self.polling_sector = 0;
        self.busy_until = 0;
    }

    /// Read a byte from the selected bank or the identification registers.
    pub fn read(&mut self, address: u32, now: i64) -> u8 {
        // A parallel read before the Flash unlock sequence identifies SRAM.
        if self.device == Device::Unknown {
            self.select(Device::Sram);
        }
        if self.device == Device::Eeprom {
            return 0;
        }
        let offset = address as u16 as usize;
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
        if self.device == Device::Eeprom {
            return;
        }
        if self.device == Device::Unknown {
            self.select(if (offset, value) == (0x5555, 0xAA) {
                Device::Flash
            } else {
                Device::Sram
            });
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
        if !matches!(self.device, Device::Unknown | Device::Eeprom) {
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
        if self.device == Device::Unknown {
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

    fn round_trip(protocol: &Save, battery: &[Cell<u8>]) -> Save {
        let mut bytes = vec![0; protocol.size()];
        let mut out = retroflux_state::Writer::new(&mut bytes);
        protocol.put(&mut out).unwrap();
        out.finish().unwrap();
        let mut restored = Save::default();
        restored
            .read_field(&mut retroflux_state::Reader::new(&bytes))
            .unwrap();
        restored.import(battery);
        restored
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
        restored.export(&battery);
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
        save.export(&battery);
        assert!(battery[24..32].iter().map(Cell::get).eq(*b"block 03"));

        let mut cold = Save::default();
        cold.import(&battery);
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
}
