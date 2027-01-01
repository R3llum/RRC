//! Time. Section 2.2 of DESIGN.md: `now` counts the clocks that the CPU can use.
//!
//! The lengths of lines and frames follow ares, `ares/sfc/ppu/counter` and `ares/sfc/cpu/timing.cpp`
//! at e4500a5. Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::calls::LONGEST_TIME;
use crate::state::{Field, State};

/// Clocks of a line that the CPU can use.
pub const LINE: u64 = 1324;
/// In every line the memory is refreshed at this position, for this many clocks.
const REFRESH_AT: u64 = 538;
const REFRESH: u64 = 40;
/// How long a hold is, section 2.4 of DESIGN.md: half a frame.
const HOLD: u64 = 131 * LINE;
/// What is due after the hold comes this much later, so that the CPU never has to stop for it before the hold ends.
const DELAY: u64 = HOLD + LONGEST_TIME as u64;
/// There is no hold, or nothing is due.
const NEVER: u64 = u64::MAX;

/// A place in the picture. `clock` includes the refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: u16,
    pub clock: u16,
}

#[derive(Clone, Debug)]
pub struct Clock {
    pub now: u64,
    /// When line 0 of this frame began.
    frame_start: u64,
    /// Lines before this frame, to know how often the memory was refreshed.
    lines_before: u64,
    lines: u16,
    pub field: bool,
    pub interlace: bool,
    pal: bool,
    /// When the hold began, or `NEVER`.
    held_at: u64,
    /// How long the refresh took until now, and when that changes.
    refreshed: u64,
    refreshed_until: u64,
}

impl Clock {
    #[must_use]
    pub fn new(pal: bool) -> Self {
        let mut clock = Self {
            now: 0,
            frame_start: 0,
            lines_before: 0,
            lines: 0,
            field: false,
            interlace: false,
            pal,
            held_at: NEVER,
            refreshed: 0,
            refreshed_until: 0,
        };
        clock.lines = clock.lines_in_frame();
        clock
    }

    #[must_use]
    pub const fn is_pal(&self) -> bool {
        self.pal
    }

    const fn lines_in_frame(&self) -> u16 {
        let lines = if self.pal { 312 } else { 262 };
        lines + (self.interlace && !self.field) as u16
    }

    /// Begins a hold, and gives the time when it is over.
    pub const fn hold(&mut self) -> u64 {
        self.held_at = self.now;
        self.refreshed_until = 0;
        self.now + HOLD
    }

    #[must_use]
    pub const fn is_held(&self) -> bool {
        self.held_at != NEVER
    }

    /// Ends the hold: what the CPU did in it has taken no time.
    pub const fn go_on(&mut self) {
        self.now = self.without_hold(self.now);
        self.held_at = NEVER;
    }

    /// What `time` is as long as there is a hold.
    #[inline]
    #[must_use]
    pub const fn later(&self, time: u64) -> u64 {
        if time > self.held_at {
            return Self::move_back(time);
        }
        time
    }

    #[cold]
    const fn move_back(time: u64) -> u64 {
        time.saturating_add(DELAY)
    }

    /// What `time` would be without the hold.
    #[inline]
    #[must_use]
    pub const fn without_hold(&self, time: u64) -> u64 {
        if time > self.held_at {
            return self.move_forward(time);
        }
        time
    }

    #[cold]
    const fn move_forward(&self, time: u64) -> u64 {
        if time == NEVER {
            NEVER
        } else if time - self.held_at <= DELAY {
            self.held_at
        } else {
            time - DELAY
        }
    }

    /// So long after now. What is due then does not come before the end of a hold.
    #[inline]
    #[must_use]
    pub const fn after(&self, time: u64) -> u64 {
        if self.is_held() {
            return self.later(self.held_at + time);
        }
        self.now + time
    }

    /// As `from`, or the first time after the hold began, to look for what is still to come.
    #[must_use]
    pub fn not_yet(&self, from: u64) -> u64 {
        from.min(self.held_at.saturating_add(1))
    }

    /// When line 0 of the next frame begins. One NTSC line of every other frame is 4 clocks short.
    #[must_use]
    pub fn frame_end(&self) -> u64 {
        let short = !self.pal && !self.interlace && self.field;
        let end = self.frame_start + u64::from(self.lines) * LINE - if short { 4 } else { 0 };
        self.later(end)
    }

    pub fn next_frame(&mut self, interlace: bool) {
        self.refreshed_until = 0;
        self.frame_start = self.frame_end();
        self.lines_before += u64::from(self.lines);
        self.interlace = interlace;
        self.field = !self.field;
        self.lines = self.lines_in_frame();
    }

    /// When the picture reaches `clock` in `line`.
    #[must_use]
    pub fn time_of(&self, line: u16, clock: u64) -> u64 {
        let usable = if clock < REFRESH_AT {
            clock
        } else {
            REFRESH_AT.max(clock - REFRESH)
        };
        self.later(self.frame_start + u64::from(line) * LINE + usable)
    }

    #[must_use]
    pub fn position(&self) -> Position {
        self.position_at(self.now)
    }

