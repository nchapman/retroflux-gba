//! DMA3 packets select serial EEPROM. On the parallel bus, a first write to
//! the Flash unlock address selects Flash; ordinary SRAM writes are data.

/// Serial EEPROM, SRAM or command-driven Flash storage for one cartridge.
#[derive(Debug, Default)]
pub struct Save {
    data: Vec<u8>,
    eeprom: Eeprom,
    flash: bool,
    phase: Phase,
    identify: bool,
    bank: usize,
    // The no-BIOS reference polls sector zero until an erase selects
    // another sector. Programming renews the deadline, not the selection.
    polling_sector: usize,
    busy_until: i64,
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Unlock,
    Command,
    Program,
    Bank,
    Erase,
    EraseUnlock,
    EraseCommand,
}

const BANK: usize = 0x10000;
const SECTOR: usize = 0x1000;

// Pinned reference Flash timings in system cycles. Only reads observe
// completion, so no scheduler callback is needed.
const PROGRAM_CYCLES: i64 = 650;
const SECTOR_ERASE_CYCLES: i64 = 30_000;
const BUSY: u8 = 0x5F;

impl Save {
    /// Return to array reads on bank zero without erasing stored bytes.
    pub fn reset(&mut self) {
        self.eeprom.packet = 0;
        self.eeprom.remaining = 0;
        self.phase = Phase::Idle;
        self.identify = false;
        self.bank = 0;
        self.polling_sector = 0;
        self.busy_until = 0;
    }

    /// Read a byte from the selected bank or the identification registers.
    pub fn read(&mut self, address: u32, now: i64) -> u8 {
        // A parallel read before the Flash unlock sequence identifies SRAM.
        if self.data.is_empty() && self.eeprom.blocks.is_empty() {
            self.data.resize(BANK, 0xFF);
        }
        let offset = address as u16 as usize;
        if self.identify && offset < 2 {
            let id = if self.data.len() > BANK {
                0x1362_u16
            } else {
                0x1B32
            };
            return id.to_le_bytes()[offset];
        }
        if self.flash && now < self.busy_until && offset / SECTOR == self.polling_sector {
            return BUSY;
        }
        self.data.get(self.bank + offset).copied().unwrap_or(0)
    }

    /// Write an SRAM byte or advance the Flash command sequence.
    pub fn write(&mut self, address: u32, value: u8, now: i64) {
        let offset = address as u16 as usize;
        if !self.eeprom.blocks.is_empty() {
            return;
        }
        if self.data.is_empty() {
            self.flash = (offset, value) == (0x5555, 0xAA);
            self.data.resize(BANK, 0xFF);
        }
        if !self.flash {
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
                    self.data.resize(2 * BANK, 0xFF);
                }
                Phase::Idle
            }
            (Phase::Command, 0x5555, 0x80) => Phase::Erase,
            (Phase::Erase, 0x5555, 0xAA) => Phase::EraseUnlock,
            (Phase::EraseUnlock, 0x2AAA, 0x55) => Phase::EraseCommand,
            (Phase::EraseCommand, 0x5555, 0x10) => {
                self.data.fill(0xFF);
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
    blocks: Vec<u64>,
    packet: u128,
    last_data_cycle: i64,
    response: u64,
    remaining: u8,
}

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
        if !self.data.is_empty() {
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
        if chip.blocks.len() < capacity {
            chip.blocks.resize(capacity, u64::MAX);
        }
        let address = if write {
            chip.packet >> 64
        } else {
            chip.packet
        };
        let index = address as usize & (capacity - 1);
        if write {
            chip.blocks[index] = chip.packet as u64;
            chip.remaining = 0;
            self.busy_until = chip.last_data_cycle + EEPROM_PROGRAM_CYCLES;
        } else {
            chip.response = chip.blocks[index];
            chip.remaining = 68;
        }
    }

    /// A status read has no side effects, but programming finishes without
    /// a scheduler event. Never fold across completion or clock a reply bit.
    pub(crate) fn stable_serial_status(&self, now: i64, end: i64) -> bool {
        !self.eeprom.blocks.is_empty()
            && self.eeprom.remaining == 0
            && (self.busy_until <= now || self.busy_until >= end)
    }

    /// Four dummy zeroes precede each block, most significant bit first.
    /// Before detection the bus still returns ordinary ROM data.
    pub(super) fn read_serial(&mut self, now: i64) -> Option<u16> {
        let chip = &mut self.eeprom;
        if chip.blocks.is_empty() {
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

    #[test]
    fn first_parallel_read_selects_erased_sram() {
        let mut save = Save::default();
        assert_eq!(save.read(0x0e00_0000, 0), 0xff);
        save.write(0x0e00_5555, 0xaa, 1);
        assert_eq!(save.read(0x0e00_5555, 2), 0xaa);
        assert_eq!(save.read(0x0e00_5556, 2), 0xff);
    }
}
