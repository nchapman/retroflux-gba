use native_retroflux_gba::Core;
use retroflux_sdk::{AvInfo, Content, Emulator, Geometry, Load, PixelFormat, Step};
use retroflux_test_host::TestHost;

/// Forced blank and never-drawn rows are white in RGB565.
const WHITE: u16 = 0xFFDF;

fn words(frame: &[u8]) -> Vec<u16> {
    frame
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_ne_bytes(*pair))
        .collect()
}

#[test]
fn no_content_presents_white_frames_at_sixty_hertz() {
    let mut host = TestHost::<Core>::load(Content::None).unwrap();
    host.run_frames(1).unwrap();
    let frame = host.video.last_frame().unwrap();
    assert_eq!((frame.width, frame.height), (240, 160));
    assert_eq!(frame.format, PixelFormat::Rgb565);
    assert_eq!(frame.pitch, 240 * 2);
    assert_eq!(frame.data.len(), 160 * frame.pitch);
    assert!(words(frame.data).iter().all(|&w| w == WHITE));
    host.run_frames(59).unwrap();
    assert_eq!(host.video.presentations(), 60);
    assert!(host.audio.samples().len() >= 60, "audio flows every step");
}

#[test]
fn reset_restores_the_first_frame() {
    let mut host = TestHost::<Core>::load(Content::None).unwrap();
    host.run_frames(3).unwrap();
    host.reset().unwrap();
    host.run_frames(1).unwrap();
    let frame = host.video.last_frame().unwrap();
    assert!(words(frame.data).iter().all(|&w| w == WHITE));
    let step = host.run_frames(10).unwrap();
    assert_eq!(step, Step::Continue);
    assert_eq!(host.video.presentations(), 3 + 1 + 10);
}

/// The AV info the reference core declares, which the lab compares exactly.
#[test]
fn declared_av_info_matches_the_reference() {
    let core = Load::content(Content::None).build::<Core>().unwrap();
    assert_eq!(
        core.av_info(),
        AvInfo {
            geometry: Geometry {
                width: 240,
                height: 160,
                aspect_ratio: Some(1.5),
            },
            frames_per_second: 59.727_500_915_527_344,
            sample_rate_hz: 32_768.0,
        }
    );
}

#[test]
fn unsupported_options_are_rejected_without_changing_the_session() {
    let mut host = TestHost::<Core>::load(Content::None).unwrap();
    let before = host.capture_state().unwrap();
    for (key, value) in [
        ("mgba_idle_optimization", "Detect and Remove"),
        ("mgba_audio_low_pass_range", "61"),
        ("mgba_frameskip", "11"),
        ("mgba_use_bios", "ON"),
    ] {
        assert!(
            TestHost::<Core>::load(Load::content(Content::None).options(&[(key, value)])).is_err()
        );
        assert!(host.session_mut().set_option(key, value).is_err());
    }
    assert_eq!(host.capture_state().unwrap(), before);
}

#[test]
fn idle_policy_can_only_change_on_reload() {
    const IDLE: &str = "mgba_idle_optimization";
    let load = Load::content(Content::None).options(&[(IDLE, "Don't Remove")]);
    let mut host = TestHost::<Core>::load(load).unwrap();
    let before = host.capture_state().unwrap();
    assert!(host.session_mut().set_option(IDLE, "Remove Known").is_err());
    assert_eq!(host.capture_state().unwrap(), before);
    assert_eq!(host.run_frames(1).unwrap(), Step::Continue);
}

#[test]
fn short_content_is_rejected() {
    assert!(TestHost::<Core>::load(Content::Bytes(&[0])).is_err());
}

/// Per-step stereo sample counts the reference core delivered for its first
/// sixty steps (measured with `tools/capture.py` on a silent probe).
const REFERENCE_SAMPLE_COUNTS: [u64; 60] = [
    80, 545, 545, 545, 545, 545, 545, 545, 546, 546, 546, 546, 546, 547, 547, 547, 547, 548, 548,
    548, 548, 549, 549, 549, 549, 550, 550, 550, 550, 551, 551, 551, 551, 551, 551, 551, 552, 552,
    552, 552, 552, 552, 552, 550, 548, 548, 548, 548, 552, 548, 548, 548, 548, 548, 548, 552, 548,
    548, 548, 548,
];

#[test]
fn audio_counts_follow_the_reference_drain() {
    let mut host = TestHost::<Core>::load(Content::None).unwrap();
    let mut delivered = 0;
    let mut counts = Vec::new();
    for _ in 0..REFERENCE_SAMPLE_COUNTS.len() {
        host.run_frames(1).unwrap();
        let total = host.audio.samples().len() as u64;
        counts.push(total - delivered);
        delivered = total;
    }
    assert_eq!(counts, REFERENCE_SAMPLE_COUNTS);
}

#[test]
fn content_must_fit_the_game_pak_window() {
    let rom = vec![0; 32 * 1024 * 1024 + 1];
    assert!(Load::content(Content::Bytes(&rom)).build::<Core>().is_err());
    assert!(
        Load::content(Content::Bytes(&rom[..rom.len() - 1]))
            .build::<Core>()
            .is_ok()
    );
}

#[test]
fn release_metadata_matches_no_content_capability() {
    let expected = format!("supports_no_game = {}", Core::INFO.supports_no_content);
    assert!(
        include_str!("../libretro/core-info.toml")
            .lines()
            .any(|line| line == expected)
    );
}
