//! The timer of the SA-1. It counts like the picture, or in a straight line.

use crate::state::{Field, State};

/// Clocks in a line, and lines, of a timer that does not follow the picture.
const STRAIGHT: (u64, u64) = (0x800, 0x200);
/// No match is coming.
const NEVER: u64 = u64::MAX;

/// Registers `$2210`, and `$2212` to `$2215`.
#[derive(Clone, Copy)]
pub struct Settings {
    pub control: u8,
    pub dot: u16,
    pub line: u16,
}

pub struct Timer {
    lines: u64,
    /// When it was 0. That can be before power on, and then this wraps.
    start: u64,
    /// When it matches next.
    next: u64,
}

impl Timer {
    pub const fn new(is_pal: bool) -> Self {
        Self {
            lines: if is_pal { 312 } else { 262 },
            start: 0,
            next: NEVER,
        }
    }

    pub const fn next(&self) -> u64 {
        self.next
    }

    /// Clocks in a line, and lines.
    const fn size(&self, control: u8) -> (u64, u64) {
        if control & 0x80 == 0 {
            (1364, self.lines)
        } else {
            STRAIGHT
        }
    }

    /// The clock in the line, and the line.
    pub const fn position(&self, now: u64, control: u8) -> (u64, u64) {
        let (clocks, lines) = self.size(control);
        let time = now.wrapping_sub(self.start);
        (time % clocks, time / clocks % lines)
    }

    /// The dot and the line.
    pub fn latch(&self, now: u64, control: u8) -> [u16; 2] {
        let (clock, line) = self.position(now, control);
        [clock / 4, line].map(|value| u16::try_from(value).unwrap_or_default())
    }

    pub fn restart(&mut self, now: u64, settings: Settings) {
        self.start = now;
        self.plan(now, settings);
    }

    /// Goes on from the same position with other settings.
    pub fn change(&mut self, now: u64, before: Settings, after: Settings) {
        let (clock, line) = self.position(now, before.control);
        let (clocks, _) = self.size(after.control);
        self.start = now.wrapping_sub(line * clocks + clock);
        self.plan(now, after);
    }

    /// Finds the next match after `now`.
    fn plan(&mut self, now: u64, settings: Settings) {
        let (clocks, lines) = self.size(settings.control);
        let (dot, line) = (4 * u64::from(settings.dot), u64::from(settings.line));
        let (target, period) = match settings.control & 3 {
            0 => (NEVER, clocks),
            1 => (dot, clocks),
            2 => (line * clocks, clocks * lines),
            _ if dot >= clocks => (NEVER, clocks),
            _ => (line * clocks + dot, clocks * lines),
        };
        self.next = if target < period {
            let position = now.wrapping_sub(self.start) % period;
            let wait = (target + period - position) % period;
            now + if wait == 0 { period } else { wait }
        } else {
            NEVER
        };
    }

    /// Whether it matched until now. Asking resets it.
    pub fn has_matched(&mut self, now: u64, settings: Settings) -> bool {
        let matched = now >= self.next;
        if matched {
            self.plan(now, settings);
        }
        matched
    }
}

impl Field for Timer {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.start, &mut self.next]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn settings(control: u8, dot: u16, line: u16) -> Settings {
        Settings { control, dot, line }
    }

    #[test]
    fn it_matches_once_a_line_or_once_a_frame() {
        let mut timer = Timer::new(false);
        let lines = settings(1, 100, 0);
        timer.restart(1000, lines);
        assert!(!timer.has_matched(1399, lines));
        assert!(timer.has_matched(1400, lines));
        assert_eq!(timer.next(), 1400 + 1364);
        let frames = settings(3, 100, 2);
        timer.change(1400, lines, frames);
        assert_eq!(timer.next(), 1400 + 2 * 1364);
        assert!(timer.has_matched(timer.next(), frames));
        assert_eq!(timer.next(), 1400 + (262 + 2) * 1364);
    }

    #[test]
    fn a_match_that_does_not_exist_never_comes() {
        let mut timer = Timer::new(false);
        timer.restart(0, settings(1, 400, 0));
        assert_eq!(timer.next(), NEVER);
        timer.restart(0, settings(2, 0, 300));
        assert_eq!(timer.next(), NEVER);
    }

    #[test]
    fn another_mode_goes_on_from_the_same_position() {
        let mut timer = Timer::new(false);
        let before = settings(0, 0, 0);
        timer.change(3 * 1364 + 20, before, settings(0x80, 0, 0));
        assert_eq!(timer.position(3 * 1364 + 20, 0x80), (20, 3));
    }
}
