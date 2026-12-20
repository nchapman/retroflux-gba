//! Opt-in native work counters. Observations are scoped to one thread and
//! never enter machine state.

use std::cell::RefCell;

macro_rules! counters {
    ($($counter:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Counter { $($counter),+ }
        const NAMES: &[&str] = &[$($name),+];
    };
}

counters! {
    ArmDispatch => "cpu.arm.dispatch",
    ArmIwram => "cpu.arm.iwram_dispatch",
    ArmCountdown => "cpu.arm.folded_countdown_iterations",
    ThumbDispatch => "cpu.thumb.dispatch",
    ThumbWait => "cpu.thumb.folded_wait_iterations",
    PipelineRefills => "cpu.pipeline_refills",
    HaltRequests => "cpu.halt_requests",
    ResetRow => "dist.ppu.row.reset_reuse",
    CachedRow => "dist.ppu.row.cache_hit",
    BlankRow => "dist.ppu.row.forced_blank",
    ComposedRow => "dist.ppu.row.compose",
    DacSlots => "apu.dac_slots",
    FilterCommits => "apu.filter_commits",
    FifoDma => "apu.fifo_dma_requests",
    ScalarDma => "dist.dma.element.scalar",
    BurstDma => "dist.dma.element.video_burst",
    DmaBytes => "dma.bytes",
    TimerOverflows => "timer.overflows",
    Events => "scheduler.callbacks",
}

type Counts = [u64; NAMES.len()];

thread_local! {
    static ACTIVE: RefCell<Option<Counts>> = const { RefCell::new(None) };
}

/// Count synchronous work for one machine inside `run`, typically a single
/// native SDK step. Every counter is returned, including zeroes.
///
/// # Panics
/// Panics if captures are nested on the same thread.
pub fn capture<T>(run: impl FnOnce() -> T) -> (T, impl Iterator<Item = (&'static str, u64)>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.take();
        }
    }
    ACTIVE.with_borrow_mut(|active| {
        assert!(active.is_none(), "nested frame profile capture");
        *active = Some([0; NAMES.len()]);
    });
    let _reset = Reset;
    let result = run();
    let counts = ACTIVE.take().expect("frame profile capture active");
    (result, NAMES.iter().copied().zip(counts))
}

fn record(update: impl FnOnce(&mut Counts)) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(counts) = active {
            update(counts);
        }
    });
}

pub(crate) fn add(counter: Counter, amount: u64) {
    record(|counts| counts[counter as usize] += amount);
}

pub(crate) fn arm_iwram() {
    record(|counts| {
        counts[Counter::ArmDispatch as usize] += 1;
        counts[Counter::ArmIwram as usize] += 1;
    });
}

pub(crate) fn dma(path: Counter, elements: u64, bytes: u64) {
    record(|counts| {
        counts[path as usize] += elements;
        counts[Counter::DmaBytes as usize] += bytes;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        arm,
        gba::{Gba, io},
    };
    use std::collections::BTreeMap;

    #[test]
    fn captures_keep_zeroes_and_do_not_leak_across_steps_or_unwind() {
        let failed = std::panic::catch_unwind(|| {
            let _ = capture(|| {
                add(Counter::Events, 2);
                let _ = capture(|| ());
            });
        });
        assert!(failed.is_err());
        add(Counter::DacSlots, 3);
        let (value, counts) = capture(|| {
            add(Counter::ThumbDispatch, 7);
            42
        });
        assert_eq!(value, 42);
        assert_eq!(
            counts.filter(|&(_, n)| n != 0).collect::<Vec<_>>(),
            [("cpu.thumb.dispatch", 7)]
        );
        let (_, empty) = capture(|| ());
        assert_eq!(empty.filter(|&(_, n)| n == 0).count(), NAMES.len());
    }

    #[test]
    fn row_buckets_distinguish_startup_draws_reuse_and_cache_hits() {
        let mut gba = Gba::new(vec![]);
        let mut frame_rows = |display| {
            if let Some(dispcnt) = display {
                gba.sys
                    .write16(&mut gba.cpu, 0x0400_0000 + io::DISPCNT, dispcnt);
            }
            let (_, counts) = capture(|| gba.run_frame());
            let counts: BTreeMap<_, _> = counts.collect();
            [
                counts["dist.ppu.row.reset_reuse"],
                counts["dist.ppu.row.cache_hit"],
                counts["dist.ppu.row.forced_blank"],
                counts["dist.ppu.row.compose"],
            ]
        };
        // Startup only draws lines 126–159, marking them as reset-white.
        assert_eq!(frame_rows(None), [0, 0, 34, 0]);
        // Release forced blank: compose the untouched rows and reuse reset-white.
        assert_eq!(frame_rows(Some(0)), [34, 0, 0, 126]);
        assert_eq!(frame_rows(None), [34, 126, 0, 0]);
    }

    #[test]
    fn sequential_fetches_do_not_count_as_refills_or_halt_requests() {
        let mut gba = Gba::new(vec![]);
        let (_, counts) = capture(|| arm::step(&mut gba.cpu, &mut gba.sys));
        let counts: BTreeMap<_, _> = counts.collect();
        assert_eq!(counts["cpu.pipeline_refills"], 0);
        assert_eq!(counts["cpu.halt_requests"], 0);

        let (_, counts) = capture(|| gba.cpu.jump(&mut gba.sys, 0x0200_0000));
        let counts: BTreeMap<_, _> = counts.collect();
        assert_eq!(counts["cpu.pipeline_refills"], 1);
        assert_eq!(counts["cpu.halt_requests"], 0);
    }

    #[test]
    fn timer_cascade_counts_both_overflows_without_an_extra_callback() {
        let mut gba = Gba::new(vec![]);
        // Timer 1 is enabled in count-up mode and overflows on the next tick.
        gba.sys.write32(&mut gba.cpu, 0x0400_0104, 0x0084_ffff);
        let (_, counts) = capture(|| gba.sys.timer_tick(0, 0));
        let counts: BTreeMap<_, _> = counts.collect();
        assert_eq!(counts["timer.overflows"], 2);
        assert_eq!(counts["scheduler.callbacks"], 0);
    }
}
