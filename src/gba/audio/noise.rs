//! PSG channel 4. The noise divider runs from the trigger cycle, while
//! length and envelope changes follow the shared 512 Hz sequencer.

const TICK: i64 = 32_768;

#[derive(Default)]
pub(super) struct Noise {
    polynomial: u8,
    shift: u16,
    edge: i64,
    sample: u8,
    pub(super) playing: bool,
    length: u8,
    timed: bool,
    envelope: u8,
    volume: u8,
    delay: u8,
    origin: Option<i64>,
    tick: i64,
}

crate::state::record!(Noise {
    polynomial, shift, edge, sample, playing, length, timed, envelope, volume, delay, origin, tick,
} check |n| n.length <= 64 && n.volume <= 15 && n.sample <= 15
    && [n.edge, n.origin.unwrap_or_default(), n.tick].iter().all(|t| (0..=i64::MAX / 2).contains(t)));

impl Noise {
    pub(super) fn valid_at(&self, now: i64) -> bool {
        // After narrowing the divider, leftover high bits prevent skipping
        // whole cycles. A playing wide value cannot have missed more than
        // one maximum-length divider period plus DAC callback lateness.
        const MAX_PERIOD: u64 = (64 * 7) << 15;
        if self.playing
            && self.shift >= 1 << self.width()
            && self.edge.abs_diff(now) > MAX_PERIOD + 2 * super::SAMPLE_INTERVAL as u64
        {
            return false;
        }
        // A clocked envelope/length counter cannot be arbitrarily far behind.
        let tick = now / TICK - self.origin.unwrap_or_default();
        (!self.timed && self.delay == 0) || self.tick.abs_diff(tick) <= 2
    }

    pub(super) fn write(&mut self, time: i64, address: u32, value: u8) {
        // A master-enable edge starts the sequencer on the next global tick.
        if address == 0x84 {
            if value & 0x80 == 0 {
                *self = Self::default();
            } else if self.origin.is_none() {
                self.origin = Some(time / TICK);
                self.tick = 0;
            }
            return;
        }
        self.advance(time);
        match address {
            0x78 => self.length = 64 - (value & 63),
            0x79 => {
                self.envelope = value;
                self.playing &= value & 0xf8 != 0;
                let pace = self.pace();
                if self.delay == 0 || pace == 0 {
                    self.delay = pace;
                }
            }
            0x7c => self.polynomial = value,
            0x7d => self.control(time, value),
            _ => {}
        }
    }

    fn control(&mut self, time: i64, value: u8) {
        let timed = value & 0x40 != 0;
        // Enabling length when the next tick won't clock it costs one count.
        let extra = timed && self.tick & 1 != 0;
        if extra && !self.timed {
            self.clock_length();
        }
        self.timed = timed;
        if value & 0x80 != 0 {
            if self.length == 0 {
                self.length = 64 - u8::from(extra);
            }
            self.playing = self.envelope & 0xf8 != 0;
            self.volume = self.envelope >> 4;
            self.delay = self.pace();
            self.shift = (1 << self.width()) - 1;
            self.edge = time;
        }
    }

    fn width(&self) -> u8 {
        if self.polynomial & 8 == 0 { 15 } else { 7 }
    }

    fn clock_length(&mut self) {
        self.length = self.length.saturating_sub(1);
        self.playing &= self.length != 0;
    }

    fn pace(&self) -> u8 {
        let limit = if self.envelope & 8 == 0 { 0 } else { 15 };
        if self.volume == limit {
            0
        } else {
            self.envelope & 7
        }
    }

    fn clock_envelope(&mut self) {
        if !self.playing || self.delay == 0 {
            return;
        }
        self.delay -= 1;
        if self.delay == 0 {
            self.volume = if self.envelope & 8 == 0 {
                self.volume.saturating_sub(1)
            } else {
                (self.volume + 1).min(15)
            };
            self.delay = self.pace();
            if self.sample != 0 {
                self.sample = self.volume;
            }
        }
    }

    fn advance(&mut self, time: i64) {
        let now = time / TICK - self.origin.unwrap_or_default();
        if !self.timed && self.delay == 0 {
            self.tick = self.tick.max(now);
        }
        while self.tick < now {
            self.tick += 1;
            if self.timed && self.tick & 1 != 0 {
                self.clock_length();
            }
            if self.tick & 7 == 0 {
                self.clock_envelope();
            }
        }
        if !self.playing {
            return;
        }
        let ratio = i64::from(self.polynomial & 7);
        let period = (64 * ratio).max(32) << (self.polynomial >> 4);
        let taps = 3 << (self.width() - 2);
        // The 7- and 15-bit dividers repeat after 127 and 32767 shifts.
        // A width change can leave high bits outside the new register.
        let mask = (1 << self.width()) - 1;
        let cycle = period * i64::from(mask);
        if self.shift <= mask && time - self.edge >= cycle + period {
            // Always leave a final edge to refresh the held sample.
            self.edge += (time - self.edge - period) / cycle * cycle;
        }
        while time - self.edge >= period {
            self.edge += period;
            let high = self.shift & 1 != 0;
            self.shift >>= 1;
            if high {
                self.shift ^= taps;
            }
            self.sample = if high { self.volume } else { 0 };
        }
    }

