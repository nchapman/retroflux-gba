//! Native frame timings (normal build) or work counters (profile build).
//! Use the mise task to join these passes into a Lab capture.

use native_retroflux_gba::Core;
use retroflux_core::{Host, Session};
use retroflux_recording::Frame;
use retroflux_sdk::{Content, CoreError, NativeSession, Step};
use retroflux_test_host::{
    AudioCount, LatestAv, VideoCount, bench,
    workload::{self, Limits},
};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::ops::Range;

const LIMITS: Limits = Limits {
    max_json: 256 * 1024,
    max_file: 64 * 1024 * 1024,
    max_content: 64 * 1024 * 1024,
    max_frames: 500_000,
};
const MAX_SAFE: u64 = (1 << 53) - 1;

fn interval(first: usize, count: Option<usize>, total: usize) -> Result<Range<usize>, CoreError> {
    let start = first.checked_sub(1).ok_or("first frame must be positive")?;
    let end = count.map_or(Some(total), |n| start.checked_add(n));
    match end {
        Some(end) if start < end && end <= total => Ok(start..end),
        _ => Err("profile window outside recording".into()),
    }
}

fn observe(
    content: Content<'_>,
    script: &[Frame],
    window: Range<usize>,
) -> Result<Value, CoreError> {
    let mut session = NativeSession::<Core>::load(content)?;
    let mut video = VideoCount::default();
    let mut audio = AudioCount::default();
    let mut av = LatestAv::default();
    #[cfg(not(feature = "profile"))]
    let mut times = Vec::with_capacity(window.len());
    #[cfg(feature = "profile")]
    let mut series = std::collections::BTreeMap::new();
    for (index, mut input) in script[..window.end].iter().copied().enumerate() {
        let mut host = std::hint::black_box(Host {
            input: &mut input,
            video: &mut video,
            audio: &mut audio,
            av: &mut av,
        });
        let mut step = || -> Result<(), CoreError> {
            if session.step(&mut host)? != Step::Continue {
                return Err("unexpected core shutdown during profiling".into());
            }
            Ok(())
        };
        if index < window.start {
            step()?;
            continue;
        }
        #[cfg(not(feature = "profile"))]
        {
            let start = std::time::Instant::now();
            step()?;
            let ns = start.elapsed().as_nanos().max(1);
            if ns > MAX_SAFE.into() {
                return Err("step time exceeds Lab safe integer range".into());
            }
            times.push(ns as u64);
        }
        #[cfg(feature = "profile")]
        {
            let (result, counts) = native_retroflux_gba::profile::capture(step);
            result?;
            for (name, count) in counts {
                if count > MAX_SAFE {
                    return Err("counter exceeds Lab safe integer range".into());
                }
                series.entry(name).or_insert_with(Vec::new).push(count);
            }
        }
    }
    #[cfg(not(feature = "profile"))]
    let row = json!({"ns": times});
    #[cfg(feature = "profile")]
    let row = json!({"counters": series});
    Ok(row)
}

fn run(
    first: usize,
    count: Option<usize>,
    input: impl Read,
    mut out: impl Write,
) -> Result<(), CoreError> {
    let routes = workload::read(input, env!("CARGO_PKG_NAME"), LIMITS)?;
    if routes.len() > 256 || routes.iter().any(|row| row.mode != "gba") {
        return Err("expected at most 256 GBA workload routes".into());
    }
    for row in &routes {
        interval(first, count, row.frames as usize)?;
    }
    for row in routes {
        let (rom, script) = row.load(|path| retroflux_libretro::read_zip_member(path, &[]))?;
        let content = Content::Bytes(&rom);
        let name = format!("{}/{}", row.suite, row.id);
        let window = interval(first, count, script.len())?;
        let mut pass = observe(content, &script, window)?;
        // Verify the entire recording independently, even for a short observed window.
        pass["digest"] = bench::replay_digest::<Core>(&name, content, &script)?.into();
        pass["name"] = name.into();
        pass["first"] = first.into();
        pass["content_id"] = row.content_id.into();
        pass["recording_checksum"] = row.recording_checksum.into();
        writeln!(out, "{pass}")?;
    }
    Ok(())
}

