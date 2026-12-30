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
use std::io::{self, BufRead, Read, Write};
use std::ops::Range;

const LIMITS: Limits = Limits {
    max_json: 512 * 1024,
    max_file: 64 * 1024 * 1024,
    max_content: 64 * 1024 * 1024,
    max_frames: 750_000,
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

struct Replay {
    session: NativeSession<Core>,
    video: VideoCount,
    audio: AudioCount,
    av: LatestAv,
}

impl Replay {
    fn load(content: Content<'_>) -> Result<Self, CoreError> {
        Ok(Self {
            session: NativeSession::<Core>::load(content)?,
            video: VideoCount::default(),
            audio: AudioCount::default(),
            av: LatestAv::default(),
        })
    }

    fn prepare<'a>(
        &'a mut self,
        input: &'a mut Frame,
    ) -> impl FnMut() -> Result<(), CoreError> + 'a {
        let mut host = std::hint::black_box(Host {
            input,
            video: &mut self.video,
            audio: &mut self.audio,
            av: &mut self.av,
        });
        let session = &mut self.session;
        move || {
            if session.step(&mut host)? != Step::Continue {
                return Err("unexpected core shutdown during profiling".into());
            }
            Ok(())
        }
    }
}

// Lab retains only stacks rooted at this symbol. Keep loading, pre-roll and
// digest verification out of it, even on repeated replays of a short window.
#[inline(never)]
fn profile_window(replay: &mut Replay, frames: &[Frame]) -> Result<(), CoreError> {
    for mut input in frames.iter().copied() {
        replay.prepare(&mut input)()?;
    }
    Ok(())
}

fn sample(
    first: usize,
    count: Option<usize>,
    repeat: usize,
    mut input: impl BufRead,
    mut out: impl Write,
) -> Result<(), CoreError> {
    if !(1..=1000).contains(&repeat) {
        return Err("expected 1–1000 sample repeats".into());
    }
    let mut line = Vec::new();
    input
        .by_ref()
        .take(LIMITS.max_json + 1)
        .read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err("expected a single workload line".into());
    }
    let routes = workload::read(&line[..], env!("CARGO_PKG_NAME"), LIMITS)?;
    let [row] = routes.as_slice() else {
        return Err("sampling requires one case".into());
    };
    if row.mode != "gba" {
        return Err("expected GBA workload".into());
    }
    let (rom, script) = row.load(|path| retroflux_libretro::read_archive_member(path, &[]))?;
    let window = interval(first, count, script.len())?;
    writeln!(out, "READY")?;
    out.flush()?;
    let mut signal = [0];
    input.read_exact(&mut signal)?;
    if signal[0] != b'\n' {
        return Err("expected sampler start signal".into());
    }
    for _ in 0..repeat {
        let mut replay = Replay::load(Content::Bytes(&rom))?;
        for mut frame in script[..window.start].iter().copied() {
            replay.prepare(&mut frame)()?;
        }
        profile_window(&mut replay, &script[window.clone()])?;
    }
    writeln!(out, "DONE")?;
    Ok(())
}

