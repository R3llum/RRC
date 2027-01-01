//! The date and the time of day, for the clocks in two cartridges.

use crate::state::{Field, State};

const DAY: u64 = 24 * 60 * 60;
/// From 1970 to 2000, in seconds.
const YEAR_2000: u64 = 10_957 * DAY;
/// Bytes that a battery would keep.
pub const SAVED: usize = 11;
/// Clocks of the console in a second.
const SECOND: u64 = 21_477_272;
/// In the last of the options: the clock is stopped.
pub const PAUSED: u8 = 1;
pub const STOPPED: u8 = 2;
/// In the first: the digits stay as they are.
const HELD: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calendar {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    pub day: u8,
    pub month: u8,
    pub year: u16,
    /// Days since Sunday. A game can set it to anything.
    pub weekday: u8,
    /// Registers 13 to 15 of the RTC-4513. The other clock does not use them.
    pub options: [u8; 3],
    /// When the last second began, in clocks since power on.
    since: u64,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            second: 0,
            minute: 0,
            hour: 0,
            day: 1,
            month: 1,
            year: 2000,
            weekday: 6,
            options: [0; 3],
            since: 0,
        }
    }
}

const fn is_leap(year: u16) -> bool {
    year.is_multiple_of(4) && !year.is_multiple_of(100) || year.is_multiple_of(400)
}

const fn days_in(month: u8, year: u16) -> u8 {
    match month {
        2 => 28 + is_leap(year) as u8,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Counts a value up, and says whether it began again.
const fn count(value: &mut u8, first: u8, last: u8) -> bool {
    if *value < last {
        *value += 1;
        return false;
    }
    *value = first;
    true
}

/// The day of the week of a date, by the rule of Zeller.
pub fn weekday(day: u8, month: u8, year: u16) -> u8 {
    let (day, month, year) = (u32::from(day), u32::from(month), u32::from(year));
    // January and February count as the end of the year before.
    let (month, year) = if month < 3 {
        (month + 12, year - 1)
    } else {
        (month, year)
    };
    let sum = day + 13 * (month + 1) / 5 + year + year / 4 - year / 100 + year / 400;
    u8::try_from((sum + 6) % 7).unwrap_or_default()
}

impl Calendar {
    /// Sets the date and time, in seconds since 1970 where the player is.
    pub fn set(&mut self, seconds: u64) {
        let (since, options) = (self.since, self.options);
        *self = Self {
            options,
            since,
            ..Self::default()
        };
        self.go_on(seconds.saturating_sub(YEAR_2000));
    }

    #[must_use]
    pub fn save(&self) -> [u8; SAVED] {
        let [low, high] = self.year.to_le_bytes();
        let [a, b, c] = self.options;
        let (day, month, weekday) = (self.day, self.month, self.weekday);
        [
            self.second,
            self.minute,
            self.hour,
            day,
            month,
            low,
            high,
            weekday,
            a,
            b,
            c,
        ]
    }

    /// Goes on from what was saved, `passed` seconds later.
    pub fn restore(&mut self, saved: [u8; SAVED], passed: u64) {
        let [
            second,
            minute,
            hour,
            day,
            month,
            low,
            high,
            weekday,
            a,
            b,
            c,
        ] = saved;
        *self = Self {
            second,
            minute,
            hour,
            day,
            month,
            year: u16::from_le_bytes([low, high]),
            weekday,
            options: [a, b, c],
            since: self.since,
        };
        if !self.is_stopped() {
            self.go_on(passed);
        }
    }

    const fn is_stopped(&self) -> bool {
        self.options[2] & (PAUSED | STOPPED) != 0 || self.options[0] & HELD != 0
    }

    /// Goes on by days first, as a cartridge may have been in a drawer for years.
    fn go_on(&mut self, seconds: u64) {
        for _ in 0..seconds / DAY {
            self.next_day();
        }
        for _ in 0..seconds % DAY {
            self.next_second();
        }
    }

    fn next_second(&mut self) {
        if count(&mut self.second, 0, 59)
            && count(&mut self.minute, 0, 59)
            && count(&mut self.hour, 0, 23)
        {
            self.next_day();
        }
    }

    const fn next_day(&mut self) {
        count(&mut self.weekday, 0, 6);
        if count(&mut self.day, 1, days_in(self.month, self.year)) && count(&mut self.month, 1, 12)
        {
            self.year = self.year.wrapping_add(1);
        }
    }

    /// Runs until `now`, in clocks of the console, unless it is stopped.
    pub fn catch_up(&mut self, now: u64) {
        let seconds = now.saturating_sub(self.since) / SECOND;
        self.since += seconds * SECOND;
        if !self.is_stopped() {
            self.go_on(seconds);
        }
    }
}

impl Field for Calendar {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.second,
            &mut self.minute,
            &mut self.hour,
            &mut self.day,
            &mut self.month,
            &mut self.year,
            &mut self.weekday,
            &mut self.options,
            &mut self.since,
        ]);
    }
}

/// Replaces one of the two digits of a number.
pub const fn set_digit(value: &mut u8, tens: bool, digit: u8) {
    *value = if tens {
        *value % 10 + digit % 10 * 10
    } else {
        *value / 10 * 10 + digit
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn years_pass_as_they_should() {
        let mut time = Calendar::default();
        assert_eq!(time.weekday, weekday(1, 1, 2000));
        // From the start of 2000 to 29 December 2026, 12:34:56, a Tuesday.
        time.go_on(9_859 * DAY + 45_296);
        let expected = Calendar {
            second: 56,
            minute: 34,
            hour: 12,
            day: 29,
            month: 12,
            year: 2026,
            weekday: 2,
            options: [0; 3],
            since: 0,
        };
        assert_eq!(time, expected);
        time.set(1_798_547_696);
        assert_eq!(time, expected, "the same in seconds since 1970");
        let mut later = Calendar::default();
        later.restore(time.save(), 11 * 60 * 60 + 25 * 60 + 5);
        assert_eq!((later.day, later.hour, later.second), (30, 0, 1));
        time.options[2] = PAUSED;
        later.restore(time.save(), DAY);
        assert_eq!(later, time, "a stopped clock");
        assert_eq!(weekday(29, 12, 2026), 2);
        assert_eq!(weekday(1, 1, 1000), 3);
        assert_eq!(weekday(29, 2, 2400), 2);
    }
}
