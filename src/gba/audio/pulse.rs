//! PSG square channels. The frequency divider and duty position run
//! independently of the envelope retrigger.

#[derive(Default)]
pub(super) struct Pulse {
    divider: u16,
    sweep: u8,
    shadow: u16,
    sweep_delay: u8,
    subtracted: bool,
    phase: u8,
    edge: i64,
    duty: u8,
    envelope: u8,
    volume: u8,
    sample: i32,
    remaining: u8,
    pub(super) enabled: bool,
}

crate::state::record!(Pulse {
    divider, sweep, shadow, sweep_delay, subtracted, phase, edge, duty, envelope, volume, sample, remaining, enabled,
} check |p| p.divider < 2048 && p.shadow < 2048 && p.duty < 4 && p.phase < 8 && p.volume <= 15
    && (0..=15).contains(&p.sample) && (0..=i64::MAX / 2).contains(&p.edge));

impl Pulse {
    fn advance(&mut self, time: i64) {
        let period = 16 * i64::from(2048 - self.divider);
        if time - self.edge < period {
            return;
        }
        let steps = (time - self.edge) / period;
        self.phase = self.phase.wrapping_add(steps as u8) & 7;
        self.edge += steps * period;
        self.latch();
    }

    pub(super) fn write_sweep(&mut self, time: i64, value: u8) {
        self.advance(time);
        if self.subtracted && value & 8 == 0 {
            self.enabled = false;
        }
        // Negate history belongs to the old sweep. A zero pace also cancels
        // any pending calculation, including its negate side effect.
        if value & 0x70 == 0 {
            self.sweep_delay = 0;
        }
        self.sweep = value;
        self.subtracted = false;
    }

    fn sweep_target(&mut self) -> u16 {
        let delta = self.shadow >> (self.sweep & 7);
        if self.sweep & 8 != 0 {
            self.subtracted = true;
            self.shadow - delta
        } else {
            self.shadow + delta
        }
    }

    // A trigger starts the sweep timer even with the DAC disabled. Its
    // divider changes affect the phase caught up on the next write.
    pub(super) fn clock_sweep(&mut self, time: i64) {
        if self.sweep_delay == 0 {
            return;
        }
        self.sweep_delay -= 1;
        if self.sweep_delay == 0 {
            self.sweep_delay = self.sweep >> 4 & 7;
            let target = self.sweep_target();
            if target >= 2048 {
                self.enabled = false;
            } else if self.sweep & 7 != 0 {
                self.level(time);
                self.divider = target;
                self.shadow = target;
                // The overflow detector looks one sweep ahead.
                self.enabled &= self.sweep_target() < 2048;
            }
        }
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
                    self.latch();
                    self.enabled = self.envelope & 0xf8 != 0;
                    self.shadow = self.divider;
                    self.sweep_delay = self.sweep >> 4 & 7;
                    self.subtracted = false;
                    if self.sweep & 7 != 0 && self.sweep_target() >= 2048 {
                        self.enabled = false;
                    }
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
            self.latch();
        }
    }

    #[inline(always)]
    pub(super) fn level(&mut self, time: i64) -> i32 {
        // A silent envelope with no pending rise only clocks the phase on
        // register writes. Sweep still updates the divider in the meantime.
        let rising = self.envelope & 8 != 0 && self.envelope & 7 != 0;
        if self.enabled && (self.volume != 0 || rising) {
            self.advance(time);
        }
        // Stopping the divider does not clear the DAC latch.
        self.sample
    }

    fn latch(&mut self) {
        let mask = [0x80_u8, 0x81, 0xe1, 0x7e][usize::from(self.duty)];
        self.sample = if mask & (1 << self.phase) == 0 {
            0
        } else {
            i32::from(self.volume)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_subtractive_sweep_starts_a_new_negate_history() {
        let mut pulse = Pulse::default();
        pulse.write_sweep(0, 0x19);
        pulse.write(0, 1, 0x40);
        pulse.write(0, 3, 0x84);
        pulse.clock_sweep(16384);
        pulse.write_sweep(16384, 0x08);
        pulse.clock_sweep(32768);
        pulse.write_sweep(32768, 0);
        assert!(pulse.enabled);
    }

    #[test]
    fn sweep_checks_overflow_on_trigger_and_after_each_update() {
        let mut pulse = Pulse::default();
        pulse.write_sweep(0, 0x21); // Add half every two sweep ticks.
        pulse.write(0, 1, 0x50);
        pulse.write(0, 3, 0x86);
        assert!(!pulse.enabled);
        pulse.write(0, 3, 0x84);
        pulse.clock_sweep(0);
        assert_eq!(pulse.divider, 1024);
        pulse.clock_sweep(0);
        assert_eq!(pulse.divider, 1536);
        assert!(!pulse.enabled); // Lookahead would reach 2304.
    }

    #[test]
    fn disabled_dac_keeps_clocking_a_triggered_sweep_without_enabling_output() {
        let mut pulse = Pulse::default();
        pulse.write_sweep(0, 0x16);
        pulse.write(0, 1, 2);
        pulse.write(0, 3, 0x84);
        assert!(!pulse.enabled);
        pulse.clock_sweep(98304);
        assert_eq!(pulse.divider, 1040);
        assert!(!pulse.enabled);
    }

    #[test]
    fn silent_sweep_changes_frequency_but_defers_phase_until_the_next_write() {
        let mut pulse = Pulse::default();
        pulse.write_sweep(0, 0x19);
        pulse.write(0, 1, 0x08);
        pulse.write(0, 3, 0x84);
        pulse.level(16384);
        pulse.clock_sweep(16384);
        assert_eq!(pulse.divider, 512);
        pulse.write(24576, 1, 0x50);
        assert_eq!(pulse.phase, 1);
        assert_eq!(pulse.edge, 24576);
    }

    #[test]
    fn stopped_pulse_holds_the_sample_until_a_register_write_clocks_it() {
        let mut pulse = Pulse::default();
        pulse.write(0, 0, 0x80);
        pulse.write(0, 1, 0x50);
        pulse.write(0, 3, 0x80);
        pulse.write(0, 1, 0);
        assert_eq!(pulse.level(32768), 5);
        pulse.write(32768, 2, 0);
        assert_eq!(pulse.level(32768), 0);
    }
}
