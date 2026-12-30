//! The original probe ROMs in `tests/probes`, assembled at test time, must
//! present exactly the frames the reference core presented when
//! `tools/record_probes.py` recorded `tests/probes/expected`.
//!
//! Sample counts per step are recorded alongside the hashes; they are
//! compared on every step, independently of audio content.

use std::{path::PathBuf, process::Command};

use native_retroflux_gba::Core;
use retroflux_sdk::{Content, Load};
use retroflux_test_host::TestHost;
use sha2::{Digest, Sha256};

/// Probes whose frames the machine reproduces. Add a probe here once it
/// matches; a probe listed but not matching fails the test.
const MATCHING: &[&str] = &[
    "serial",
    "flash",
    "flashbusy",
    "prefetch",
    "biosdata",
    "layers",
    "videoaffine",
    "videoobj",
    "bitmap",
    "blankcache",
    "mosaic",
    "colors",
    "reset_regs",
    "spin",
    "intrwait",
    "irqonly",
    "irqbus",
    "ldmstall",
];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Assemble `tests/probes/NAME.s` into a cartridge image.
fn build_probe(name: &str) -> Vec<u8> {
    let out = std::env::temp_dir().join(format!(
        "retroflux-gba-probe-{}-{:?}-{name}",
        std::process::id(),
        std::thread::current().id()
    ));
    let rom = out.with_extension("gba");
    let build = Command::new("python3")
        .arg(repo_root().join("tools/mkrom.py"))
        .arg(repo_root().join(format!("tests/probes/{name}.s")))
        .arg(&rom)
        .output()
        .expect("run tools/mkrom.py");
    assert!(
        build.status.success(),
        "mkrom.py failed for {name}:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let bytes = std::fs::read(&rom).expect("read assembled probe");
    std::fs::remove_file(rom).expect("remove assembled probe");
    bytes
}

/// Recorded steps: `(step, sha256 of the raw RGB565 frame, audio samples)`.
fn expected(name: &str) -> Vec<(usize, String, usize)> {
    let text =
        std::fs::read_to_string(repo_root().join(format!("tests/probes/expected/{name}.txt")))
            .expect("read recorded reference");
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split_whitespace();
            let step = fields.next().and_then(|f| f.parse().ok()).expect("step");
            let digest = fields.next().expect("digest").to_owned();
            let samples = fields.next().and_then(|f| f.parse().ok()).expect("samples");
            (step, digest, samples)
        })
        .collect()
}

