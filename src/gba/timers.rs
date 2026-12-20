//! Timer counters 0-3: prescaled increments, overflow interrupts, count-up
//! chaining and register reads that reflect the current time.

use super::{System, io};
use crate::timeline::{Event, Timeline};

/// Prescaler shift for each TMCNT_H prescale selection.
const PRESCALE_BITS: [u32; 4] = [0, 6, 8, 10];
const FLAG_COUNT_UP: u16 = 1 << 2;
const FLAG_IRQ: u16 = 1 << 6;
const FLAG_ENABLE: u16 = 1 << 7;
/// Cycles a TMCNT_L read costs beyond the instruction's own time.
const READ_LAG: i64 = 2;

/// One timer's reload, control flags and last synchronization time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timer {
    /// TMCNT_L value restored on overflow.
    pub reload: u16,
    /// TMCNT_H bits 0-2 and 6-7: prescale, count-up, IRQ, enable.
    pub flags: u16,
    /// Last time the counter was synchronized, masked by the prescale tick.
    pub last_event: i64,
}

/// The four timers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timers {
    /// Timers 0-3.
    pub timer: [Timer; 4],
}

fn event(timer: usize) -> Event {
    match timer {
        0 => Event::Timer0,
        1 => Event::Timer1,
        2 => Event::Timer2,
        _ => Event::Timer3,
    }
}

fn reg(timer: usize) -> u32 {
    io::TM0CNT_LO + timer as u32 * 4
}

impl Timers {
    /// Overflow of `timer`, fired `late` cycles after its scheduled time.
    pub(crate) fn tick(&mut self, timer: usize, sys: &mut System, late: i64, elapsed: i64) {
        #[cfg(feature = "profile")]
        crate::profile::add(crate::profile::Counter::TimerOverflows, 1);
        let flags = self.timer[timer].flags;
        if flags & FLAG_COUNT_UP != 0 {
            sys.set_reg(reg(timer), self.timer[timer].reload);
        } else {
            self.update_register(timer, sys, sys.timeline.now() - late);
        }
        if flags & FLAG_IRQ != 0 {
            sys.raise_irq(1 << 3 << timer, late);
        }
        super::fifo::overflow(sys, timer, late, elapsed);
        self.chain(timer, sys, late, elapsed);
    }

    /// Count-up timers advance when the previous timer overflows.
    fn chain(&mut self, timer: usize, sys: &mut System, late: i64, elapsed: i64) {
        if timer == 3 {
            return;
        }
        let next = timer + 1;
        if self.timer[next].flags & FLAG_COUNT_UP == 0 || self.timer[next].flags & FLAG_ENABLE == 0
        {
            return;
        }
        let value = sys.reg(reg(next)).wrapping_add(1);
        sys.set_reg(reg(next), value);
        if value == 0 && self.timer[next].flags & FLAG_ENABLE != 0 {
            self.tick(next, sys, late, elapsed);
        }
    }

    /// Fold the ticks elapsed up to `now` into the counter and schedule the
    /// next overflow.
    fn update_register(&mut self, timer: usize, sys: &mut System, now: i64) {
        let flags = self.timer[timer].flags;
        if flags & FLAG_ENABLE == 0 || flags & FLAG_COUNT_UP != 0 {
            return;
        }
        let prescale = PRESCALE_BITS[flags as usize & 3];
        let tick_mask = (1i64 << prescale) - 1;
        let now = now & !tick_mask;
        let mut ticks = (now - self.timer[timer].last_event) >> prescale;
        self.timer[timer].last_event = now;
        ticks += i64::from(sys.reg(reg(timer)));
        let period = 0x1_0000 - i64::from(self.timer[timer].reload);
        while ticks >= 0x1_0000 {
            ticks -= period;
        }
        sys.set_reg(reg(timer), ticks as u16);
        let next = (now + ((0x1_0000 - ticks) << prescale)) & !tick_mask;
        schedule_absolute(&mut sys.timeline, event(timer), next);
    }

    pub(crate) fn write_reload(&mut self, timer: usize, reload: u16) {
        self.timer[timer].reload = reload;
    }

    /// `now` is the time of the write: the current instruction's start.
    pub(crate) fn write_control(&mut self, timer: usize, control: u16, sys: &mut System, now: i64) {
        self.update_register(timer, sys, now);
        let old = self.timer[timer].flags;
        let prescale = control & 3;
        let mut flags = (old & !3) | prescale;
        set_flag(&mut flags, FLAG_COUNT_UP, timer > 0 && control & 0x4 != 0);
        set_flag(&mut flags, FLAG_IRQ, control & 0x40 != 0);
        set_flag(&mut flags, FLAG_ENABLE, control & 0x80 != 0);
        self.timer[timer].flags = flags;
        let reschedule =
            old & (FLAG_ENABLE | FLAG_COUNT_UP | 3) != flags & (FLAG_ENABLE | FLAG_COUNT_UP | 3);
        if !reschedule {
            return;
        }
        sys.timeline.deschedule(event(timer));
        if old & FLAG_ENABLE == 0 && flags & FLAG_ENABLE != 0 {
            sys.set_reg(reg(timer), self.timer[timer].reload);
        }
        if flags & FLAG_ENABLE != 0 && flags & FLAG_COUNT_UP == 0 {
            let tick_mask = (1i64 << PRESCALE_BITS[prescale as usize]) - 1;
            self.timer[timer].last_event = now & !tick_mask;
            self.update_register(timer, sys, now);
        }
    }

    /// TMCNT_L read: the counter as of two cycles before `now`, the reading
    /// instruction's start, since the read itself takes two cycles.
    pub(crate) fn read_counter(&mut self, timer: usize, sys: &mut System, now: i64) -> u16 {
        self.update_register(timer, sys, now - READ_LAG);
        sys.reg(reg(timer))
    }
}

fn set_flag(flags: &mut u16, flag: u16, set: bool) {
    if set {
        *flags |= flag;
    } else {
        *flags &= !flag;
    }
}

/// Schedule `event` for the absolute time `when`.
pub fn schedule_absolute(timeline: &mut Timeline, event: Event, when: i64) {
    timeline.schedule_at(event, when);
}