fn main() -> Result<(), CoreError> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (first, count) = match args.as_slice() {
        [first] => (first.parse()?, None),
        [first, count] => (first.parse()?, Some(count.parse()?)),
        _ => return Err("usage: profile FIRST [FRAMES] < workload.json".into()),
    };
    run(first, count, io::stdin().lock(), io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_one_based_windows() {
        assert_eq!(interval(2, Some(2), 4).unwrap(), 1..3);
        assert_eq!(interval(2, None, 4).unwrap(), 1..4);
        for (first, count) in [
            (0, None),
            (5, None),
            (2, Some(0)),
            (2, Some(4)),
            (2, Some(usize::MAX)),
        ] {
            assert!(interval(first, count, 4).is_err());
        }
    }

    fn probe() -> Vec<u8> {
        // Jump past the cartridge header, then BX into a Thumb loop.
        let mut rom = vec![0; 0xc0];
        rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
        rom.extend(
            [0xe28f_0001u32, 0xe12f_ff10, 0xe7fe_e7fe]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        rom
    }

    #[test]
    fn window_uses_power_on_preroll_without_reporting_it() {
        let rom = probe();
        let content = Content::Bytes(&rom);
        let script = [Frame::default(); 3];
        let window = observe(content, &script, 1..3).unwrap();
        #[cfg(not(feature = "profile"))]
        {
            let times = window["ns"].as_array().unwrap();
            assert_eq!(times.len(), 2);
            assert!(times.iter().all(|v| v.as_u64().unwrap() > 0));
        }
        #[cfg(feature = "profile")]
        {
            let full = observe(content, &script, 0..3).unwrap();
            let counters = window["counters"].as_object().unwrap();
            for (name, values) in counters {
                assert_eq!(
                    values.as_array().unwrap(),
                    &full["counters"][name].as_array().unwrap()[1..]
                );
            }
            assert!(full["counters"]["cpu.arm.dispatch"][0].as_u64().unwrap() > 0);
            assert_eq!(counters["cpu.arm.dispatch"], json!([0, 0]));
            for name in [
                "dist.cpu.arm.alu.Add",
                "dist.cpu.arm.operand.literal",
                "dist.cpu.arm.flags.keep",
            ] {
                // The ARM ADD runs only during preroll. An unmeasured
                // distribution must not look like a measured zero.
                #[cfg(feature = "profile-arm")]
                {
                    assert!(full["counters"][name][0].as_u64().unwrap() > 0);
                    assert_eq!(counters[name], json!([0, 0]));
                }
                #[cfg(not(feature = "profile-arm"))]
                assert!(!counters.contains_key(name));
            }
            assert!(counters["cpu.thumb.dispatch"][0].as_u64().unwrap() > 0);
            assert_eq!(
                counters["dist.cpu.thumb.family.Branch"],
                counters["cpu.thumb.dispatch"]
            );
            assert_eq!(
                counters["dist.cpu.thumb.issue._"],
                counters["cpu.thumb.dispatch"]
            );
            assert_eq!(counters["dist.cpu.arm.family.Branch"], json!([0, 0]));
            assert!(counters["apu.dac_slots"][0].as_u64().unwrap() > 0);
            assert!(counters["apu.filter_commits"][0].as_u64().unwrap() > 0);
            assert_eq!(counters["dist.dma.element.scalar"], json!([0, 0]));
        }
    }

    #[cfg(feature = "profile")]
    #[test]
    fn active_counters_leave_the_sdk_transcript_unchanged() {
        let rom = probe();
        let replay = || {
            bench::replay_digest::<Core>("probe", Content::Bytes(&rom), &[Frame::default(); 2])
                .unwrap()
        };
        let inactive = replay();
        let (active, mut counters) = native_retroflux_gba::profile::capture(replay);
        assert_eq!(active, inactive);
        assert!(counters.any(|(name, n)| name == "cpu.thumb.dispatch" && n > 0));
    }
}
