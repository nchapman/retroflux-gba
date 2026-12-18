//! PSG square channels. The frequency divider and duty position run
//! independently of the envelope retrigger.

#[derive(Default)]
pub(super) struct Pulse {
    divider: u16,
    phase: u8,
    edge: i64,
    duty: u8,
    envelope: u8,
    volume: u8,
    remaining: u8,
    enabled: bool,
}

impl Pulse {
    fn advance(&mut self, time: i64) {
        let period = 16 * i64::from(2048 - self.divider);
        let steps = (time - self.edge).max(0) / period;
        self.phase = self.phase.wrapping_add(steps as u8) & 7;
        self.edge += steps * period;
    }

    pub(super) fn write(&mut self, time: i64, register: u32, value: u8) {
        self.advance(time);
        match register {
            0 => self.duty = value >> 6,
            1 => {
                self.envelope = value;
                self.enabled &= value & 0xf8 != 0;
            }
            2 => self.divider = self.divider & 0x700 | u16::from(value),
            3 => {
                self.divider = self.divider & 0xff | u16::from(value & 7) << 8;
                if value & 0x80 != 0 {
                    self.volume = self.envelope >> 4;
                    self.remaining = self.envelope & 7;
                    self.enabled = self.envelope & 0xf8 != 0;
                }
            }
            _ => {}
        }
    }

    pub(super) fn clock_envelope(&mut self) {
        if !self.enabled || self.remaining == 0 {
            return;
        }
        self.remaining -= 1;
        if self.remaining == 0 {
            self.volume = if self.envelope & 8 == 0 {
                self.volume.saturating_sub(1)
            } else {
                (self.volume + 1).min(15)
            };
            self.remaining = self.envelope & 7;
        }
    }

    pub(super) fn level(&mut self, time: i64) -> i32 {
        if !self.enabled {
            return 0;
        }
        self.advance(time);
        let mask = [0x80_u8, 0x81, 0xe1, 0x7e][usize::from(self.duty)];
        if mask & (1 << self.phase) == 0 {
            0
        } else {
            i32::from(self.volume)
        }
    }
}