fn observe(
    content: Content<'_>,
    script: &[Frame],
    window: Range<usize>,
) -> Result<Value, CoreError> {
    let mut replay = Replay::load(content)?;
    #[cfg(not(feature = "profile"))]
    let mut times = Vec::with_capacity(window.len());
    #[cfg(feature = "profile")]
    let mut series = std::collections::BTreeMap::new();
    for (index, mut input) in script[..window.end].iter().copied().enumerate() {
        let mut step = replay.prepare(&mut input);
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
        let (rom, script) = row.load(|path| retroflux_libretro::read_archive_member(path, &[]))?;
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
        [mode, kind, start, first, times, repeat, rest @ ..]
            if mode == "--mode"
                && kind == "sample"
                && start == "--first"
                && times == "--repeat" =>
        {
            let count = match rest {
                [] => None,
                [flag, count] if flag == "--frames" => Some(count.parse()?),
                _ => return Err("expected optional --frames COUNT".into()),
            };
            return sample(
                first.parse()?,
                count,
                repeat.parse()?,
                io::stdin().lock(),
                io::stdout().lock(),
            );
        }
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

    fn workload_probe(dir: &std::path::Path) -> Value {
        use retroflux_recording::{Recording, Replay, content_id};
        let rom = probe();
        let content = dir.join("probe.gba");
        let recording = dir.join("probe.rfr");
        std::fs::write(&content, &rom).unwrap();
        let id = content_id(Some(rom.as_slice())).unwrap();
        let mut writer = Recording::create(&recording, id).unwrap();
        for _ in 0..3 {
            writer.push(Frame::default()).unwrap();
        }
        writer.publish(3, |_| Ok(())).unwrap();
        let movie = Replay::open(&recording).unwrap();
        json!({"project":env!("CARGO_PKG_NAME"), "schema":"retroflux.workload.v1", "cases":[{
            "group":"acceptance", "suite":"gba", "id":"probe", "mode":"gba", "frames":3,
            "candidate_options":[], "reference_options":{}, "content":content, "zip_member":null,
            "content_id":blake3::Hash::from(id).to_string(), "recording":recording,
            "recording_checksum":blake3::Hash::from(movie.checksum()).to_string(), "encoding":movie.encoding()
        }]})
    }

    #[test]
    fn sample_waits_for_attachment_and_validates_the_window_and_selection() {
        let dir = tempfile::tempdir().unwrap();
        let mut data = workload_probe(dir.path());
        let mut out = Vec::new();
        let line = format!("{data}\n");
        assert!(sample(2, Some(1), 2, line.as_bytes(), &mut out).is_err());
        assert_eq!(out, b"READY\n");
        out.clear();
        let ready = format!("{line}\n");
        assert!(sample(3, Some(2), 1, ready.as_bytes(), &mut out).is_err());
        assert!(sample(2, None, 0, ready.as_bytes(), &mut out).is_err());
        assert!(out.is_empty());
        sample(2, Some(1), 2, ready.as_bytes(), &mut out).unwrap();
        assert_eq!(out, b"READY\nDONE\n");
        out.clear();
        let mut extra = data["cases"][0].clone();
        extra["id"] = "second".into();
        data["cases"].as_array_mut().unwrap().push(extra);
        assert!(sample(1, None, 1, format!("{data}\n\n").as_bytes(), &mut out).is_err());
        data["cases"].as_array_mut().unwrap().truncate(1);
        data["cases"][0]["mode"] = "other".into();
        assert!(sample(1, None, 1, format!("{data}\n\n").as_bytes(), &mut out).is_err());
        assert!(out.is_empty());
    }

    #[cfg(feature = "profile")]
    #[test]
    fn sample_restarts_from_power_on_and_stops_at_the_window_end_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let input = format!("{}\n\n", workload_probe(dir.path()));
        let (result, counts) = native_retroflux_gba::profile::capture(|| {
            sample(2, Some(1), 2, input.as_bytes(), io::sink())
        });
        result.unwrap();
        // Count the entire sampler process here: each repeat must include the
        // ARM startup and first Thumb-only frame, but not the third frame.
        let expected = observe(Content::Bytes(&probe()), &[Frame::default(); 3], 0..2).unwrap();
        let counts: std::collections::BTreeMap<_, _> = counts.collect();
        for name in ["cpu.arm.dispatch", "cpu.thumb.dispatch"] {
            let values = &expected["counters"][name];
            let one = values[0].as_u64().unwrap() + values[1].as_u64().unwrap();
            assert_eq!(counts[name], 2 * one);
        }
    }

    #[test]
    fn paired_window_rows_bind_inputs_and_verify_the_entire_movie() {
        let dir = tempfile::tempdir().unwrap();
        let data = workload_probe(dir.path());
        let mut out = Vec::new();
        run(2, Some(1), data.to_string().as_bytes(), &mut out).unwrap();
        let row: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(row["first"], 2);
        assert_eq!(row["name"], "gba/probe");
        for key in ["content_id", "recording_checksum"] {
            assert_eq!(row[key], data["cases"][0][key]);
        }
        let expected = bench::replay_digest::<Core>(
            "gba/probe",
            Content::Bytes(&probe()),
            &[Frame::default(); 3],
        )
        .unwrap();
        assert_eq!(row["digest"], expected);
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
            #[cfg(feature = "profile-detail")]
            {
                let all = &full["counters"];
                assert_eq!(all["dist.cpu.arm.path.fallback"], all["cpu.arm.dispatch"]);
                assert_eq!(all["dist.cpu.arm.path.iwram"], json!([0, 0, 0]));
                assert_eq!(all["dist.cpu.refill.exchange"], json!([1, 0, 0]));
                assert_eq!(
                    counters["dist.cpu.refill.branch"],
                    counters["cpu.pipeline_refills"]
                );
            }
            #[cfg(not(feature = "profile-detail"))]
            assert!(!counters.contains_key("dist.cpu.refill.branch"));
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
