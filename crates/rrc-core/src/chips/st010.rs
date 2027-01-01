//! The ST010 by Seta, which helps with the race in Exhaust Heat II: it steers the other cars, sorts
//! them, and turns coordinates. Its commands and their numbers are in the battery memory, so it has no
//! state of its own.
//!
//! The commands follow the page "ST010" of the Super Famicom Development Wiki, by Overload, Matthew
//! Kendora, Feather and others. What the page leaves open, most of all command 5, was found by giving
//! commands to bsnes from a test ROM (`rrc-probe`) and looking at the answers.

use crate::bits::{byte, high_byte, low_word};
use std::f64::consts::PI;

/// Bytes of the memory.
pub const RAM: usize = 0x1000;
const COMMAND: usize = 0x20;
/// Bit 7 here starts the command. The chip clears it at the end.
const START: usize = 0x21;

/// Where command 5 has its numbers: the place that a car drives to, the place and direction of the car,
/// its speed, how much faster it can get, its highest speed, and the place after the next one.
const GOAL: usize = 0xc0;
const PLACE: usize = 0xc4;
const DIRECTION: usize = 0xcc;
const ALWAYS_SET: usize = 0xd2;
const SPEED: usize = 0xd4;
const FASTER: usize = 0xd6;
const LIMIT: usize = 0xd8;
/// 0 when the line at the goal goes from left to right, else it goes up. The chip clears it.
const LINE: usize = 0xda;
const FLAGS: usize = 0xdc;
const NEXT_GOAL: usize = 0xde;
/// The car has reached its goal.
const ARRIVED: i16 = 8;
/// How far a car turns in a step.
const TURN: i16 = 0x280;
/// A car whose direction is off by more must brake.
const SHARP: i32 = 0x1000;

/// Lines of the screen with the ground, and the four places where command 7 puts its numbers.
const LINES: usize = 176;
const RASTER: [usize; 4] = [0xf0, 0x250, 0x3b0, 0x510];

/// Entries of the sine that are not what the formula gives, but one less or more.
const SINE_BELOW: [usize; 4] = [120, 131, 147, 163];
const SINE_ABOVE: [usize; 12] = [206, 227, 231, 234, 238, 239, 241, 244, 246, 248, 252, 254];

struct Tables {
    /// The sine of the 256 parts of a circle.
    sine: [i16; 256],
    /// The direction of a point, by its Y and X below 32.
    direction: [[u8; 32]; 32],
    /// How large the ground is in each line.
    scale: [i16; LINES],
}

impl Default for Tables {
    /// The tables inside the chip hold rounded values of these formulas. A few are off by one.
    fn default() -> Self {
        let sine = |index: u32| 32767.0 * (f64::from(index) * PI / 128.0).sin();
        let direction = |x: u32, y: u32| f64::from(x).atan2(y.into()) * 128.0 / PI;
        let scale = |line: u32| 7885.0 / (f64::from(line) + 8.8);
        let mut tables = Self {
            sine: from_index(|index| low_word(round(sine(index))).cast_signed()),
            direction: from_index(|y| {
                from_index(|x| {
                    0x80 + if y == 0 {
                        0
                    } else {
                        byte(round(direction(x, y)), 0)
                    }
                })
            }),
            scale: from_index(|line| low_word(round(scale(line))).cast_signed()),
        };
        for index in SINE_BELOW {
            tables.sine[index] -= 1;
        }
        for index in SINE_ABOVE {
            tables.sine[index] += 1;
        }
        tables.direction[8][31] -= 1;
        tables.direction[9][10] -= 2;
        tables
    }
}

#[expect(clippy::cast_possible_truncation, reason = "all values here are small")]
fn round(value: f64) -> u32 {
    (value.round() as i32).cast_unsigned()
}

fn from_index<T, const N: usize>(value: impl Fn(u32) -> T) -> [T; N] {
    let mut index = 0;
    [(); N].map(|()| {
        index += 1;
        value(index - 1)
    })
}

