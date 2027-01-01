//! The RTC-4513 by Epson, a clock beside the SPC7110 in Far East of Eden Zero. A game reads and writes
//! it digit by digit.
//!
//! Follows ares, `ares/sfc/coprocessor/epsonrtc/` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use crate::chips::calendar::{Calendar, PAUSED, STOPPED, set_digit};
use crate::state::{Field, State};

/// What the next access is for.
const COMMAND: u8 = 0;
const PLACE: u8 = 1;
const READ: u8 = 2;
const WRITE: u8 = 3;
/// The commands.
const FOR_WRITING: u8 = 0x03;
const FOR_READING: u8 = 0x0c;
/// In the last register: hours go to 24.
const FULL_DAY: u8 = 4;
/// With the tens of the hour, when they go to 12.
const AFTERNOON: u8 = 4;
/// The bits that each register keeps. The one missing in 13 tells of interrupts, which are not built.
const MASKS: [u8; 16] = [15, 7, 15, 7, 15, 7, 15, 3, 15, 1, 15, 15, 7, 11, 15, 15];

#[derive(Default)]
pub struct Clock {
    pub time: Calendar,
    selected: u8,
    phase: u8,
    place: u8,
    /// The last value that was written.
    last: u8,
    /// The lower digit of the hour, which means something only with the upper one.
    ones: u8,
}

impl Clock {
    pub fn read(&mut self, register: u32, open_bus: u8) -> u8 {
        match register {
            0 => self.selected,
            1 if self.selected != 1 => 0,
            1 if self.phase == WRITE => self.last,
            1 if self.phase == READ => {
                let place = self.place;
                self.place = (place + 1) & 0xf;
                self.digit(place)
            }
            1 => 0,
            // It is always ready.
            2 => 0x80,
            _ => open_bus,
        }
    }

    pub fn write(&mut self, register: u32, value: u8) {
        let value = value & 0xf;
        if register == 0 {
            self.selected = value & 3;
            if self.selected != 1 {
                self.phase = COMMAND;
                self.time.options[2] &= STOPPED | FULL_DAY;
            }
        }
        if register != 1 || self.selected != 1 {
            return;
        }
        match self.phase {
            COMMAND if matches!(value, FOR_READING | FOR_WRITING) => self.phase = PLACE,
            PLACE => {
                self.phase = if self.last == FOR_WRITING {
                    WRITE
                } else {
                    READ
                };
                self.place = value;
                self.ones = self.hour().0 % 10;
            }
            WRITE => {
                self.set(self.place, value);
                self.place = (self.place + 1) & 0xf;
            }
            _ => return,
        }
        self.last = value;
    }

    /// The hour as the clock shows it, and whether it is in the afternoon.
    const fn hour(&self) -> (u8, u8) {
        let hour = self.time.hour;
        if self.time.options[2] & FULL_DAY != 0 {
            (hour, 0)
        } else {
            let shown = if hour.is_multiple_of(12) {
                12
            } else {
                hour % 12
            };
            (shown, if hour < 12 { 0 } else { AFTERNOON })
        }
    }

    fn digit(&self, place: u8) -> u8 {
        let time = &self.time;
        let (hour, afternoon) = self.hour();
        let year = crate::bits::low_byte(time.year % 100);
        match place {
            0 => time.second % 10,
            1 => time.second / 10,
            2 => time.minute % 10,
            3 => time.minute / 10,
            4 => hour % 10,
            5 => (hour / 10) | afternoon,
            6 => time.day % 10,
            7 => time.day / 10,
            8 => time.month % 10,
            9 => time.month / 10,
            10 => year % 10,
            11 => year / 10,
            12 => time.weekday,
            _ => self.time.options[usize::from(place - 13)],
        }
    }

    fn set(&mut self, place: u8, digit: u8) {
        let digit = digit & MASKS[usize::from(place)];
        let is_second = place % 2 == 1;
        let (hour, afternoon) = self.hour();
        let time = &mut self.time;
        match place {
            0 | 1 => set_digit(&mut time.second, is_second, digit),
            2 | 3 => set_digit(&mut time.minute, is_second, digit),
            4 => {
                self.ones = digit;
                self.set_hour(hour / 10 * 10 + digit, afternoon);
            }
            5 => self.set_hour((digit & 3) * 10 + self.ones, digit & AFTERNOON),
            6 | 7 => set_digit(&mut time.day, is_second, digit),
            8 | 9 => set_digit(&mut time.month, is_second, digit),
            10 | 11 => {
                let mut year = crate::bits::low_byte(time.year % 100);
                set_digit(&mut year, is_second, digit);
                // The game is from 1995.
                time.year = u16::from(year) + if year < 95 { 2000 } else { 1900 };
            }
            12 => time.weekday = digit,
            _ => {
                time.options[usize::from(place - 13)] = digit;
                if place == 15 && digit & PAUSED != 0 {
                    time.second = 0;
                }
            }
        }
    }

    const fn set_hour(&mut self, shown: u8, afternoon: u8) {
        self.time.hour = if self.time.options[2] & FULL_DAY != 0 {
            shown
        } else if afternoon != 0 {
            shown % 12 + 12
        } else {
            shown % 12
        };
    }
}

impl Field for Clock {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.time,
            &mut self.selected,
            &mut self.phase,
            &mut self.place,
            &mut self.last,
            &mut self.ones,
        ]);
    }
}
