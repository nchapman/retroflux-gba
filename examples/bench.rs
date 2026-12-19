//! Native SDK throughput, not a hardware correctness test. See tools/bench_compare.py.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use native_retroflux_gba::Core;
use retroflux_sdk::{Content, Step, StereoSample};
use retroflux_test_host::TestHost;

const WARMUP: usize = 30;
const FRAMES: usize = 600;

/// ARM mode 3: stream changing halfwords through the first row of video RAM.
fn probe() -> Vec<u8> {
    let mut rom = vec![0; 0x100];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes()); // B $080000c0
    let code = [
        0xe3a0_0301u32, // MOV r0, #$04000000
        0xe3a0_1b01,    // MOV r1, #$400
        0xe281_1003,    // ADD r1, r1, #3
        0xe1c0_10b0,    // STRH r1, [r0] (BG2, mode 3)
        0xe3a0_0406,    // MOV r0, #$06000000
        0xe3a0_2000,    // MOV r2, #0
        0xe281_1001,    // ADD r1, r1, #1
        0xe180_10b2,    // STRH r1, [r0, r2]
        0xe282_2002,    // ADD r2, r2, #2
        0xe202_20ff,    // AND r2, r2, #255
        0xeaff_fffa,    // B back to ADD r1
    ];
    for (word, dest) in code.iter().zip(rom[0xc0..].as_chunks_mut::<4>().0) {
        dest.copy_from_slice(&word.to_le_bytes());
    }
    rom
}

fn main() {
    let rom = probe();
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    let mut elapsed = Duration::ZERO;
    let mut checksum = DefaultHasher::new();
    for step in 0..WARMUP + FRAMES {
        let start = host.audio.samples().len();
        let clock = Instant::now();
        let result = host.run_frames(1).unwrap();
        let duration = clock.elapsed();
        assert_eq!(result, Step::Continue);
        if step >= WARMUP {
            elapsed += duration;
        }
        // Include warmup output, but never time the checksum. These probes have
        // one presentation per step, so the recorder retains every image we need.
        assert_eq!(host.video.presentations(), step + 1);
        let frame = host.video.last_frame().unwrap();
        (frame.width, frame.height, frame.pitch).hash(&mut checksum);
        format!("{:?} {:?}", frame.format, host.av.changes().last()).hash(&mut checksum);
        frame.data.hash(&mut checksum);
        StereoSample::as_pairs(&host.audio.samples()[start..]).hash(&mut checksum);
    }
    assert!(!host.audio.samples().is_empty());
    println!("{FRAMES} {} {:016x}", elapsed.as_nanos(), checksum.finish());
}
