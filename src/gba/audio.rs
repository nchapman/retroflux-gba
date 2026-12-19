//! Direct Sound DAC, band-limited stereo output and frontend queue.
//! Timer overflows change the held FIFO values between DAC sample points.
//! The frontend sees completed four-sample blocks, not partial mixer events.

use super::{CYCLES_PER_FRAME, fifo::Fifo};
mod filter;
mod noise;
mod pulse;
mod wave;

pub(super) const SEQUENCER_INTERVAL: i64 = CPU_HZ / 512;

/// CPU clock rate in hertz.
pub const CPU_HZ: i64 = 16_777_216;
/// Output rate in hertz.
pub const SAMPLE_RATE: u32 = 32_768;
/// CPU cycles between sampling events.
pub const SAMPLE_INTERVAL: i64 = CPU_HZ / 0x4000;
/// Clock units a sampling event advances; every 0x800 units the mixer
/// completes a block of four samples.
const BLOCK_CLOCK: u32 = 0x800;
const BLOCK_SAMPLES: u32 = 4;
/// Samples the mixer holds for a frontend that stops draining.
const CAPACITY: u32 = 2 * NOMINAL_SAMPLES;

/// Samples one frame holds at the output rate, as the reference frontend
/// rounds it when it sizes its buffer.
pub const NOMINAL_SAMPLES: u32 =
    (SAMPLE_RATE as f32 * CYCLES_PER_FRAME as f32 / CPU_HZ as f32) as u32;

/// Stereo DAC with separate held input, filter history and queued samples.
#[derive(Default)]
pub struct Audio {
    /// Timer-clocked Direct Sound channels.
    pub fifo: Fifo,
    pulses: [pulse::Pulse; 2],
    wave: wave::Wave,
    noise: noise::Noise,
    routing: u16,
    sequencer_step: Option<u8>,
    channels: [filter::Filter; 2],
    previous: [i32; 2],
    interval_start: [[i32; 2]; 2],
    clock: u32,
    next_dac: i64,
}

crate::state::record!(Audio {
    fifo, pulses, wave, noise, routing, sequencer_step, channels, previous, interval_start, clock, next_dac,
} check |a| {
    let pending = if a.clock >= BLOCK_CLOCK / 2 { BLOCK_SAMPLES / 2 } else { 0 };
    let ready = a.channels[0].available();
    a.clock < BLOCK_CLOCK && a.clock.is_multiple_of(64) && a.sequencer_step.is_none_or(|s| s < 8)
        && (pending..=CAPACITY + BLOCK_SAMPLES).contains(&ready)
        && ready == a.channels[1].available()
        && a.previous.iter().chain(a.interval_start.iter().flatten()).all(|s| s.unsigned_abs() <= 1023 * 48)
});

impl Audio {
    pub(crate) fn valid_at(&self, now: i64) -> bool {
        self.next_dac.abs_diff(now) <= 2 * SAMPLE_INTERVAL as u64 && self.noise.valid_at(now)
    }

    pub(super) fn write_psg(&mut self, time: i64, address: u32, value: u8) {
        if matches!(address, 0x70..=0x75 | 0x84 | 0x90..=0x9f) {
            self.wave.write(time, address, value);
        }
        if matches!(address, 0x78..=0x7d | 0x84) {
            self.noise.write(time, address, value);
        }
        if matches!(address, 0x80 | 0x81) {
            self.noise.level(time);
            self.wave.level(time);
            for pulse in &mut self.pulses {
                pulse.level(time);
            }
        }
        match address {
            0x60 => self.pulses[0].write_sweep(time, value),
            0x62..=0x65 => self.pulses[0].write(time, address - 0x62, value),
            0x68..=0x69 => self.pulses[1].write(time, address - 0x68, value),
            0x6c..=0x6d => self.pulses[1].write(time, address - 0x6a, value),
            0x80 => self.routing = self.routing & 0xff00 | u16::from(value),
            0x81 => self.routing = self.routing & 0xff | u16::from(value) << 8,
            0x84 if value & 0x80 == 0 => {
                self.routing = 0;
                self.sequencer_step = None;
                self.pulses = Default::default();
            }
            0x84 if self.sequencer_step.is_none() => self.sequencer_step = Some(0),
            _ => {}
        }
    }

    pub(super) fn sequencer(&mut self, time: i64, bias: u16, control: u16) {
        self.before_timer(time, bias, control);
        if let Some(step) = &mut self.sequencer_step {
            *step = (*step + 1) & 7;
            self.wave.level(time);
            if *step & 3 == 3 {
                self.pulses[0].clock_sweep(time);
            }
            for pulse in &mut self.pulses {
                pulse.level(time);
                if *step == 0 {
                    pulse.clock_envelope();
                }
            }
        }
    }

