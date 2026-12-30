//! Native SDK throughput, not a hardware correctness test. See `mise run bench:compare`.
use native_retroflux_gba::Core;
use retroflux_sdk::{Content, CoreError, Load};
use retroflux_test_host::{
    bench::{self, Inputs, Report},
    workload::{self, Limits, Route},
};
use std::io::{self, Read};

const LIMITS: Limits = Limits {
    max_json: 512 * 1024,
    max_file: 64 * 1024 * 1024,
    max_content: 64 * 1024 * 1024,
    max_frames: 750_000,
};

fn cartridge(code: &[u32]) -> Vec<u8> {
    let mut rom = vec![0; 0x100.max(0xc0 + size_of_val(code))];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes()); // B $080000c0
    for (word, dest) in code.iter().zip(rom[0xc0..].as_chunks_mut::<4>().0) {
        dest.copy_from_slice(&word.to_le_bytes());
    }
    rom
}

fn probes() -> [(&'static str, Vec<u8>); 3] {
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
    // Copy the ten-word ARM loop to IWRAM. Mix a counter into a word beyond
    // the code, taking complementary paths on the rotated add's carry.
    let iwram = cartridge(&[
        0xe3a0_0403, // MOV r0, #$03000000
        0xe28f_100c, // ADD r1, pc, #12 (loop)
        0xe891_0ffc, // LDMIA r1, {r2-r11}
        0xe880_0ffc, // STMIA r0, {r2-r11}
        0xe3a0_1000, // MOV r1, #0
        0xe12f_ff10, // BX r0
        0xe590_2040, // LDR r2, [r0, #64]
        0xe281_1001, // ADD r1, r1, #1
        0xe022_2281, // EOR r2, r2, r1, LSL #5
        0xe092_23e1, // ADDS r2, r2, r1, ROR #7
        0x2022_2001, // EORCS r2, r2, r1
        0x3282_2001, // ADDCC r2, r2, #1
        0xe201_301f, // AND r3, r1, #31
        0xe022_2311, // EOR r2, r2, r1, LSL r3
        0xe580_2040, // STR r2, [r0, #64]
        0xeaff_fff5, // B back to LDR
    ]);
    [
        ("arm-mode3", pixels),
        ("thumb-keypad", keypad),
        ("arm-iwram", iwram),
    ]
}

fn selection(input: impl Read) -> Result<Vec<Route>, CoreError> {
    let routes = workload::read(input, env!("CARGO_PKG_NAME"), LIMITS)?;
    if routes.iter().any(|row| row.mode != "gba") {
        return Err("expected GBA workload mode".into());
    }
    Ok(routes)
}

fn replay(row: &Route) -> Result<Report, CoreError> {
    let (rom, frames) = row.load_member(retroflux_libretro::read_archive_member_exact)?;
    let name = format!("{}/{}", row.suite, row.id);
    let load = Load::content(Content::Bytes(&rom));
    bench::run::<Core>(&name, load, Inputs::Replay(&frames))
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
    fn arm_iwram_loop_keeps_mixing_across_frames() {
        use native_retroflux_gba::{arm::PC, gba::Gba};

        let [_, _, (name, rom)] = probes();
        assert_eq!(name, "arm-iwram");
        let mut gba = Gba::new(rom);
        let mut count = 0;
        let mut word = [0; 4];
        for _ in 0..3 {
            gba.run_frame();
            assert!(!gba.cpu.thumb());
            assert!((0x0300_0000..0x0300_0040).contains(&gba.cpu.r[PC]));
            assert!(gba.cpu.r[1] > count);
            assert_ne!(gba.sys.mem.iwram[64..68], word);
            count = gba.cpu.r[1];
            word.copy_from_slice(&gba.sys.mem.iwram[64..68]);
        }
    }

    #[cfg(feature = "profile-detail")]
    #[test]
    fn iwram_probe_transitions_from_fallback_to_fast_dispatch() {
        use native_retroflux_gba::{gba::Gba, profile::capture};

        let [_, _, (_, rom)] = probes();
        let mut gba = Gba::new(rom);
        for startup in [true, false] {
            let (_, counts) = capture(|| gba.run_frame());
            let counts: std::collections::BTreeMap<_, _> = counts.collect();
            let fast = counts["dist.cpu.arm.path.iwram"];
            let fallback = counts["dist.cpu.arm.path.fallback"];
            assert!(fast > 0);
            assert_eq!(fallback > 0, startup);
            assert_eq!(fast + fallback, counts["cpu.arm.dispatch"]);
            assert_eq!(counts["dist.cpu.refill.exchange"], u64::from(startup));
            assert_eq!(
                counts["cpu.pipeline_refills"],
                counts["dist.cpu.refill.branch"] + u64::from(startup)
            );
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
            "recording_checksum":blake3::Hash::from(movie.checksum()).to_string(), "encoding":movie.encoding()
        }]});
        let routes = selection(data.to_string().as_bytes()).unwrap();
        let result = replay(&routes[0]).unwrap();
        assert_eq!(result.name, "gba/first");
        assert_eq!(result.frames, 1);
        let load = Load::content(Content::Bytes(rom));
        let run = |frame| {
            bench::run::<Core>("direct", load, Inputs::Replay(&[frame]))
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