    /// The same for another time of this frame.
    #[must_use]
    pub fn position_at(&self, now: u64) -> Position {
        let time = self.without_hold(now) - self.frame_start;
        let (line, usable) = (time / LINE, time % LINE);
        let clock = if usable < REFRESH_AT {
            usable
        } else {
            usable + REFRESH
        };
        let narrow = |value: u64| u16::try_from(value).unwrap_or(u16::MAX);
        let line = narrow(line);
        let line = if line >= self.lines {
            line - self.lines
        } else {
            line
        };
        Position {
            line,
            clock: narrow(clock),
        }
    }

    /// Clocks since power on, with the refresh. The sound chip runs on this time.
    #[must_use]
    #[inline]
    pub fn real_time(&mut self) -> u64 {
        if self.now >= self.refreshed_until {
            return self.real_time_later();
        }
        self.now + self.refreshed
    }

    /// The same after the next refresh, or in a hold.
    #[inline(never)]
    fn real_time_later(&mut self) -> u64 {
        if self.is_held() {
            return self.real_time_at(self.now);
        }
        let refreshes = self.refreshes_before(self.now);
        self.refreshed = (self.lines_before + refreshes) * REFRESH;
        self.refreshed_until = self.frame_start + refreshes * LINE + REFRESH_AT;
        self.now + self.refreshed
    }

    /// The same for another time of this frame.
    #[must_use]
    pub const fn real_time_at(&self, now: u64) -> u64 {
        let now = self.without_hold(now);
        now + (self.lines_before + self.refreshes_before(now)) * REFRESH
    }

    /// How often the memory was refreshed in this frame.
    const fn refreshes_before(&self, now: u64) -> u64 {
        (now - self.frame_start + LINE - REFRESH_AT) / LINE
    }

    /// The last time of this frame whose `real_time_at` is not after `real`.
    #[must_use]
    pub fn last_before(&self, real: u64) -> u64 {
        const REAL_LINE: u64 = LINE + REFRESH;
        let time = real.saturating_sub(self.frame_start + self.lines_before * REFRESH);
        let clock = time % REAL_LINE;
        let usable = if clock < REFRESH_AT {
            clock
        } else {
            // In the refresh, that is right before it.
            clock.saturating_sub(REFRESH).max(REFRESH_AT - 1)
        };
        self.later(self.frame_start + time / REAL_LINE * LINE + usable)
    }
}

impl Field for Clock {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.now,
            &mut self.frame_start,
            &mut self.lines_before,
            &mut self.lines,
            &mut self.field,
            &mut self.interlace,
        ]);
        self.refreshed_until = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_and_time_of_agree_and_skip_the_refresh() {
        let mut clock = Clock::new(false);
        for (line, dot) in [(0, 0), (3, 537), (3, 578), (225, 1104), (261, 1363)] {
            clock.now = clock.time_of(line, u64::from(dot));
            assert_eq!(clock.position(), Position { line, clock: dot });
        }
        assert_eq!(
            clock.time_of(0, 550),
            clock.time_of(0, 578),
            "nothing runs in the refresh"
        );
    }

    #[test]
    fn the_last_time_before_a_real_one_is_the_last_one() {
        let mut clock = Clock::new(false);
        clock.next_frame(false);
        let start = clock.time_of(0, 0);
        for real in clock.real_time_at(start)..clock.real_time_at(start + 3 * LINE) {
            let last = clock.last_before(real);
            clock.now = last;
            assert_eq!(clock.real_time(), clock.real_time_at(last));
            assert!(clock.real_time_at(last) <= real);
            assert!(clock.real_time_at(last + 1) > real);
        }
    }

    #[test]
    fn a_hold_takes_no_time() {
        let mut clock = Clock::new(false);
        clock.next_frame(false);
        clock.now = clock.time_of(223, 7);
        let begin = clock.now;
        let (position, real, end) = (clock.position(), clock.real_time(), clock.frame_end());
        let timer = clock.time_of(224, 600);
        let over = clock.hold();
        for now in [begin, begin + 1, over, over + u64::from(LONGEST_TIME)] {
            clock.now = now;
            assert_eq!((clock.position(), clock.real_time()), (position, real));
            assert!(clock.frame_end() > now && clock.time_of(224, 600) > now);
        }
        for time in [begin - 1, begin, begin + 1, timer, end, NEVER] {
            assert_eq!(clock.without_hold(clock.later(time)), time);
        }
        assert_eq!(clock.later(timer), clock.time_of(224, 600));
        clock.go_on();
        assert!(!clock.is_held());
        assert_eq!((clock.now, clock.frame_end()), (begin, end));
        assert_eq!(clock.time_of(224, 600), timer);
    }

    #[test]
    fn two_ntsc_frames_take_as_long_as_on_the_console() {
        let mut clock = Clock::new(false);
        clock.next_frame(false);
        clock.next_frame(false);
        clock.now = clock.time_of(0, 0);
        assert_eq!(clock.real_time(), 2 * 262 * 1364 - 4);
    }

    #[test]
    fn an_interlaced_pair_of_fields_has_525_lines() {
        let mut clock = Clock::new(false);
        clock.next_frame(true);
        let first = clock.frame_end() - clock.time_of(0, 0);
        clock.next_frame(true);
        let second = clock.frame_end() - clock.time_of(0, 0);
        assert_eq!(first + second, 525 * LINE);
    }
}
