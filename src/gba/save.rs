//! Parallel cartridge save bus. A first write to the Flash unlock address
//! selects Flash; ordinary SRAM writes don't interpret command bytes.

/// SRAM or command-driven Flash storage for one cartridge.
#[derive(Debug, Default)]
pub struct Save {
    data: Vec<u8>,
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
        self.phase = Phase::Idle;
        self.identify = false;
        self.bank = 0;
        self.polling_sector = 0;
        self.busy_until = 0;
    }

    /// Read a byte from the selected bank or the identification registers.
    pub fn read(&self, address: u32, now: i64) -> u8 {
        let offset = address as u16 as usize;
        if self.identify && offset < 2 {
            let id = if self.data.len() > BANK {
                0x1362_u16
            } else {
                0x1B32
            };
            return id.to_le_bytes()[offset];
        }
        if now < self.busy_until && offset / SECTOR == self.polling_sector {
            return BUSY;
        }
        self.data.get(self.bank + offset).copied().unwrap_or(0)
    }

    /// Write an SRAM byte or advance the Flash command sequence.
    pub fn write(&mut self, address: u32, value: u8, now: i64) {
        let offset = address as u16 as usize;
        if self.data.is_empty() {
            self.flash = (offset, value) == (0x5555, 0xAA);
            self.data.resize(BANK, if self.flash { 0xFF } else { 0 });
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
