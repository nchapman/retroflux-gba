//! PSG channel 3. Wave RAM is a circular sequence of unpacked nibbles:
//! playback changes what the CPU sees after it switches banks.

const FRAME: i64 = 32_768;

#[derive(Default)]
pub(super) struct Wave {
    ram: [[u8; 32]; 2],
    control: u8,
    volume: u8,
    divider: u16,
    pub(super) playing: bool,
    next_sample: i64,
    held: i32,
    length: u16,
    timed: bool,
    next_length: i64,
    powered: bool,
}

crate::state::record!(Wave {
    ram, control, volume, divider, playing, next_sample, held, length, timed, next_length, powered,
} check |w| w.divider < 2048 && w.volume < 8 && w.length <= 256 && (0..=15).contains(&w.held)
    && w.ram.iter().flatten().all(|n| *n < 16)
    && [w.next_sample, w.next_length].iter().all(|n| (0..=i64::MAX / 2).contains(n)));

impl Wave {
    fn period(&self) -> i64 {
        8 * i64::from(2048 - self.divider)
    }

    fn advance(&mut self, time: i64) {
        if self.next_length == 0 {
            self.next_length = FRAME;
        }
        if time >= self.next_length {
            let ticks = 1 + (time - self.next_length) / (2 * FRAME);
            let first = self.next_length;
            self.next_length += ticks * 2 * FRAME;
            if self.timed && self.length != 0 {
                let elapsed = ticks.min(i64::from(self.length));
                self.length -= elapsed as u16;
                if self.length == 0 {
                    self.play_until(first + (elapsed - 1) * 2 * FRAME);
                    self.playing = false;
                }
            }
        }
        self.play_until(time);
    }

    fn play_until(&mut self, time: i64) {
        if !self.playing || time < self.next_sample {
            return;
        }
        let period = self.period();
        let steps = 1 + (time - self.next_sample) / period;
        self.next_sample += steps * period;
        let samples = if self.control & 0x20 != 0 {
            self.ram.as_flattened_mut()
        } else {
            &mut self.ram[usize::from(self.control >> 6 & 1)][..]
        };
        let count = steps as usize % samples.len();
        // A whole number of rotations leaves the previous latch as the
        // volume input, even if it has already been attenuated.
        let raw = if count == 0 {
            self.held
        } else {
            samples.rotate_left(count);
            i32::from(samples[samples.len() - 1])
        };
        self.held = match self.volume {
            0 => 0,
            1 => raw,
            2 => raw / 2,
            3 => raw / 4,
            _ => raw * 3 / 4,
        };
    }

    fn frequency_high(&mut self, time: i64, value: u8) {
        self.divider = self.divider & 0xff | u16::from(value & 7) << 8;
        let timed = value & 0x40 != 0;
        // Enabling length between a length tick and the next sequencer
        // tick clocks the counter immediately.
        let extra_tick = timed && self.next_length - time > FRAME;
        if extra_tick && !self.timed && self.length != 0 {
            self.length -= 1;
            self.playing &= self.length != 0;
        }
        self.timed = timed;
        if value & 0x80 != 0 {
            self.playing = self.control & 0x80 != 0;
            if self.length == 0 {
                self.length = 256 - u16::from(extra_tick);
            }
        }
        // Even a non-triggering high-byte write restarts the divider,
        // not the RAM sequence or the output latch.
        self.next_sample = time + 24 + self.period();
    }

    fn cpu_bank(&self) -> usize {
        usize::from(self.control & 0x40 == 0)
    }

    pub(super) fn write(&mut self, time: i64, address: u32, value: u8) {
        if address == 0x70 {
            // The bank selection takes effect before synchronizing the DAC.
            self.control = value;
        }
        if address != 0x73 {
            self.advance(time);
        }
        match address {
            0x70 => self.playing &= value & 0x80 != 0,
            0x72 => self.length = 256 - u16::from(value),
            0x73 => self.volume = value >> 5,
            0x74 => self.divider = self.divider & 0x700 | u16::from(value),
            0x75 => self.frequency_high(time, value),
            0x84 if value & 0x80 == 0 => {
                *self = Self {
                    ram: self.ram,
                    ..Self::default()
                }
            }
            0x84 if !self.powered => {
                self.powered = true;
                self.next_length = (time / FRAME + 1) * FRAME;
            }
            0x90..=0x9f => {
                let index = 2 * (address as usize & 15);
                let bank = &mut self.ram[self.cpu_bank()];
                bank[index] = value >> 4;
                bank[index + 1] = value & 15;
            }
            _ => {}
        }
    }

    pub(super) fn read(&self, address: u32) -> u8 {
        let index = 2 * (address as usize & 15);
        let bank = &self.ram[self.cpu_bank()];
        bank[index] << 4 | bank[index + 1]
    }

    pub(super) fn level(&mut self, time: i64) -> i32 {
        if time >= self.next_length || (self.playing && time >= self.next_sample) {
            self.advance(time);
        }
        self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(volume: u8) -> Wave {
        let mut wave = Wave::default();
        wave.write(0, 0x90, 0xfa);
        wave.write(0, 0x70, 0xc0);
        wave.write(0, 0x73, volume);
        wave.write(0, 0x74, 0xff);
        wave.write(0, 0x75, 0x87);
        wave
    }

    #[test]
    fn trigger_restarts_divider_but_preserves_sequence_and_output() {
        let mut wave = playing(0x20);
        assert_eq!(wave.level(31), 0);
        assert_eq!(wave.level(32), 15);
        wave.write(35, 0x75, 0x87);
        assert_eq!(wave.level(66), 15);
        assert_eq!(wave.level(67), 10);
        wave.write(68, 0x70, 0);
        assert_eq!(wave.level(100), 10);
        assert_eq!(wave.read(0x9f), 0xfa);
    }

    #[test]
    fn volume_is_applied_on_the_next_fetch() {
        for (code, expected) in [0, 15, 7, 3, 11, 11, 11, 11].into_iter().enumerate() {
            let mut wave = playing((code as u8) << 5);
            assert_eq!(wave.level(32), expected);
            wave.write(33, 0x73, 0);
            assert_eq!(wave.level(39), expected);
            assert_eq!(wave.level(40), 0);
        }
    }

    #[test]
    fn combined_playback_crosses_the_cpu_bank_boundary() {
        let mut wave = playing(0x20);
        wave.write(0, 0x90, 0x37);
        wave.write(0, 0x70, 0xe0);
        assert_eq!(wave.level(32), 3);
        assert_eq!(wave.read(0x90), 0x70);
        assert_eq!(wave.level(32 + 32 * 8), 15);
        wave.write(32 + 32 * 8, 0x84, 0);
        assert_eq!(wave.read(0x90), 0x70);
    }

    #[test]
    fn length_stops_fetches_on_the_first_tick_after_power_on() {
        let mut wave = Wave::default();
        wave.write(FRAME + 10, 0x84, 0x80);
        wave.write(FRAME + 10, 0x90, 0xfa);
        wave.write(FRAME + 10, 0x70, 0xc0);
        wave.write(FRAME + 10, 0x72, 0xff);
        wave.write(FRAME + 10, 0x73, 0x20);
        wave.write(FRAME + 10, 0x74, 0xff);
        wave.write(2 * FRAME - 32, 0x75, 0xc7);
        assert_eq!(wave.level(2 * FRAME), 15);
        assert_eq!(wave.level(2 * FRAME + 8), 15);
    }
}