    pub(super) fn channel_status(&self) -> u16 {
        u16::from(self.pulses[0].enabled)
            | u16::from(self.pulses[1].enabled) << 1
            | u16::from(self.wave.playing) << 2
            | u16::from(self.noise.playing) << 3
    }

    pub(super) fn wave_word(&mut self, time: i64, address: u32) -> u16 {
        self.wave.level(time);
        u16::from_le_bytes([self.wave.read(address), self.wave.read(address + 1)])
    }

    fn psg(&mut self, control: u16) -> [i32; 2] {
        let [a, b] = self.pulses.each_mut().map(|p| p.level(self.next_dac));
        let levels = [
            a,
            b,
            self.wave.level(self.next_dac),
            self.noise.level(self.next_dac),
        ];
        // Muted channels still clock their dividers and length counters.
        if levels == [0; 4] || self.routing >> 8 == 0 {
            return [0; 2];
        }
        [4, 0].map(|side| {
            let gain = i32::from((self.routing >> side) & 7) + 1;
            let mask = self.routing >> (8 + side);
            let mut sum = 0;
            for (i, level) in levels.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    sum += level;
                }
            }
            (sum * gain * 8) >> (4 - (control & 3))
        })
    }

    /// Commit DAC slots strictly before a timer changes its held sample.
    pub(super) fn before_timer(&mut self, time: i64, bias: u16, control: u16) {
        let period = 512 >> (bias >> 14);
        self.advance(time - period + 1, bias, control);
    }

    /// Reset clears the filter and queue but retains the delta baseline
    /// and the two mixer slots read by the startup event.
    pub(super) fn inherit_dac(&mut self, old: &Self) {
        self.previous = old.previous;
        self.interval_start = old.interval_start;
    }

    /// Publish the completed mixer interval, including the startup interval.
    pub(super) fn sample(&mut self, time: i64, bias: u16, control: u16) {
        if time == 0 {
            for levels in self.interval_start {
                self.push(levels, 512);
            }
            return;
        }
        self.advance(time, bias, control);
    }

    fn advance(&mut self, time: i64, bias: u16, control: u16) {
        if self.next_dac >= time {
            return;
        }
        let period = 512 >> (bias >> 14);
        let (left, right) = self.fifo.levels(control);
        while self.next_dac < time {
            let [pl, pr] = self.psg(control);
            self.next_dac += i64::from(period);
            if self.available() >= CAPACITY {
                continue;
            }
            let center = i32::from(bias & 0x3ff);
            let dac = [left + pl, right + pr].map(|s| ((s + center).clamp(0, 1023) - center) * 48);
            self.push(dac, period);
        }
    }

    fn push(&mut self, levels: [i32; 2], period: u32) {
        // A drain preserves only 18 filter slots beyond the readable queue.
        // Keep each 16-slot impulse within that tail by committing two samples
        // at a time, even though the frontend sees only complete blocks.
        let half = BLOCK_CLOCK / 2;
        let offset = self.clock % half;
        if offset == 0 {
            self.interval_start[0] = levels;
        } else if offset == period {
            self.interval_start[1] = levels;
        }
        for (i, level) in levels.into_iter().enumerate() {
            let change = level - self.previous[i];
            if change != 0 {
                self.channels[i].add(offset, change);
                self.previous[i] = level;
            }
        }
        if offset + period >= half {
            for channel in &mut self.channels {
                channel.commit_pair();
            }
        }
        self.clock = (self.clock + period) % BLOCK_CLOCK;
    }

    /// Stereo output pairs available to the frontend.
    pub fn available(&self) -> u32 {
        let pending = if self.clock >= BLOCK_CLOCK / 2 {
            BLOCK_SAMPLES / 2
        } else {
            0
        };
        self.channels[0].available() - pending
    }

    /// Drain at most the requested number of pairs, retaining filter history.
    ///
    /// # Errors
    /// Returns a filtering error if a channel overran or lost synchronization.
    pub fn take(&mut self, count: usize) -> Result<Vec<[i16; 2]>, &'static str> {
        if self.channels[0].available() != self.channels[1].available() {
            return Err("unbalanced stereo output");
        }
        let count = count.min(self.available() as usize);
        let mut samples = vec![[0; 2]; count];
        for (index, channel) in self.channels.iter_mut().enumerate() {
            channel.drain(&mut samples, index);
        }
        Ok(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_replays_the_first_two_dac_slots_against_the_last_level() {
        use crate::gba::Gba;

        let mut gba = Gba::new(vec![0; 512]);
        for _ in 0..8 {
            gba.sys.audio.push([960, -960], 512);
        }
        // At double resolution a mixer interval holds four DAC slots.
        for level in [192, 384, 576, 768] {
            gba.sys.audio.push([level, -level], 256);
        }
        gba.reset();
        let audio = &mut gba.sys.audio;
        assert_eq!(audio.available(), 0);
        audio.sample(0, 512, 0);
        audio.sample(15 * SAMPLE_INTERVAL, 512, 0);

        // The filter itself starts empty. The startup interval reuses two
        // levels at normal resolution before the reset mixer goes silent.
        let mut expected = Audio::default();
        for level in [192, 384].into_iter().chain([0; 30]) {
            expected.push([level - 768, 768 - level], 512);
        }
        assert_eq!(audio.take(32).unwrap(), expected.take(32).unwrap());
    }

    #[test]
    fn unrouted_noise_clocks_length_at_the_dac() {
        let mut audio = Audio::default();
        audio.write_psg(0, 0x78, 63);
        audio.write_psg(0, 0x79, 0x58);
        audio.write_psg(0, 0x7d, 0xc0);
        audio.sample(SEQUENCER_INTERVAL, 512, 0);
        assert_eq!(audio.channel_status(), 8);
        assert_eq!(audio.previous, [0, 0]);
        audio.sample(SEQUENCER_INTERVAL + SAMPLE_INTERVAL, 512, 0);
        assert_eq!(audio.channel_status(), 0);
    }

    #[test]
    fn draining_during_a_partial_block_preserves_the_filter_tail() {
        fn render(drain_early: bool) -> Vec<[i16; 2]> {
            let mut audio = Audio::default();
            let mut output = Vec::new();
            for slot in 0..64 {
                let level = if slot == 14 { 24_000 } else { 0 };
                audio.push([level, -level], 256);
                if slot == 14 && drain_early {
                    assert_eq!(audio.available(), 4);
                    output.extend(audio.take(4).unwrap());
                }
            }
            output.extend(audio.take(32).unwrap());
            output
        }
        assert_eq!(render(true), render(false));
    }

    #[test]
    fn irq_refill_closes_a_dac_slot_before_the_fifo_clock() {
        use crate::{
            gba::{Gba, io},
            timeline::Event,
        };
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        gba.fire_due();
        gba.sys.set_reg(io::IE, 1);
        gba.sys.set_reg(io::IF, 1);
        gba.sys.set_reg(io::IME, 1);
        gba.sys.set_reg(io::SOUNDCNT_X, 0x80);
        gba.sys.set_reg(io::SOUNDCNT_HI, 0x0100);
        gba.sys.audio.fifo.write(0, 0x0201);
        gba.sys.timer_tick(0, 0);
        // IRQ entry adds two cycles to this batch of due callbacks. The
        // first slot closes at 512, before the second FIFO byte takes over.
        gba.sys.timeline.schedule(Event::Irq, 510, 0);
        gba.sys.timeline.schedule(Event::Timer0, 510, 0);
        gba.sys.timeline.advance(510);
        gba.fire_due();
        assert_eq!(gba.sys.audio.previous, [0, 2 * 48]);
        assert_eq!(gba.sys.audio.fifo.levels(0x0100), (0, 4));
    }

    #[test]
    fn direct_sound_routing_applies_to_the_whole_unmixed_block() {
        use crate::{arm::Cpu, gba::System};
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, 0x0400_0084, 0x80);
        sys.write16(&mut cpu, 0x0400_0082, 0x0100);
        sys.write32(&mut cpu, 0x0400_00a0, 7);
        sys.timer_tick(0, 0);
        cpu.cycles = 768;
        sys.write16(&mut cpu, 0x0400_0082, 0x0200);
        assert_eq!(sys.audio.next_dac, 0);
        sys.audio.sample(1024, 512, sys.reg(0x82));
        assert_eq!(sys.audio.previous, [7 * 2 * 48, 0]);
    }

    #[test]
    fn queue_grows_in_blocks_of_four_per_two_events() {
        let mut audio = Audio::default();
        audio.sample(0, 512, 0);
        assert_eq!(audio.available(), 0);
        audio.sample(1024, 512, 0);
        assert_eq!(audio.available(), 4);
        for i in 2..41 {
            audio.sample(i * SAMPLE_INTERVAL, 512, 0);
        }
        assert_eq!(audio.available(), 80);
        assert_eq!(audio.take(545).unwrap().len(), 80);
        assert_eq!(audio.take(1).unwrap().len(), 0);
    }

    #[test]
    fn queue_stops_at_capacity_and_tracks_resolution() {
        let mut audio = Audio::default();
        for i in 0..1000 {
            audio.sample(i * SAMPLE_INTERVAL, 512, 0);
        }
        assert_eq!(audio.available(), CAPACITY);
        let mut finer = Audio::default();
        finer.sample(0, 0x8200, 0);
        assert_eq!(finer.available(), 0);
        finer.sample(1024, 0x8200, 0);
        assert_eq!(finer.available(), 4);
        assert_eq!(NOMINAL_SAMPLES, 548);
        assert_eq!(SAMPLE_INTERVAL, 1024);
    }
}