fn audio_digest(name: &str) -> String {
    let rom = build_probe(name);
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(3).unwrap();
    let mut hash = Sha256::new();
    for pair in host.audio.samples() {
        hash.update(pair.left.to_le_bytes());
        hash.update(pair.right.to_le_bytes());
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn snapshots_reject_bad_magic_and_keep_newer_battery_data() {
    use retroflux_test_host::conformance::{Checks, Frame};

    let rom = build_probe("conformance");
    let frames = [Frame::default(); 20];
    let load = Load::content(Content::Bytes(&rom));
    for boot in [load, load.options(&[("mgba_frameskip", "2")])] {
        let checks = Checks::<Core>::new(boot, &frames).with_state();
        checks.rejects_corruption(5, |bytes| bytes[0] ^= 1).unwrap();
        checks.restore_with_newer_persistence(5, 15).unwrap();
    }
}

#[test]
fn conformance_probe_animates_plays_audio_and_updates_sram() {
    let rom = build_probe("conformance");
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    let initial = host.save_ram().unwrap();
    host.run_frames(59).unwrap();
    let previous = host.video.last_frame().unwrap().data.to_vec();
    let start = host.audio.samples().len();
    host.run_frames(1).unwrap();
    assert_ne!(host.video.last_frame().unwrap().data, previous);
    assert!(
        host.audio.samples()[start..]
            .iter()
            .any(|sample| sample.left != 0 && sample.right != 0)
    );
    let saved = host.save_ram().unwrap();
    assert_ne!(saved[0], initial[0]);
    host.reset().unwrap();
    assert_eq!(host.save_ram().unwrap(), saved);
}

#[test]
fn spinning_wait_exposes_the_interrupted_pc_on_frame_four() {
    // The original TEST cartridge doesn't trigger the reference's known
    // wait policy. Compare the spinning control, not a game-specific fix.
    let rom = build_probe("idlewait");
    let mut host = TestHost::<Core>::load(
        Load::content(Content::Bytes(&rom)).options(&[("mgba_idle_optimization", "Don't Remove")]),
    )
    .unwrap();
    host.run_frames(4).unwrap();
    let pixel = &host.video.last_frame().unwrap().data[..2];
    assert_eq!(pixel, 0xd500u16.to_ne_bytes()); // RGB565 expanded to #d6a200
}

#[test]
fn zero_period_sweep_keeps_the_trigger_frequency() {
    assert_eq!(
        audio_digest("sweepzero"),
        "d7982eda614a8e91dc2e026f53ccbb1b22048803241b0c380cf1379c291eac69"
    );
}

#[test]
fn routing_and_envelope_match_the_reference() {
    assert_eq!(
        audio_digest("envelope"),
        "6a3995d71102c3b0c434ad3e6c549e329b82e79957a9913c8b37b0ee1c1b99d2"
    );
}

#[test]
fn wave_ram_matches_the_reference() {
    assert_eq!(
        audio_digest("wave"),
        "1f806d74b2364a5660207767a9e885db3832ea910cdaadd6e1eb9a0d336b322d"
    );
}

#[test]
fn noise_matches_the_reference() {
    assert_eq!(
        audio_digest("noise"),
        "1cfb3ec2e40a2640851c3b2bf420dca5db6da2df5773ac8f11bf59cb474b3d97"
    );
}

#[test]
fn timer_overflow_phase_matches_the_reference() {
    assert_eq!(
        audio_digest("dacphase"),
        "2f26d7edcf25cd271c706d117a9b3c743c4f5491dd6f88d10f0f6cef12463096"
    );
}

#[test]
fn changing_resolution_reuses_earlier_dac_slots_like_the_reference() {
    assert_eq!(
        audio_digest("dacslots"),
        "7d441f1b4bdb9857b92fb732c451d5417bf36001b46e6ebe5ea6213fab51640b"
    );
}

#[test]
fn square_wave_matches_the_reference() {
    assert_eq!(
        audio_digest("square"),
        "31b114d2d0f7fa5f4207b88a8d33134b25aa4faa68171835a4040c67e987ec67"
    );
}

#[test]
fn timer_clocked_pcm_matches_the_reference() {
    assert_eq!(
        audio_digest("direct"),
        "6d195d88bb1f0445dcd00526aa915cc659471008fe9a9e83819f21ca3c474f28"
    );
    let rom = build_probe("direct");
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    host.run_frames(1).unwrap();
    let actual: Vec<_> = host
        .audio
        .samples()
        .iter()
        .take(16)
        .map(|s| (s.left, s.right))
        .collect();
    assert_eq!(
        actual,
        [
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (8, 2),
            (-14, -4),
            (44, 2),
            (-26, 7),
            (113, -8),
            (55, 26),
            (896, 146),
            (5033, 1190),
            (5006, 448),
            (793, -4803),
            (-599, -4244)
        ]
    );
}

#[test]
fn opposing_directions_take_effect_on_the_first_live_option_update() {
    use native_retroflux_gba::gba::video::color565;
    use retroflux_sdk::Button;
    let rom = build_probe("keypad");
    let key = "mgba_allow_opposing_directions";
    let mut host =
        TestHost::<Core>::load(Load::content(Content::Bytes(&rom)).options(&[(key, "no")]))
            .unwrap();
    for (choice, expected) in [(None, 0x30e), (Some("no"), 0x3fe), (Some("yes"), 0x30e)] {
        if let Some(value) = choice {
            host.session_mut().set_option(key, value).unwrap();
        }
        for _ in 0..2 {
            let keys = [
                Button::Left,
                Button::Right,
                Button::Up,
                Button::Down,
                Button::A,
            ];
            host.input
                .push(keys.map(|button| ((0, button.control()), 1)).into());
        }
        host.run_frames(2).unwrap();
        assert_eq!(
            host.video.last_frame().unwrap().data[..2],
            color565(expected).to_le_bytes()
        );
    }
}

#[test]
fn skipped_frames_hold_the_picture_but_not_audio_or_emulation() {
    let rom = build_probe("colors");
    let mut host = TestHost::<Core>::load(
        Load::content(Content::Bytes(&rom)).options(&[("mgba_frameskip", "2")]),
    )
    .unwrap();
    host.run_frames(1).unwrap();
    let first = host.video.last_frame().unwrap().data.to_vec();
    host.run_frames(2).unwrap();
    assert_eq!(host.video.last_frame().unwrap().data, first);
    assert_eq!(host.audio.samples().len(), 80 + 2 * 545);
    host.run_frames(1).unwrap();
    assert_ne!(host.video.last_frame().unwrap().data, first);
    host.reset().unwrap();
    host.run_frames(3).unwrap();
    assert_eq!(host.video.last_frame().unwrap().data, first);
}

#[test]
fn low_pass_truncates_the_selected_weight_and_keeps_independent_stereo_history() {
    let rom = build_probe("direct");
    let content = Content::Bytes(&rom);
    let mut dry = TestHost::<Core>::load(content).unwrap();
    dry.run_frames(3).unwrap();
    for (percent, keep) in [("5", 3276_i64), ("60", 39321), ("95", 62259)] {
        let options = [
            ("mgba_audio_low_pass_filter", "enabled"),
            ("mgba_audio_low_pass_range", percent),
        ];
        let mut wet = TestHost::<Core>::load(Load::content(content).options(&options)).unwrap();
        wet.run_frames(3).unwrap();
        assert_eq!(dry.audio.samples().len(), wet.audio.samples().len());
        let mut history = [0_i64; 2];
        for (input, output) in dry.audio.samples().iter().zip(wet.audio.samples()) {
            for (last, sample) in history.iter_mut().zip([input.left, input.right]) {
                *last = (*last * keep + i64::from(sample) * (65536 - keep)).div_euclid(65536);
            }
            assert_eq!(history, [i64::from(output.left), i64::from(output.right)]);
        }
    }
}

#[test]
fn filtered_audio_and_skipped_video_resume_in_a_fresh_session() {
    let rom = build_probe("direct");
    let options = [
        ("mgba_audio_low_pass_filter", "enabled"),
        ("mgba_audio_low_pass_range", "50"),
        ("mgba_frameskip", "3"),
    ];
    let load = Load::content(Content::Bytes(&rom)).options(&options);
    let mut host = TestHost::<Core>::load(load).unwrap();
    host.run_frames(2).unwrap();
    let samples = host.audio.samples();
    assert_eq!((samples[5].left, samples[5].right), (4, 1));
    assert_eq!((samples[6].left, samples[6].right), (-5, -2));
    let start = samples.len();
    let checkpoint = host.capture_state().unwrap();
    let mut other = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    let before = other.capture_state().unwrap();
    assert!(other.restore_state(&checkpoint).is_err());
    assert_eq!(other.capture_state().unwrap(), before);
    other.run_frames(1).unwrap();
    let mut restored = TestHost::<Core>::load(load).unwrap();
    restored.restore_state(&checkpoint).unwrap();
    for _ in 0..5 {
        host.run_frames(1).unwrap();
        restored.run_frames(1).unwrap();
        assert_eq!(
            host.capture_state().unwrap(),
            restored.capture_state().unwrap()
        );
        assert_eq!(&host.audio.samples()[start..], restored.audio.samples());
    }
}

#[test]
fn probes_present_the_reference_frames() {
    for name in MATCHING {
        let rom = build_probe(name);
        let recorded = expected(name);
        let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).expect("load probe");
        for (step, digest, samples) in &recorded {
            let before = host.audio.samples().len();
            host.run_frames(1).expect("run one step");
            assert_eq!(
                host.audio.samples().len() - before,
                *samples,
                "{name}: audio count at step {step}"
            );
            let frame = host.video.last_frame().expect("presented frame");
            let actual: String = Sha256::digest(frame.data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(
                &actual, digest,
                "{name}: frame {step} differs from the reference"
            );
            assert_eq!((frame.width, frame.height), (240, 160), "{name}: geometry");
        }
        assert_eq!(
            host.video.presentations(),
            recorded.len(),
            "{name}: presentations"
        );
    }
}
