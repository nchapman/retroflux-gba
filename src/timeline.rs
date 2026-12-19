//! Cycle scheduler with absolute deadlines.
//!
//! Every device request is an [`Event`] with a deadline in CPU cycles since
//! power-on. The CPU runs until the earliest deadline, overshooting by at most
//! one instruction; the overshoot is reported as lateness so devices can keep
//! their schedules absolute. Events due at the same time fire by priority.

/// Device requests, in firing priority order for coincident deadlines.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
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

const EVENT_COUNT: usize = Event::Dma as usize + 1;

/// Absolute-time event queue over a fixed set of events.
#[derive(Debug)]
pub struct Timeline {
    now: i64,
    // Pending events form a list ordered by (deadline, priority). The head
    // is both the next CPU bound and the only event pop_due needs to check.
    head: Option<Event>,
    following: [Option<Event>; EVENT_COUNT],
    deadlines: [i64; EVENT_COUNT],
    pending: [bool; EVENT_COUNT],
}

// Store deadlines, not the intrusive list. Reinsertions reconstruct tie
// order and cannot create links that cycle or refer to unknown devices.
impl crate::state::Field for Timeline {
    fn size(&self) -> usize {
        self.now.size() + self.deadlines.size() + self.pending.size()
    }

    fn put(&self, out: &mut retroflux_state::Writer<'_>) -> Result<(), retroflux_sdk::CoreError> {
        out.write(&self.now)?;
        out.write(&self.deadlines)?;
        Ok(out.write(&self.pending)?)
    }

    fn read_field(
        &mut self,
        input: &mut retroflux_state::Reader<'_>,
    ) -> Result<(), retroflux_sdk::CoreError> {
        use Event::*;
        const EVENTS: [Event; EVENT_COUNT] = [
            Irq, Video, Sequencer, Audio, Timer0, Timer1, Timer2, Timer3, Dma,
        ];
        *self = Self::new();
        self.now = input.read()?;
        self.deadlines = input.read()?;
        let pending = input.read::<[bool; EVENT_COUNT]>()?;
        if !(0..=i64::MAX / 2).contains(&self.now)
            || ![Video, Audio, Sequencer]
                .iter()
                .all(|e| pending[*e as usize])
        {
            return Err("invalid scheduler clock or missing periodic event".into());
        }
        for event in EVENTS {
            let index = event as usize;
            if pending[index] {
                let when = self.deadlines[index];
                // Snapshots are taken between event batches. The CPU may
                // owe cycles, but the timeline itself has drained past work.
                if when < self.now || when - self.now > 1 << 27 {
                    return Err("invalid device deadline".into());
                }
                self.schedule_at(event, when);
            }
        }
        Ok(())
    }
}

impl Timeline {
    /// An empty timeline at time zero.
    pub fn new() -> Self {
        Self {
            now: 0,
            head: None,
            following: [None; EVENT_COUNT],
            deadlines: [0; EVENT_COUNT],
            pending: [false; EVENT_COUNT],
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
        self.schedule_at(event, self.now + elapsed + when);
    }

    /// Insert or replace a device's absolute deadline.
    pub(crate) fn schedule_at(&mut self, event: Event, deadline: i64) {
        self.deschedule(event);
        let mut link = &mut self.head;
        while let Some(current) = *link {
            if (deadline, event) < (self.deadlines[current as usize], current) {
                break;
            }
            link = &mut self.following[current as usize];
        }
        let next = link.replace(event);
        self.following[event as usize] = next;
        self.deadlines[event as usize] = deadline;
        self.pending[event as usize] = true;
    }

    /// Cancel `event`'s pending deadline, if any.
    pub fn deschedule(&mut self, event: Event) {
        if !self.is_scheduled(event) {
            return;
        }
        let next = self.following[event as usize];
        let mut link = &mut self.head;
        while let Some(current) = *link {
            if current == event {
                *link = next;
                self.pending[event as usize] = false;
                return;
            }
            link = &mut self.following[current as usize];
        }
    }

    /// True when `event` has a pending deadline.
    pub fn is_scheduled(&self, event: Event) -> bool {
        self.pending[event as usize]
    }

    /// Cycles until `event` fires, relative to `now + elapsed`.
    pub fn until(&self, event: Event, elapsed: i64) -> Option<i64> {
        self.is_scheduled(event)
            .then(|| self.deadlines[event as usize] - self.now - elapsed)
    }

    /// Earliest deadline relative to `now + elapsed`, or `None` if nothing is scheduled.
    pub fn next(&self, elapsed: i64) -> Option<i64> {
        self.head
            .map(|event| self.deadlines[event as usize] - self.now - elapsed)
    }

    /// Move time forward by `cycles`.
    pub fn advance(&mut self, cycles: i64) {
        self.now += cycles;
    }

    /// Pop the highest-priority event whose deadline has passed, with its lateness.
    pub fn pop_due(&mut self) -> Option<(Event, i64)> {
        let event = self.head?;
        let deadline = self.deadlines[event as usize];
        if deadline > self.now {
            return None;
        }
        self.head = self.following[event as usize];
        self.pending[event as usize] = false;
        Some((event, self.now - deadline))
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
    fn priority_breaks_ties_only_after_earlier_deadlines() {
        use Event::*;
        let mut timeline = Timeline::new();
        let order = [
            Irq, Video, Sequencer, Audio, Timer0, Timer1, Timer2, Timer3, Dma,
        ];
        for event in order.into_iter().rev() {
            timeline.schedule(event, 8, 0);
        }
        timeline.advance(12);
        timeline.schedule(Dma, -5, 0);
        assert_eq!(timeline.pop_due(), Some((Dma, 5)));
        timeline.schedule(Dma, -4, 0);
        for event in order {
            assert_eq!(timeline.pop_due(), Some((event, 4)));
            assert_eq!(timeline.until(event, 0), None);
        }
        assert_eq!(timeline.next(0), None);
    }

    #[test]
    fn replacing_and_cancelling_deadlines_updates_the_next_bound() {
        let mut timeline = Timeline::new();
        timeline.schedule(Event::Irq, 1, 0);
        timeline.schedule(Event::Video, 2, 0);
        timeline.schedule(Event::Audio, 3, 0);
        timeline.schedule(Event::Irq, 5, 0);
        assert_eq!(timeline.next(1), Some(1));
        timeline.deschedule(Event::Audio);
        timeline.deschedule(Event::Audio);
        timeline.deschedule(Event::Video);
        assert_eq!(timeline.next(2), Some(3));
        timeline.advance(4);
        assert_eq!(timeline.pop_due(), None);
        timeline.schedule(Event::Irq, 0, 0);
        assert_eq!(timeline.pop_due(), Some((Event::Irq, 0)));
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
