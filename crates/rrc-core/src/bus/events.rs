//! Exact events: vertical blank with its NMI, the H/V timer with its IRQ, and the end of a frame.
//!
//! Follows ares, `ares/sfc/cpu/irq.cpp`, `timing.cpp` and `io.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::clock::Clock;
use crate::state::{Field, State};

/// No such event is coming.
pub const NEVER: u64 = u64::MAX;
/// Clocks from an event until the CPU can take its interrupt: the signal needs 4, and the CPU
/// looks before the last cycle of an instruction, which takes about 8.
const LAG: u64 = 12;
/// How long an event holds its flag: reading it in this time does not clear it.
const HOLD: u64 = 4;
/// The position in a line where vertical blank is seen.
const VBLANK_CLOCK: u64 = 2;
/// The last position that the horizontal timer can match.
const LAST_DOT: u16 = 339;
/// Bits of `$4200`.
pub const AUTO_JOYPAD: u8 = 0x01;
const H_TIMER: u8 = 0x10;
const V_TIMER: u8 = 0x20;
const NMI: u8 = 0x80;

/// What just happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    VBlank,
    Timer,
    FrameEnd,
}

pub struct Events {
    /// `$4200`
    pub control: u8,
    pub h_time: u16,
    pub v_time: u16,
    /// The line where vertical blank begins.
    pub last_line: u16,
    vblank_at: u64,
    timer_at: u64,
    frame_end: u64,
    /// The first of the three above.
    next: u64,
    /// What `$4210` and `$4211` show.
    nmi_flag: bool,
    irq_flag: bool,
    /// Reading a flag clears it from this time on.
    nmi_held_until: u64,
    irq_held_until: u64,
    /// When the CPU can take the interrupt.
    nmi_ready: u64,
    irq_ready: u64,
    /// The same for the IRQ of a chip, which has no flag here.
    chip_irq_ready: u64,
}

impl Events {
    pub fn new(clock: &Clock) -> Self {
        let mut events = Self {
            control: 0,
            h_time: 0x1ff,
            v_time: 0x1ff,
            last_line: 225,
            vblank_at: NEVER,
            timer_at: NEVER,
            frame_end: NEVER,
            next: NEVER,
            nmi_flag: false,
            irq_flag: false,
            nmi_held_until: 0,
            irq_held_until: 0,
            nmi_ready: NEVER,
            irq_ready: NEVER,
            chip_irq_ready: NEVER,
        };
        events.start_frame(clock);
        events
    }

    /// Plans the events of a frame that just began.
    pub fn start_frame(&mut self, clock: &Clock) {
        self.nmi_flag = false;
        self.vblank_at = clock.time_of(self.last_line, VBLANK_CLOCK);
        self.frame_end = clock.frame_end();
        self.timer_at = self.next_match(clock, clock.time_of(0, 0));
        self.find_next();
    }

    fn find_next(&mut self) {
        self.next = self.vblank_at.min(self.timer_at).min(self.frame_end);
    }

    /// Takes the next event that is due at `now`.
    #[inline]
    pub fn take_due(&mut self, clock: &Clock) -> Option<Event> {
        if clock.now < self.next {
            return None;
        }
        let event = if self.next == self.vblank_at {
            self.nmi_flag = true;
            self.nmi_held_until = self.vblank_at + HOLD;
            if self.control & NMI != 0 {
                self.nmi_ready = self.vblank_at + LAG;
            }
            self.vblank_at = NEVER;
            Event::VBlank
        } else if self.next == self.timer_at {
            self.irq_flag = true;
            self.irq_held_until = self.timer_at + HOLD;
            // An interrupt that nobody took yet keeps the signal on.
            self.irq_ready = self.irq_ready.min(self.timer_at + LAG);
            self.timer_at = self.next_match(clock, self.timer_at + 1);
            Event::Timer
        } else {
            Event::FrameEnd
        };
        self.find_next();
        Some(event)
    }

    /// Moves all that is to come, for a hold.
    pub fn move_all(&mut self, to: impl Fn(u64) -> u64) {
        for time in [
            &mut self.vblank_at,
            &mut self.timer_at,
            &mut self.frame_end,
            &mut self.next,
            &mut self.nmi_held_until,
            &mut self.irq_held_until,
            &mut self.nmi_ready,
            &mut self.irq_ready,
            &mut self.chip_irq_ready,
        ] {
            *time = to(*time);
        }
    }

    /// When the CPU must stop running freely. `masked` is its I flag.
    pub fn stop(&self, masked: bool) -> u64 {
        let irq = if masked {
            NEVER
        } else {
            self.irq_ready.min(self.chip_irq_ready)
        };
        (self.next.saturating_add(LAG)).min(self.nmi_ready).min(irq)
    }

    /// When the next event is due.
    pub const fn next_event(&self) -> u64 {
        self.next
    }

    /// `$4210` may have shown something else at `start` or later.
    pub const fn nmi_flag_moved_since(&self, start: u64) -> bool {
        self.nmi_flag || start <= self.nmi_held_until
    }

    pub const fn nmi_is_ready(&self, now: u64) -> bool {
        now >= self.nmi_ready
    }

    pub const fn irq_is_ready(&self, now: u64) -> bool {
        now >= self.irq_ready || now >= self.chip_irq_ready
    }

    /// The line of a chip that interrupts the CPU as long as it is on.
    pub const fn set_chip_irq(&mut self, now: u64, is_on: bool) {
        if !is_on {
            self.chip_irq_ready = NEVER;
        } else if self.chip_irq_ready == NEVER {
            self.chip_irq_ready = now;
        }
    }

