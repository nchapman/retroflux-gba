//! Cycle scheduler with absolute deadlines.
//!
//! Every device request is an [`Event`] with a deadline in CPU cycles since
//! power-on. The CPU runs until the earliest deadline, overshooting by at most
//! one instruction; the overshoot is reported as lateness so devices can keep
//! their schedules absolute. Events due at the same time fire by priority.

use std::cmp::Ordering;

/// Device requests. The discriminant order is not the firing order; same-time
/// events fire by the per-event priority below (lower first).
/// Device requests. The discriminant order is not the firing order; events
/// due at the same time fire by the per-event priority (lower first).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    /// Deliver a pending interrupt to the CPU.
    Irq,
    /// Display pipeline: HBlank or HDraw start.
    Video,
    /// PSG length and envelope sequencer tick.
    Sequencer,
    /// Audio sampling tick.
    Audio,
    /// Timer 0 overflow.
    Timer0,
    /// Timer 1 overflow.
    Timer1,
    /// Timer 2 overflow.
    Timer2,
    /// Timer 3 overflow.
    Timer3,
    /// Direct memory access transfer step.
    Dma,
}

const EVENT_COUNT: usize = 9;

impl Event {
    const ALL: [Event; EVENT_COUNT] = [
        Event::Irq,
        Event::Video,
        Event::Audio,
        Event::Timer0,
        Event::Timer1,
        Event::Timer2,
        Event::Timer3,
        Event::Dma,
        Event::Sequencer,
    ];

    fn index(self) -> usize {
        match self {
            Event::Irq => 0,
            Event::Video => 1,
            Event::Audio => 2,
            Event::Timer0 => 3,
            Event::Timer1 => 4,
            Event::Timer2 => 5,
            Event::Timer3 => 6,
            Event::Dma => 7,
            Event::Sequencer => 8,
        }
    }

    /// Lower values fire first when deadlines coincide.
    fn priority(self) -> u8 {
        match self {
            Event::Irq => 0,
            Event::Video => 8,
            Event::Sequencer => 0x10,
            Event::Audio => 0x18,
            Event::Timer0 => 0x20,
            Event::Timer1 => 0x21,
            Event::Timer2 => 0x22,
            Event::Timer3 => 0x23,
            Event::Dma => 0x40,
        }
    }
}

/// Absolute-time event queue over a fixed set of events.
#[derive(Debug)]
pub struct Timeline {
    now: i64,
    deadlines: [Option<i64>; EVENT_COUNT],
}

impl Timeline {
    /// An empty timeline at time zero.
    pub fn new() -> Self {
        Self {
            now: 0,
            deadlines: [None; EVENT_COUNT],
        }
    }

    /// Current time: the start of the CPU's in-flight instruction span.
    pub fn now(&self) -> i64 {
        self.now
    }

    /// Schedule `event` to fire `when` cycles after `now + elapsed`, where
    /// `elapsed` is the CPU's cycle count since `now`. A non-positive `when`
    /// fires the event on the next [`Self::pop_due`].
    pub fn schedule(&mut self, event: Event, when: i64, elapsed: i64) {
        self.deadlines[event.index()] = Some(self.now + elapsed + when);
    }

    /// Cancel `event`'s pending deadline, if any.
    pub fn deschedule(&mut self, event: Event) {
        self.deadlines[event.index()] = None;
    }

    /// True when `event` has a pending deadline.
    pub fn is_scheduled(&self, event: Event) -> bool {
        self.deadlines[event.index()].is_some()
    }

    /// Cycles until `event` fires, relative to `now + elapsed`.
    pub fn until(&self, event: Event, elapsed: i64) -> Option<i64> {
        self.deadlines[event.index()].map(|deadline| deadline - self.now - elapsed)
    }

    /// Earliest deadline relative to `now + elapsed`, or `None` if nothing is scheduled.
    pub fn next(&self, elapsed: i64) -> Option<i64> {
        self.deadlines
            .iter()
            .flatten()
            .map(|deadline| deadline - self.now - elapsed)
            .min()
    }

    /// Move time forward by `cycles`.
    pub fn advance(&mut self, cycles: i64) {
        self.now += cycles;
    }

    /// Pop the highest-priority event whose deadline has passed, with its lateness.
    pub fn pop_due(&mut self) -> Option<(Event, i64)> {
        let mut best: Option<(Event, i64)> = None;
        for event in Event::ALL {
            let Some(deadline) = self.deadlines[event.index()] else {
                continue;
            };
            if deadline > self.now {
                continue;
            }
            let candidate = (event, self.now - deadline);
            if best.is_none_or(|current| Self::fires_before(candidate, current)) {
                best = Some(candidate);
            }
        }
        if let Some((event, _)) = best {
            self.deadlines[event.index()] = None;
        }
        best
    }

    fn fires_before(a: (Event, i64), b: (Event, i64)) -> bool {
        let (ea, la) = a;
        let (eb, lb) = b;
        // pop_due may run after other pops in the same instant, so compare on
        // deadline first (earlier overdue deadline is more overdue), then priority.
        let da = -la;
        let db = -lb;
        match da.cmp(&db) {
            Ordering::Less => true,
            Ordering::Greater => false,
            Ordering::Equal => ea.priority() < eb.priority(),
        }
    }
}

impl Default for Timeline {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_are_absolute_across_late_service() {
        let mut timeline = Timeline::new();
        timeline.schedule(Event::Video, 117, 0);
        timeline.advance(120);
        let (event, late) = timeline.pop_due().unwrap();
        assert_eq!((event, late), (Event::Video, 3));
        // Rescheduling with the lateness subtracted keeps the period absolute.
        timeline.schedule(Event::Video, 224 - late, 0);
        assert_eq!(timeline.until(Event::Video, 0), Some(221));
        assert_eq!(timeline.next(0), Some(221));
    }

    #[test]
    fn coincident_events_fire_by_priority() {
        let mut timeline = Timeline::new();
        timeline.schedule(Event::Dma, 10, 0);
        timeline.schedule(Event::Timer0, 10, 0);
        timeline.schedule(Event::Video, 10, 0);
        timeline.schedule(Event::Irq, 10, 0);
        timeline.advance(10);
        let fired: Vec<Event> = std::iter::from_fn(|| timeline.pop_due())
            .map(|(e, _)| e)
            .collect();
        assert_eq!(fired, [Event::Irq, Event::Video, Event::Timer0, Event::Dma]);
        assert_eq!(timeline.next(0), None);
    }

    #[test]
    fn scheduling_considers_elapsed_cycles() {
        let mut timeline = Timeline::new();
        timeline.schedule(Event::Irq, 6, 5);
        assert_eq!(timeline.until(Event::Irq, 5), Some(6));
        assert_eq!(timeline.until(Event::Irq, 8), Some(3));
        timeline.advance(11);
        assert_eq!(timeline.pop_due(), Some((Event::Irq, 0)));
    }

    #[test]
    fn a_past_deadline_fires_immediately() {
        let mut timeline = Timeline::new();
        timeline.advance(100);
        timeline.schedule(Event::Video, -3, 0);
        assert_eq!(timeline.pop_due(), Some((Event::Video, 3)));
        timeline.schedule(Event::Audio, 4, 0);
        timeline.deschedule(Event::Audio);
        assert!(!timeline.is_scheduled(Event::Audio));
    }
}
