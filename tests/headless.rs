use native_retroflux_gba::Core;
use retroflux_sdk::{AvInfo, Content, Emulator, Geometry, Step};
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
    let core = Core::load(Content::None).unwrap();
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
fn short_content_is_rejected() {
    assert!(TestHost::<Core>::load(Content::Bytes(&[0])).is_err());
}