fn word(ram: &[u8], at: usize) -> i16 {
    i16::from_le_bytes([ram[at], ram[at + 1]])
}

fn set_word(ram: &mut [u8], at: usize, value: i16) {
    ram[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn long(ram: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([ram[at], ram[at + 1], ram[at + 2], ram[at + 3]])
}

fn set_long(ram: &mut [u8], at: usize, value: i32) {
    ram[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

const fn high_word(value: i32) -> i16 {
    low_word((value >> 16).cast_unsigned()).cast_signed()
}

/// The product of two numbers of which one is a fraction.
fn part(a: i16, b: i16) -> i16 {
    low_word(((i32::from(a) * i32::from(b)) >> 15).cast_unsigned()).cast_signed()
}

fn double_product(a: i16, b: i16) -> i32 {
    (i32::from(a) * i32::from(b)).wrapping_shl(1)
}

/// Turns a point into the first quarter of the circle. Gives it and the direction of the quarter.
const fn first_quarter(x: i16, y: i16) -> ([i16; 2], u16) {
    match (x < 0, y < 0) {
        (true, true) => ([x.wrapping_neg(), y.wrapping_neg()], 0x8000),
        (true, false) => ([y, x.wrapping_neg()], 0xc000),
        (false, true) => ([y.wrapping_neg(), x], 0x4000),
        (false, false) => ([x, y], 0),
    }
}

#[derive(Default)]
pub struct St010 {
    tables: Box<Tables>,
}

impl St010 {
    pub fn write(&self, ram: &mut [u8], address: usize, value: u8) {
        ram[address] = value;
        if address == START && value & 0x80 != 0 {
            self.run(ram);
            ram[START] &= 0x7f;
        }
    }

    fn sine(&self, angle: u16) -> i16 {
        self.tables.sine[usize::from(high_byte(angle))]
    }

    fn cosine(&self, angle: u16) -> i16 {
        self.sine(angle.wrapping_add(0x4000))
    }

    fn run(&self, ram: &mut [u8]) {
        let (x, y, third) = (word(ram, 0), word(ram, 2), word(ram, 4));
        match ram[COMMAND] {
            1 => {
                let (point, quarter, direction) = self.direction(x, y);
                set_word(ram, 0, point[0]);
                set_word(ram, 2, point[1]);
                set_word(ram, 4, quarter.cast_signed());
                set_word(ram, 0x10, direction.cast_signed());
            }
            2 => sort(ram),
            3 => {
                set_long(ram, 0x10, double_product(x, third));
                set_long(ram, 0x14, double_product(y, third));
            }
            4 => {
                let square = |value: i16| u32::from(value.unsigned_abs()).pow(2);
                let distance = (square(x) + square(y)).isqrt();
                set_word(ram, 0x10, low_word(distance).cast_signed());
            }
            5 => self.drive(ram),
            6 => set_long(ram, 0x10, double_product(x, y)),
            7 => self.raster(ram, x.cast_unsigned()),
            8 => {
                let angle = third.cast_unsigned();
                let (sine, cosine) = (self.sine(angle), self.cosine(angle));
                set_word(ram, 0x10, part(y, sine).wrapping_add(part(x, cosine)));
                set_word(ram, 0x12, part(y, cosine).wrapping_sub(part(x, sine)));
            }
            _ => {}
        }
    }

    /// The direction of a point. Also gives the small numbers with which it was found.
    fn direction(&self, x: i16, y: i16) -> ([i16; 2], u16, u16) {
        let (mut point, mut quarter) = first_quarter(x, y);
        while point.iter().any(|&value| value > 31) {
            for value in &mut point {
                if *value > 1 {
                    *value >>= 1;
                }
            }
        }
        if point[1] == 0 {
            quarter = quarter.wrapping_add(0x4000);
        }
        let [column, row] = point.map(|value| usize::from(value.cast_unsigned() & 31));
        let direction = u16::from(self.tables.direction[row][column]) << 8;
        (point, quarter, direction ^ quarter)
    }

    /// The numbers with which a picture is turned, for each line.
    fn raster(&self, ram: &mut [u8], angle: u16) {
        for (line, &scale) in self.tables.scale.iter().enumerate() {
            let (cosine, sine) = (
                part(scale, self.cosine(angle)),
                part(scale, self.sine(angle)),
            );
            let other = if sine == 0 { 0 } else { !sine };
            for (start, value) in RASTER.into_iter().zip([cosine, sine, other, cosine]) {
                set_word(ram, start + line * 2, value);
            }
        }
    }

    /// Moves a car by one step.
    fn drive(&self, ram: &mut [u8]) {
        let (goal, place) = (
            [word(ram, GOAL), word(ram, GOAL + 2)],
            [long(ram, PLACE), long(ram, PLACE + 4)],
        );
        // For the line that it must cross, parts of a unit count. For the direction they do not.
        let distance = |axis: usize| {
            let far = (i32::from(goal[axis]) << 16).wrapping_sub(place[axis]);
            high_word(far)
        };
        let whole = |axis: usize| goal[axis].wrapping_sub(high_word(place[axis]));
        let along = usize::from(word(ram, LINE) != 0);
        if (-128..127).contains(&distance(along)) && (-8..7).contains(&distance(1 - along)) {
            set_word(ram, GOAL, word(ram, NEXT_GOAL));
            set_word(ram, GOAL + 2, word(ram, NEXT_GOAL + 2) & 0x7fff);
            set_word(ram, FLAGS, word(ram, FLAGS) | ARRIVED);
        }
        let (.., wanted) = self.direction(whole(0), whole(1));
        let off = word(ram, DIRECTION).wrapping_sub(wanted.cast_signed());
        let turn = match off {
            ..-128 => TURN,
            128.. => -TURN,
            _ => 0,
        };
        let direction = word(ram, DIRECTION).wrapping_add(turn);
        let speed = new_speed(ram, off);
        let steps = i32::from(speed >> 8);
        let angle = direction.cast_unsigned();
        for (axis, part) in [self.sine(angle), self.cosine(angle)]
            .into_iter()
            .enumerate()
        {
            let at = PLACE + axis * 4;
            let place = long(ram, at).wrapping_sub(i32::from(part >> 5) * steps * 2);
            set_long(ram, at, place & 0x1fff_ffff);
        }
        set_word(ram, DIRECTION, direction);
        set_word(ram, SPEED, speed);
        set_word(ram, ALWAYS_SET, -1);
        set_word(ram, LINE, 0);
    }
}

/// A car brakes as long as it is far off its direction. A car that drives the wrong way starts anew.
fn new_speed(ram: &[u8], off: i16) -> i16 {
    let off = i32::from(off).abs();
    let speed = i32::from(word(ram, SPEED));
    let speed = match off {
        0x8000 => 0x100,
        SHARP.. => (speed - (off >> 4)).max(0),
        _ => (speed + i32::from(word(ram, FASTER))).min(word(ram, LIMIT).into()),
    };
    low_word(speed.cast_unsigned()).cast_signed()
}

/// Sorts the cars by a number for each, the largest first.
fn sort(ram: &mut [u8]) {
    let count = usize::from(word(ram, 0x24).cast_unsigned()).min(32);
    for end in (1..count).rev() {
        for index in 0..end {
            let at = 0x40 + index * 2;
            if word(ram, at).cast_unsigned() < word(ram, at + 2).cast_unsigned() {
                for pair in [at, at + 0x40] {
                    let (first, second) = (word(ram, pair), word(ram, pair + 2));
                    set_word(ram, pair, second);
                    set_word(ram, pair + 2, first);
                }
            }
        }
    }
}