    pub fn accept_nmi(&mut self) {
        self.nmi_ready = NEVER;
    }

    /// `$4210`: vertical blank began, and nobody has read this yet.
    pub fn read_nmi_flag(&mut self, now: u64) -> bool {
        let flag = self.nmi_flag;
        self.nmi_flag &= now < self.nmi_held_until;
        flag
    }

    /// `$4211`: the timer matched. Reading it ends the interrupt.
    pub fn read_irq_flag(&mut self, now: u64) -> bool {
        let flag = self.irq_flag;
        if now >= self.irq_held_until {
            self.irq_flag = false;
            self.irq_ready = NEVER;
        }
        flag
    }

    /// `$4200`
    pub fn set_control(&mut self, clock: &Clock, value: u8) {
        let before = self.control;
        if value & !before & NMI != 0 && self.nmi_flag {
            self.nmi_ready = clock.now + LAG;
        }
        if value & (H_TIMER | V_TIMER) == 0 {
            self.irq_flag = false;
            self.irq_ready = NEVER;
        }
        self.change_timer(clock, |events| events.control = value);
    }

    /// Changes a setting of the timer and plans its next match.
    pub fn change_timer(&mut self, clock: &Clock, change: impl FnOnce(&mut Self)) {
        let matched = self.matches_line(clock);
        change(self);
        self.timer_at = if self.matches_line(clock) && !matched {
            clock.now
        } else {
            self.next_match(clock, clock.now)
        };
        self.find_next();
    }

    /// The vertical timer alone matches for a whole line, so it can begin to match in the middle.
    fn matches_line(&self, clock: &Clock) -> bool {
        self.control & (H_TIMER | V_TIMER) == V_TIMER && clock.position().line == self.v_time
    }

    /// Moves the start of vertical blank, unless it has begun.
    pub fn set_last_line(&mut self, clock: &Clock, line: u16) {
        self.last_line = line;
        if self.vblank_at != NEVER {
            self.vblank_at = clock.time_of(line, VBLANK_CLOCK).max(clock.now);
            self.find_next();
        }
    }

    /// The first match of the timer in this frame, at `from` or later.
    fn next_match(&self, clock: &Clock, from: u64) -> u64 {
        let from = clock.not_yet(from);
        let horizontal = self.control & H_TIMER != 0;
        let clock_in_line = match self.h_time {
            _ if !horizontal => 10,
            0 => 10,
            LAST_DOT.. if self.h_time > LAST_DOT => return NEVER,
            dot => 4 * u64::from(dot) + 14,
        };
        let found = if self.control & V_TIMER != 0 {
            clock.time_of(self.v_time, clock_in_line)
        } else if horizontal {
            let first = clock.time_of(0, clock_in_line);
            let lines = from.saturating_sub(first).div_ceil(super::clock::LINE);
            clock.later(first + lines * super::clock::LINE)
        } else {
            return NEVER;
        };
        if found >= from && found < self.frame_end {
            found
        } else {
            NEVER
        }
    }
}

impl Field for Events {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.control,
            &mut self.h_time,
            &mut self.v_time,
            &mut self.last_line,
            &mut self.vblank_at,
            &mut self.timer_at,
            &mut self.frame_end,
            &mut self.next,
            &mut self.nmi_flag,
            &mut self.irq_flag,
            &mut self.nmi_held_until,
            &mut self.irq_held_until,
            &mut self.nmi_ready,
            &mut self.irq_ready,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_to(events: &mut Events, clock: &mut Clock, line: u16, dot: u64) -> Vec<Event> {
        clock.now = clock.time_of(line, dot);
        std::iter::from_fn(|| events.take_due(clock)).collect()
    }

    #[test]
    fn vertical_blank_raises_an_nmi_only_when_it_is_enabled() {
        let mut clock = Clock::new(false);
        let mut events = Events::new(&clock);
        assert_eq!(run_to(&mut events, &mut clock, 224, 1300), []);
        assert_eq!(run_to(&mut events, &mut clock, 225, 2), [Event::VBlank]);
        assert!(!events.nmi_is_ready(clock.now + 100));
        events.set_control(&clock, NMI);
        assert!(
            events.nmi_is_ready(clock.now + LAG),
            "enabling it late still raises it"
        );
        assert!(events.read_nmi_flag(clock.now));
        assert!(
            events.read_nmi_flag(clock.now + HOLD),
            "at first, reading the flag does not clear it"
        );
        assert!(!events.read_nmi_flag(clock.now + HOLD), "now it is clear");
    }

    #[test]
    fn the_horizontal_timer_matches_in_every_line() {
        let mut clock = Clock::new(false);
        let mut events = Events::new(&clock);
        events.h_time = 100;
        events.set_control(&clock, H_TIMER);
        assert_eq!(run_to(&mut events, &mut clock, 0, 413), []);
        assert_eq!(run_to(&mut events, &mut clock, 9, 413), [Event::Timer; 9]);
        assert_eq!(run_to(&mut events, &mut clock, 9, 414), [Event::Timer]);
    }

    #[test]
    fn a_vertical_match_that_begins_in_the_middle_of_its_line_counts() {
        let mut clock = Clock::new(false);
        let mut events = Events::new(&clock);
        events.set_control(&clock, V_TIMER);
        clock.now = clock.time_of(50, 700);
        events.change_timer(&clock, |events| events.v_time = 50);
        assert_eq!(events.take_due(&clock), Some(Event::Timer));
        assert_eq!(events.take_due(&clock), None);
    }
}
