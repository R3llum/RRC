//! The DSP-2, which changes pictures for Dungeon Master. They have four bits for a pixel, and two
//! pixels in a byte, the left one in the upper half.
//!
//! What each command does was found by giving it to bsnes from a test ROM (`rrc-probe`) and looking at
//! the answers.

use crate::state::{Field, State};

/// The status: it always waits for the next byte.
const READY: u8 = 0x80;
/// What there is to read when there is no answer.
const NOTHING: u8 = 0xff;

const TO_PLANES: u8 = 0x01;
const SET_CLEAR: u8 = 0x03;
const OVERLAY: u8 = 0x05;
const MIRROR: u8 = 0x06;
const MULTIPLY: u8 = 0x09;
const SHRINK: u8 = 0x0d;

const ONE: u32 = 0x1_0000;

/// What the next byte is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Command,
    Length,
    Data,
}

pub struct Dsp2 {
    phase: Phase,
    command: u8,
    input: [u8; 512],
    /// The next byte of the input, and how many the command needs.
    at: u16,
    needed: u16,
    output: [u8; 256],
    /// The next byte of the answer, and how long that is. A new command starts it again.
    read: u8,
    length: u8,
    /// The first number of the command that shrinks.
    pixels: u8,
    /// The pixel value that shows what is behind it.
    clear: u8,
}

impl Default for Dsp2 {
    fn default() -> Self {
        Self {
            phase: Phase::Command,
            command: 0,
            input: [0; 512],
            at: 0,
            needed: 0,
            output: [0; 256],
            read: 0,
            length: 0,
            pixels: 0,
            clear: 0,
        }
    }
}

impl Dsp2 {
    #[must_use]
    pub const fn status() -> u8 {
        READY
    }

    pub const fn read(&mut self) -> u8 {
        if self.length == 0 {
            return NOTHING;
        }
        let byte = self.output[self.read as usize];
        self.read += 1;
        if self.read == self.length {
            self.length = 0;
        }
        byte
    }

    pub fn write(&mut self, value: u8) {
        if self.phase == Phase::Command {
            self.start(value);
            return;
        }
        self.input[usize::from(self.at)] = value;
        self.at += 1;
        if self.at < self.needed {
            return;
        }
        if self.phase == Phase::Length {
            self.phase = Phase::Data;
            self.at = 0;
            self.needed = match self.command {
                OVERLAY => u16::from(self.input[0]) * 2,
                SHRINK => u16::from(self.input[0]).div_ceil(2),
                _ => self.input[0].into(),
            };
            self.pixels = self.input[0];
            // The data go to the same place as the lengths.
            self.length = self.input[usize::from(self.command == SHRINK)];
            if self.needed > 0 {
                return;
            }
        }
        self.phase = Phase::Command;
        self.run();
    }

    const fn start(&mut self, command: u8) {
        self.command = command;
        self.at = 0;
        self.read = 0;
        (self.phase, self.needed) = match command {
            TO_PLANES => (Phase::Data, 32),
            SET_CLEAR => (Phase::Data, 1),
            MULTIPLY => (Phase::Data, 4),
            OVERLAY | MIRROR => (Phase::Length, 1),
            SHRINK => (Phase::Length, 2),
            _ => return,
        };
    }

    fn run(&mut self) {
        self.read = 0;
        match self.command {
            TO_PLANES => self.make_tile(),
            SET_CLEAR => self.clear = self.input[0] & 0xf,
            OVERLAY => self.overlay(),
            MIRROR => {
                let input = self.input[..usize::from(self.length)].iter().rev();
                for (output, input) in self.output.iter_mut().zip(input) {
                    *output = input.rotate_left(4);
                }
            }
            MULTIPLY => {
                let [a, b, c, d, ..] = self.input;
                let factors = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
                let product = u32::from(factors.0) * u32::from(factors.1);
                self.output[..4].copy_from_slice(&product.to_le_bytes());
                self.length = 4;
            }
            _ => self.shrink(),
        }
    }

    /// Makes a tile for the console from eight rows of eight pixels.
    fn make_tile(&mut self) {
        self.length = 32;
        for (row, bytes) in self.input[..32].chunks(4).enumerate() {
            for plane in 0..4 {
                let bits = (0..8).fold(0, |bits, pixel| {
                    let pair = bytes[pixel / 2];
                    let value = if pixel % 2 == 0 { pair >> 4 } else { pair };
                    bits << 1 | value >> plane & 1
                });
                self.output[plane / 2 * 16 + row * 2 + plane % 2] = bits;
            }
        }
    }

    /// Puts the second picture over the first.
    fn overlay(&mut self) {
        let length = usize::from(self.length);
        let (behind, front) = self.input.split_at(length);
        for ((output, &behind), &front) in self.output.iter_mut().zip(behind).zip(front) {
            // Pixels that are clear become 0 here.
            let pixels = front ^ (self.clear * 0x11);
            *output = front;
            for half in [0xf0, 0x0f] {
                if pixels & half == 0 {
                    *output = *output & !half | behind & half;
                }
            }
        }
    }

    /// Leaves out pixels of a row. Asked for a longer row, it copies. It always gives a byte for each
    /// pixel that is wanted, so the second half of the answer has no meaning.
    fn shrink(&mut self) {
        let (old, new) = (u32::from(self.pixels), u32::from(self.length));
        // How far apart the pixels are, with 16 bits behind the point.
        let step = if old <= new {
            ONE
        } else {
            2 * old * ONE / (2 * new + 1)
        };
        let input = &self.input;
        let pixel = |index: u32| {
            let place = (index * step) >> 16;
            let pair = input[place as usize / 2];
            if place % 2 == 0 {
                pair >> 4
            } else {
                pair & 0xf
            }
        };
        for (index, output) in (0..new).zip(&mut self.output) {
            *output = pixel(index * 2) << 4 | pixel(index * 2 + 1);
        }
    }
}

impl Field for Phase {
    fn transfer(&mut self, state: &mut State) {
        let mut number = *self as u8;
        number.transfer(state);
        *self = match number {
            0 => Self::Command,
            1 => Self::Length,
            _ => Self::Data,
        };
    }
}

impl Field for Dsp2 {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.phase,
            &mut self.command,
            &mut self.input,
            &mut self.at,
            &mut self.needed,
            &mut self.output,
            &mut self.read,
            &mut self.length,
            &mut self.pixels,
            &mut self.clear,
        ]);
    }
}
