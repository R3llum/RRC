//! The S-RTC, a clock by Sharp in Daikaijuu Monogatari II. A game reads and writes it digit by digit.
//!
//! Follows ares, `ares/sfc/coprocessor/sharprtc/` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::calendar::{Calendar, set_digit, weekday};
use crate::state::{Field, State};

/// Digits of a date and time, with and without the day of the week.
const DIGITS: u8 = 13;
const WRITTEN: u8 = 12;
/// What stands before and behind the digits. The hardware counts years from here.
const MARK: u8 = 15;
const FIRST_YEAR: u16 = 1000;

/// What the next access is for.
const READ: u8 = 0;
const COMMAND: u8 = 1;
const WRITE: u8 = 2;
const NOTHING: u8 = 3;

#[derive(Default)]
pub struct Srtc {
    pub time: Calendar,
    phase: u8,
    /// The next digit, counted from the mark.
    at: u8,
}

impl Srtc {
    fn digit(&self, index: u8) -> u8 {
        let time = &self.time;
        let year = time.year.saturating_sub(FIRST_YEAR);
        let of_year = |value: u16| crate::bits::low_byte(value) & 0xf;
        match index {
            0 => time.second % 10,
            1 => time.second / 10,
            2 => time.minute % 10,
            3 => time.minute / 10,
            4 => time.hour % 10,
            5 => time.hour / 10,
            6 => time.day % 10,
            7 => time.day / 10,
            8 => time.month,
            9 => of_year(year % 10),
            10 => of_year(year / 10 % 10),
            11 => of_year(year / 100),
            _ => time.weekday,
        }
    }

    fn set(&mut self, index: u8, digit: u8) {
        let time = &mut self.time;
        let is_second = index % 2 == 1;
        let year = time.year.saturating_sub(FIRST_YEAR);
        let digits = [year % 10, year / 10 % 10, year / 100];
        let new = u16::from(digit);
        let mut set_year = |[ones, tens, hundreds]: [u16; 3]| {
            time.year = FIRST_YEAR + hundreds * 100 + tens * 10 + ones;
        };
        match index {
            0 | 1 => set_digit(&mut time.second, is_second, digit),
            2 | 3 => set_digit(&mut time.minute, is_second, digit),
            4 | 5 => set_digit(&mut time.hour, is_second, digit),
            6 | 7 => set_digit(&mut time.day, is_second, digit),
            8 => time.month = digit,
            9 => set_year([new, digits[1], digits[2]]),
            10 => set_year([digits[0], new, digits[2]]),
            _ => set_year([digits[0], digits[1], new]),
        }
    }

    pub fn read(&mut self) -> u8 {
        if self.phase != READ {
            return 0;
        }
        let at = self.at;
        self.at = if at > DIGITS { 0 } else { at + 1 };
        match at {
            1..=DIGITS => self.digit(at - 1),
            _ => MARK,
        }
    }

    pub fn write(&mut self, value: u8) {
        match value & 0xf {
            0xd => (self.phase, self.at) = (READ, 0),
            0xe => self.phase = COMMAND,
            0xf => {}
            value if self.phase == COMMAND => self.command(value),
            value if self.phase == WRITE && self.at < WRITTEN => {
                self.set(self.at, value);
                self.at += 1;
                if self.at == WRITTEN {
                    let time = &mut self.time;
                    let (day, month) = (time.day.clamp(1, 31), time.month.clamp(1, 12));
                    time.weekday = weekday(day, month, time.year);
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, value: u8) {
        self.at = 0;
        self.phase = if value == 0 { WRITE } else { NOTHING };
        if value == 4 {
            let time = &mut self.time;
            (time.second, time.minute, time.hour) = (0, 0, 0);
            (time.day, time.month, time.year, time.weekday) = (0, 0, FIRST_YEAR, 0);
        }
    }
}

impl Field for Srtc {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.time, &mut self.phase, &mut self.at]);
    }
}
