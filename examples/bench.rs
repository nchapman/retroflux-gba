//! Native SDK throughput, not a hardware correctness test. See tools/bench_compare.py.
use native_retroflux_gba::Core;
use retroflux_sdk::{Content, CoreError};
use retroflux_test_host::{
    bench::{self, Inputs, Report},
    workload::{self, Limits, Route},
};
use std::io::{self, Read};

const LIMITS: Limits = Limits {
    max_json: 256 * 1024,
    max_file: 64 * 1024 * 1024,
    max_content: 64 * 1024 * 1024,
    max_frames: 500_000,
};

fn cartridge(code: &[u32]) -> Vec<u8> {
    let mut rom = vec![0; 0x100];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes()); // B $080000c0
    for (word, dest) in code.iter().zip(rom[0xc0..].as_chunks_mut::<4>().0) {
        dest.copy_from_slice(&word.to_le_bytes());
    }
    rom
}

fn probes() -> [(&'static str, Vec<u8>); 2] {
    // ARM mode 3: stream changing halfwords through the first row of VRAM.
    let pixels = cartridge(&[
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
    ]);
    // ARM to Thumb: sample KEYINPUT and store it in EWRAM.
    let keypad = cartridge(&[
        0xe3a0_0301, // MOV r0, #$04000000
        0xe280_0e13, // ADD r0, r0, #$130
        0xe3a0_1402, // MOV r1, #$02000000
        0xe28f_2001, // ADD r2, pc, #1
        0xe12f_ff12, // BX r2
        0x800a_8802, // LDRH r2, [r0]; STRH r2, [r1]
        0x0000_e7fc, // B back to LDRH
    ]);
    [("arm-mode3", pixels), ("thumb-keypad", keypad)]
}

fn selection(input: impl Read) -> Result<Vec<Route>, CoreError> {
    let routes = workload::read(input, env!("CARGO_PKG_NAME"), LIMITS)?;
    if routes.iter().any(|row| row.mode != "gba") {
        return Err("expected GBA workload mode".into());
    }
    Ok(routes)
}

fn replay(row: &Route) -> Result<Report, CoreError> {
    let (rom, frames) = row.load(|path| retroflux_libretro::read_zip_member(path, &[]))?;
    let name = format!("{}/{}", row.suite, row.id);
    bench::run::<Core>(&name, Content::Bytes(&rom), Inputs::Replay(&frames))
}

fn main() -> Result<(), CoreError> {
    let mut args = std::env::args_os().skip(1);
    match (args.next(), args.next()) {
        (None, None) => {
            let inputs = Inputs::Synthetic {
                warmup: 30,
                frames: 600,
            };
            for (name, rom) in probes() {
                bench::run::<Core>(name, Content::Bytes(&rom), inputs)?.print()?;
            }
        }
        (Some(flag), None) if flag == "--workload" => {
            for row in selection(io::stdin().lock())? {
                replay(&row)?.print()?;
            }
        }
        _ => return Err("usage: bench [--workload]".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use retroflux_recording::{Frame, Recording, Replay, content_id};
    use retroflux_test_host::TestHost;
    use serde_json::json;
    use std::fs;

    #[test]
    fn synthetic_probes_present_video_and_audio() {
        for (_, rom) in probes() {
            let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
            assert_eq!(host.run_frames(2).unwrap(), retroflux_sdk::Step::Continue);
            assert_eq!(host.video.presentations(), 2);
            assert!(!host.audio.samples().is_empty());
        }
    }

    #[test]
    fn filtered_replay_uses_verified_inputs_and_public_name() {
        let temp = tempfile::tempdir().unwrap();
        let content = temp.path().join("probe.gba");
        let recording = temp.path().join("probe.rfr");
        let rom = &probes()[1].1;
        fs::write(&content, rom).unwrap();
        let id = content_id(Some(rom.as_slice())).unwrap();
        let mut writer = Recording::create(&recording, id).unwrap();
        let mut pressed = Frame::default();
        pressed.0[1] = 1;
        writer.push(pressed).unwrap();
        writer.publish(1, |_| Ok(())).unwrap();
        let movie = Replay::open(&recording).unwrap();
        let data = json!({"project":env!("CARGO_PKG_NAME"), "schema":"retroflux.workload.v1", "cases":[{
            "group":"acceptance", "suite":"gba", "id":"first", "mode":"gba", "frames":1,
            "candidate_options":[], "reference_options":{}, "content":content, "zip_member":null,
            "content_id":blake3::Hash::from(id).to_string(), "recording":recording,
            "recording_checksum":blake3::Hash::from(movie.checksum).to_string(), "encoding":movie.encoding()
        }]});
        let routes = selection(data.to_string().as_bytes()).unwrap();
        let result = replay(&routes[0]).unwrap();
        assert_eq!(result.name, "gba/first");
        assert_eq!(result.frames, 1);
        let run = |frame| {
            bench::run::<Core>("direct", Content::Bytes(rom), Inputs::Replay(&[frame]))
                .unwrap()
                .digest
        };
        assert_eq!(result.digest, run(pressed));
        assert_ne!(result.digest, run(Frame::default()));
        for (key, value) in [
            ("mode", json!("other")),
            ("candidate_options", json!(["key=1"])),
        ] {
            let mut bad = data.clone();
            bad["cases"][0][key] = value;
            assert!(selection(bad.to_string().as_bytes()).is_err());
        }
    }
}
