//! The original probe ROMs in `tests/probes`, assembled at test time, must
//! present exactly the frames the reference core presented when
//! `tools/record_probes.py` recorded `tests/probes/expected`.
//!
//! Sample counts per step are recorded alongside the hashes; they are
//! compared once audio presentation matches the reference's drain.

use std::{path::PathBuf, process::Command};

use native_retroflux_gba::Core;
use retroflux_sdk::Content;
use retroflux_test_host::TestHost;
use sha2::{Digest, Sha256};

/// Probes whose frames the machine reproduces. Add a probe here once it
/// matches; a probe listed but not matching fails the test.
const MATCHING: [&str; 5] = ["colors", "reset_regs", "spin", "intrwait", "irqonly"];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Assemble `tests/probes/NAME.s` into a cartridge image.
fn build_probe(name: &str) -> Vec<u8> {
    let out =
        std::env::temp_dir().join(format!("retroflux-gba-probe-{}-{name}", std::process::id()));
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
    std::fs::read(&rom).expect("read assembled probe")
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

#[test]
fn probes_present_the_reference_frames() {
    for name in MATCHING {
        let rom = build_probe(name);
        let recorded = expected(name);
        let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).expect("load probe");
        for (step, digest, _samples) in &recorded {
            host.run_frames(1).expect("run one step");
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
