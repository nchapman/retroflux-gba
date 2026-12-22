//! ROM-free probe for the cost of retaining pending impulses after a drain.
use super::{Filter, MAX_READY, SLOTS, TAIL};
use std::{hint::black_box, time::Instant};

#[test]
fn drain_shifts_pending_impulses_and_clears_only_vacated_slots() {
    let original: Vec<_> = (1..=SLOTS as i32).collect();
    for (ready, count) in [
        (82, 80),
        (548, 548),
        (580, 545),
        (MAX_READY as usize, 1),
        (548, 0),
    ] {
        let mut filter = Filter {
            ready,
            impulses: original.clone(),
            ..Filter::default()
        };
        filter.drain(&mut vec![[0; 2]; count], 0);
        let kept = ready - count + TAIL;
        let end = ready + TAIL;
        assert_eq!(filter.ready, ready - count);
        assert_eq!(filter.impulses[..kept], original[count..end]);
        assert!(filter.impulses[kept..end].iter().all(|&x| x == 0));
        assert_eq!(filter.impulses[end..], original[end..]);
    }
}

fn releases() -> Vec<(usize, usize)> {
    let mut gba = crate::gba::Gba::new(Vec::new());
    let mut drain = crate::Drain::new();
    let mut trace = Vec::new();
    for _ in 0..600 {
        gba.run_frame();
        let audio = &mut gba.sys.audio;
        let count = drain.release(audio.available());
        let ready = audio.channels[0].ready;
        audio.take(count).unwrap();
        assert_eq!(audio.channels[0].ready, ready - count);
        trace.push((ready, count));
    }
    trace
}

fn ns_per_step(trace: &[(usize, usize)], mut work: impl FnMut(&mut Filter, usize, usize)) -> f64 {
    let mut stereo = [Filter::default(), Filter::default()];
    let start = Instant::now();
    for _ in 0..100 {
        for &(ready, count) in trace {
            for (channel, filter) in stereo.iter_mut().enumerate() {
                filter.ready = ready;
                work(black_box(filter), count, channel);
            }
        }
    }
    black_box(stereo);
    start.elapsed().as_nanos() as f64 / (100 * trace.len()) as f64
}

#[test]
#[ignore = "release-mode timing diagnostic; see docs/quality.md"]
fn measure_stereo_drain_work() {
    let trace = releases();
    for steps in [&trace[..60], &trace[60..]] {
        let copied: Vec<_> = steps.iter().map(|&(ready, n)| ready - n + TAIL).collect();
        let cleared: Vec<_> = steps.iter().map(|&(_, n)| n).collect();
        for (name, values) in [("copy", copied), ("zero", cleared)] {
            eprintln!(
                "{} steps: {name} per channel min={} max={} total={}",
                steps.len(),
                values.iter().min().unwrap(),
                values.iter().max().unwrap(),
                values.iter().sum::<usize>()
            );
        }
    }
    let mut samples = vec![[0; 2]; MAX_READY as usize];
    for _ in 0..9 {
        let copy = ns_per_step(&trace, |f, n, _| {
            f.impulses.copy_within(n..f.ready + TAIL, 0);
        });
        let both = ns_per_step(&trace, |f, n, _| {
            let end = f.ready + TAIL;
            f.impulses.copy_within(n..end, 0);
            f.impulses[end - n..end].fill(0);
        });
        let full = ns_per_step(&trace, |f, n, channel| {
            f.drain(black_box(&mut samples[..n]), channel);
        });
        eprintln!("stereo ns/step: copy={copy:.2} copy+zero={both:.2} drain={full:.2}");
    }
}
