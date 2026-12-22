// SPDX-License-Identifier: GPL-2.0-only
// Blip Buffer, Copyright (C) 2003-2009 Shay Green.
// Rust port, Copyright (c) 2015 Mathijs van de Nes (MIT).
// Retroflux contributors adapted the filter for fixed-rate output and snapshots.
// 2026-12-19: We apply GPL version 2 only to this copy under LGPL 2.1 §3.
// See LICENSE and NOTICE-blip_buf for the terms and upstream attribution.

//! Fixed-rate adaptation of blip_buf 0.2.1.
//! Its public API cannot snapshot pending impulses or the high-pass integrator.
//! Here one output sample is exactly 512 clocks, and a commit always advances
//! two samples, so the fractional origin stays at half an input clock.
use super::MAX_READY;
use retroflux_dsp::floor_pcm;

#[cfg(test)]
mod drain_work;

const TAIL: usize = 18;
const SLOTS: usize = MAX_READY as usize + TAIL;

pub(super) struct Filter {
    integrator: i32,
    ready: usize,
    impulses: Vec<i32>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            integrator: 0,
            ready: 0,
            impulses: vec![0; SLOTS],
        }
    }
}

crate::state::record!(Filter { integrator, ready, impulses }
    check |f| f.ready <= MAX_READY as usize);

impl Filter {
    pub(super) fn available(&self) -> u32 {
        self.ready as u32
    }

    pub(super) fn add(&mut self, offset: u32, change: i32) {
        // 32 phases per sample, 16 clocks per phase. Half a clock is
        // 1/32 of a phase, including for negative amplitude changes.
        let start = self.ready + (offset / 512) as usize;
        let phase = (offset / 16 % 32) as usize;
        let b = change >> 5;
        let a = change - b;
        let taps = &mut self.impulses[start..start + 16];
        for i in 0..8 {
            taps[i] = taps[i].wrapping_add(BL_STEP[phase][i] * a + BL_STEP[phase + 1][i] * b);
            taps[15 - i] =
                taps[15 - i].wrapping_add(BL_STEP[32 - phase][i] * a + BL_STEP[31 - phase][i] * b);
        }
    }

    pub(super) fn commit_pair(&mut self) {
        self.ready += 2;
    }

    pub(super) fn drain(&mut self, samples: &mut [[i16; 2]], channel: usize) {
        for (pair, &delta) in samples.iter_mut().zip(&self.impulses) {
            let pcm = floor_pcm::<15>(self.integrator);
            pair[channel] = pcm;
            self.integrator = self
                .integrator
                .wrapping_add(delta)
                .wrapping_sub(i32::from(pcm) << 6);
        }
        let end = self.ready + TAIL;
        self.ready -= samples.len();
        self.impulses.copy_within(samples.len()..end, 0);
        self.impulses[self.ready + TAIL..end].fill(0);
    }
}

#[test]
fn partial_drains_use_clipped_feedback_and_preserve_the_other_channel() {
    let mut filter = Filter {
        integrator: -1,
        ..Filter::default()
    };
    filter.impulses[0] = i32::MAX - 63;
    filter.commit_pair();
    let mut samples = [[42, 0]; 2];
    filter.drain(&mut samples[..1], 1);
    assert_eq!(filter.integrator, i32::MAX);
    filter.drain(&mut samples[1..], 1);
    assert_eq!(samples, [[42, -1], [42, i16::MAX]]);
    assert_eq!(filter.integrator, i32::MAX - (32767 << 6));

    filter.integrator = i32::MIN;
    filter.commit_pair();
    filter.drain(&mut samples[..1], 1);
    assert_eq!(samples[0], [42, i16::MIN]);
    assert_eq!(filter.integrator, i32::MIN + (32768 << 6));
}

#[test]
fn all_dac_phases_and_partial_drains_match_blip_buf() {
    let mut filter = Filter::default();
    let mut reference = blip_buf::BlipBuf::new(MAX_READY);
    reference
        .set_rates(super::CPU_HZ as f64, f64::from(super::SAMPLE_RATE))
        .unwrap();
    reference.clear();
    let mut level = 0;
    for block in 0..1024 {
        for offset in (0..1024).step_by(64) {
            let next = ((block * 79 + offset as i32 * 11) % 900 - 450) * 48;
            filter.add(offset, next - level);
            reference.add_delta(offset, next - level).unwrap();
            level = next;
        }
        filter.commit_pair();
        reference.end_frame(1024).unwrap();
        if block % 31 == 30 || block == 1023 {
            let mut expected = vec![0; filter.ready - 1];
            let mut actual = vec![[0; 2]; expected.len()];
            assert_eq!(reference.read_samples(&mut expected, false), actual.len());
            filter.drain(&mut actual, 0);
            assert!(actual.iter().map(|s| s[0]).eq(expected));
        }
    }
}

const BL_STEP: &[[i32; 8]] = &[
    [43, -115, 350, -488, 1136, -914, 5861, 21022],
    [44, -118, 348, -473, 1076, -799, 5274, 21001],
    [45, -121, 344, -454, 1011, -677, 4706, 20936],
    [46, -122, 336, -431, 942, -549, 4156, 20829],
    [47, -123, 327, -404, 868, -418, 3629, 20679],
    [47, -122, 316, -375, 792, -285, 3124, 20488],
    [47, -120, 303, -344, 714, -151, 2644, 20256],
    [46, -117, 289, -310, 634, -17, 2188, 19985],
    [46, -114, 273, -275, 553, 117, 1758, 19675],
    [44, -108, 255, -237, 471, 247, 1356, 19327],
    [43, -103, 237, -199, 390, 373, 981, 18944],
    [42, -98, 218, -160, 310, 495, 633, 18527],
    [40, -91, 198, -121, 231, 611, 314, 18078],
    [38, -84, 178, -81, 153, 722, 22, 17599],
    [36, -76, 157, -43, 80, 824, -241, 17092],
    [34, -68, 135, -3, 8, 919, -476, 16558],
    [32, -61, 115, 34, -60, 1006, -683, 16001],
    [29, -52, 94, 70, -123, 1083, -862, 15422],
    [27, -44, 73, 106, -184, 1152, -1015, 14824],
    [25, -36, 53, 139, -239, 1211, -1142, 14210],
    [22, -27, 34, 170, -290, 1261, -1244, 13582],
    [20, -20, 16, 199, -335, 1301, -1322, 12942],
    [18, -12, -3, 226, -375, 1331, -1376, 12293],
    [15, -4, -19, 250, -410, 1351, -1408, 11638],
    [13, 3, -35, 272, -439, 1361, -1419, 10979],
    [11, 9, -49, 292, -464, 1362, -1410, 10319],
    [9, 16, -63, 309, -483, 1354, -1383, 9660],
    [7, 22, -75, 322, -496, 1337, -1339, 9005],
    [6, 26, -85, 333, -504, 1312, -1280, 8355],
    [4, 31, -94, 341, -507, 1278, -1205, 7713],
    [3, 35, -102, 347, -506, 1238, -1119, 7082],
    [1, 40, -110, 350, -499, 1190, -1021, 6464],
    [0, 43, -115, 350, -488, 1136, -914, 5861],
];