    #[inline(always)]
    pub(super) fn level(&mut self, time: i64) -> i32 {
        // With no length or envelope edge pending, silent noise cannot
        // change its latch. The next register write catches up the divider.
        if !self.timed
            && self.delay == 0
            && self.volume == 0
            && self.sample == 0
            && self.shift < 1 << self.width()
        {
            return 0;
        }
        if self.playing || time / TICK - self.origin.unwrap_or_default() > self.tick {
            self.advance(time);
        }
        // The DAC holds the last shifted bit even across a stop or retrigger.
        i32::from(self.sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_divider_catches_up_before_an_envelope_write() {
        for polynomial in [0, 8] {
            let mut fast = Noise::default();
            let mut stepped = Noise::default();
            for noise in [&mut fast, &mut stepped] {
                noise.write(0, 0x79, 8);
                noise.write(0, 0x7c, polynomial);
                noise.write(0, 0x7d, 0x80);
            }
            // Cross several whole divider sequences, then begin a rising
            // envelope without retriggering or resetting the divider.
            let end = 3 * 32767 * 32 + 17;
            for time in (0..end).step_by(256) {
                stepped.advance(time);
                assert_eq!(fast.level(time), 0);
            }
            for noise in [&mut fast, &mut stepped] {
                noise.write(end, 0x79, 9);
            }
            assert_eq!(fast.edge, stepped.edge);
            assert_eq!(fast.shift, stepped.shift);
            assert_eq!(fast.tick, stepped.tick);
            for time in (end..end + 16 * TICK).step_by(256) {
                stepped.advance(time);
                assert_eq!(fast.level(time), i32::from(stepped.sample));
            }
        }
    }

    #[test]
    fn silent_timed_noise_still_stops_at_length_expiry() {
        let mut noise = Noise::default();
        noise.write(0, 0x78, 63);
        noise.write(0, 0x79, 8);
        noise.write(0, 0x7d, 0xc0);
        assert!(noise.playing);
        assert_eq!(noise.level(TICK), 0);
        assert!(!noise.playing);
    }

    #[test]
    fn first_low_bit_depends_on_width_and_divider() {
        for (polynomial, period, width) in [(0, 32, 15), (0x2b, 768, 7)] {
            let mut noise = Noise::default();
            noise.write(0, 0x79, 0x58);
            noise.write(0, 0x7c, polynomial);
            noise.write(17, 0x7d, 0x80);
            assert_eq!(noise.level(16 + period), 0);
            assert_eq!(noise.level(17 + period), 5);
            assert_eq!(noise.level(16 + width * period), 5);
            assert_eq!(noise.level(17 + width * period), 0);
        }
    }

    #[test]
    fn envelope_uses_master_phase_not_trigger_phase() {
        let mut noise = Noise::default();
        noise.write(2 * TICK + 5, 0x84, 0x80);
        noise.write(5 * TICK, 0x79, 0x61);
        noise.write(5 * TICK, 0x7c, 0xa0);
        noise.write(5 * TICK, 0x7d, 0x80);
        assert_eq!(noise.level(10 * TICK - 1), 6);
        assert_eq!(noise.level(10 * TICK), 5);
        assert_eq!(noise.level(18 * TICK), 4);
    }

    #[test]
    fn length_stop_and_retrigger_hold_the_last_sample_until_the_next_edge() {
        let mut noise = Noise::default();
        noise.write(0, 0x78, 63);
        noise.write(0, 0x79, 0x70);
        noise.write(0, 0x7c, 0x90);
        noise.write(0, 0x7d, 0xc0);
        assert_eq!(noise.level(TICK / 2), 7);
        assert_eq!(noise.level(8 * TICK), 7);
        noise.write(8 * TICK, 0x79, 0x30);
        noise.write(8 * TICK, 0x7d, 0x80);
        assert_eq!(noise.level(8 * TICK + 1), 7);
        assert_eq!(noise.level(9 * TICK), 3);
    }

    #[test]
    fn stale_wide_shift_register_cannot_force_unbounded_narrow_clocking() {
        // After a switch to seven taps, high bits must drain before the
        // periodic fast-forward applies. They cannot survive a long gap.
        let mut noise = Noise::default();
        noise.write(0, 0x79, 0x78);
        noise.write(0, 0x7d, 0x80);
        noise.write(0, 0x7c, 8);
        assert!(noise.valid_at(32));
        assert!(!noise.valid_at(i64::MAX / 2));
    }
}
