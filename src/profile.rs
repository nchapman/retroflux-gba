//! Opt-in native work counters. Observations are scoped to one thread and
//! never enter machine state.

use crate::arm::{a32, t16};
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
    ArmConditionFailed => "cpu.arm.condition_failed",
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

#[derive(Default)]
struct Counts {
    basic: [u64; NAMES.len()],
    arm: [u64; a32::FAMILIES.len()],
    issue: [u64; t16::ISSUE.len()],
    thumb: [u64; t16::FAMILIES.len()],
}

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
        *active = Some(Counts::default());
    });
    let _reset = Reset;
    let result = run();
    let counts = ACTIVE.take().expect("frame profile capture active");
    let series = NAMES
        .iter()
        .copied()
        .zip(counts.basic)
        .chain(a32::FAMILIES.into_iter().zip(counts.arm))
        .chain(t16::ISSUE.into_iter().zip(counts.issue))
        .chain(t16::FAMILIES.into_iter().zip(counts.thumb));
    (result, series)
}

fn record(update: impl FnOnce(&mut Counts)) {
    ACTIVE.with_borrow_mut(|active| {
        if let Some(counts) = active {
            update(counts);
        }
    });
}

pub(crate) fn add(counter: Counter, amount: u64) {
    record(|counts| counts.basic[counter as usize] += amount);
}

pub(crate) fn arm_family(index: usize) {
    record(|counts| counts.arm[index] += 1);
}

pub(crate) fn thumb_issue(index: usize) {
    record(|counts| counts.issue[index] += 1);
}

pub(crate) fn thumb_family(index: usize) {
    record(|counts| counts.thumb[index] += 1);
}

pub(crate) fn arm_iwram() {
    record(|counts| {
        counts.basic[Counter::ArmDispatch as usize] += 1;
        counts.basic[Counter::ArmIwram as usize] += 1;
    });
}

pub(crate) fn dma(path: Counter, elements: u64, bytes: u64) {
    record(|counts| {
        counts.basic[path as usize] += elements;
        counts.basic[Counter::DmaBytes as usize] += bytes;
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
        assert_eq!(
            empty.filter(|&(_, n)| n == 0).count(),
            NAMES.len() + a32::FAMILIES.len() + t16::ISSUE.len() + t16::FAMILIES.len()
        );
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
    fn decoder_distributions_separate_predicates_and_early_branches() {
        let mut gba = Gba::new(vec![]);
        let (_, counts) = capture(|| {
            // One ALU op, one failed NE predicate, then an early Thumb
            // conditional and a sequential instruction.
            gba.cpu.cpsr |= arm::FLAG_Z;
            for op in [0xe3a0_0001, 0x13a0_0002] {
                gba.cpu.prefetch[0] = op;
                arm::step(&mut gba.cpu, &mut gba.sys);
            }
            gba.cpu.set_execution_mode(true);
            for op in [0xd100, 0x2003] {
                gba.cpu.prefetch[0] = op;
                arm::step(&mut gba.cpu, &mut gba.sys);
            }
        });
        let counts: BTreeMap<_, _> = counts.collect();
        assert_eq!(counts["cpu.arm.dispatch"], 2);
        assert_eq!(counts["cpu.arm.condition_failed"], 1);
        assert_eq!(counts["dist.cpu.arm.family.Data"], 1);
        assert_eq!(counts["cpu.thumb.dispatch"], 2);
        assert_eq!(counts["dist.cpu.thumb.issue.Conditional"], 1);
        assert_eq!(counts["dist.cpu.thumb.issue._"], 1);
        assert_eq!(counts["dist.cpu.thumb.family.Immediate"], 1);
        assert_eq!(counts["dist.cpu.thumb.family.AlreadyIssued"], 0);
        assert_eq!(
            counts
                .iter()
                .filter(|(k, _)| k.starts_with("dist.cpu."))
                .map(|(_, n)| n)
                .sum::<u64>(),
            4
        );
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
