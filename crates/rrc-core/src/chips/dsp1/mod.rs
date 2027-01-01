//! The DSP-1, a processor for the 3D arithmetic of Super Mario Kart, Pilotwings and others.
//!
//! Commands and formulas follow the "SNES Development Manual", Book II, section 4, by Nintendo, and
//! the pages about the DSP-1 on sneslab.net. How each step rounds was found by giving commands to
//! bsnes from a test ROM (`rrc-probe`) and looking at the answers.

mod number;
mod view;

use crate::bits::{high_byte, low_byte, low_word, word};
use crate::state::{Field, State};
use number::{Scaled, cos, dot, length, sin, square, times, turn, wrap};
use view::View;

/// What the data register holds when no command runs. As a command it does nothing.
const IDLE: u16 = 0x80;
/// Writing this ends command 0A, which otherwise goes on with the next line.
const STOP: u16 = 0x8000;
/// The answers of command 1F, which gives out the chip's own tables. No game uses it: they are 0.
const DUMP: u16 = 1024;

/// Bits of the status.
const READY: u8 = 0x80;
const HIGH_BYTE: u8 = 0x10;
const BYTES: u8 = 0x04;

/// What the next access is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Command,
    Input,
    Output,
    /// Commands 1A, 2A and 3A stop the chip.
    Stuck,
}

type Matrix = [[i32; 3]; 3];

#[derive(Default)]
pub struct Dsp1 {
    /// The one register for commands, inputs and answers. Every access moves on, whether it reads or
    /// writes, so reading instead of writing gives the chip what is there already.
    data: u16,
    is_high: bool,
    phase: Phase,
    command: u8,
    /// Which word of the inputs or answers is next.
    at: u16,
    input: [i32; 7],
    output: [i32; 4],
    /// How the game's objects A, B and C are turned.
    matrices: [Matrix; 3],
    view: View,
}

/// How many words a command takes and gives.
const fn shape(command: u8) -> (u16, u16) {
    match command {
        0x00 | 0x20 => (2, 1),
        0x10 | 0x30 | 0x04 | 0x24 | 0x0e | 0x1e | 0x2e | 0x3e => (2, 2),
        0x08 => (3, 2),
        0x28 => (3, 1),
        0x18 | 0x38 => (4, 1),
        0x0c | 0x2c => (3, 2),
        0x1c | 0x3c | 0x14 | 0x34 => (6, 3),
        0x02 | 0x12 | 0x22 | 0x32 => (7, 4),
        0x0a => (1, 4),
        0x06 | 0x16 | 0x26 | 0x36 => (3, 3),
        0x01 | 0x05 | 0x31 | 0x35 | 0x11 | 0x15 | 0x21 | 0x25 => (4, 0),
        0x0d | 0x09 | 0x39 | 0x3d | 0x1d | 0x19 | 0x2d | 0x29 => (3, 3),
        0x03 | 0x33 | 0x13 | 0x23 => (3, 3),
        0x0b | 0x3b | 0x1b | 0x2b => (3, 1),
        0x1f | 0x17 | 0x37 | 0x3f => (1, DUMP),
        // 0F and 07 test the memory, 2F and 27 give the version.
        _ => (1, 1),
    }
}

/// Which of the three matrices a command uses.
const fn object(command: u8) -> usize {
    match command >> 4 {
        1 => 1,
        2 => 2,
        _ => 0,
    }
}

impl Dsp1 {
    /// Reads the data port.
    pub fn read(&mut self) -> u8 {
        let value = if self.is_high {
            high_byte(self.data)
        } else {
            low_byte(self.data)
        };
        self.go_on();
        value
    }

    /// Writes the data port.
    pub fn write(&mut self, value: u8) {
        self.data = if self.is_high {
            word(low_byte(self.data), value)
        } else {
            word(value, high_byte(self.data))
        };
        self.go_on();
    }

    /// The real chip is not ready while it calculates. Here it always is.
    #[must_use]
    pub const fn status(&self) -> u8 {
        match self.phase {
            Phase::Command => READY | BYTES,
            Phase::Input | Phase::Output if self.is_high => READY | HIGH_BYTE,
            Phase::Input | Phase::Output => READY,
            Phase::Stuck => BYTES,
        }
    }

    /// A byte of the data register was read or written.
    fn go_on(&mut self) {
        match self.phase {
            Phase::Command => self.start(low_byte(self.data)),
            Phase::Stuck => {}
            Phase::Input | Phase::Output => {
                self.is_high = !self.is_high;
                if !self.is_high {
                    self.finish_word();
                }
            }
        }
    }

    const fn start(&mut self, command: u8) {
        self.command = command;
        self.at = 0;
        self.phase = match command {
            0x1a | 0x2a | 0x3a => Phase::Stuck,
            0x00..=0x3f => Phase::Input,
            0x40.. => Phase::Command,
        };
    }

    fn finish_word(&mut self) {
        let (inputs, outputs) = shape(self.command);
        if self.phase == Phase::Input {
            self.input[usize::from(self.at)] = i32::from(self.data.cast_signed());
            self.at += 1;
            if self.at < inputs {
                return;
            }
            self.phase = Phase::Output;
            self.at = 0;
            self.calculate();
        } else {
            self.at += 1;
            if self.command == 0x0a && self.at == outputs && self.data != STOP {
                self.at = 0;
                self.input[0] = wrap(self.input[0] + 1);
                self.calculate();
            }
        }
        if self.at < outputs {
            let answer = self.output.get(usize::from(self.at));
            self.data = low_word(answer.map_or(0, |answer| answer.cast_unsigned()));
        } else {
            self.data = IDLE;
            self.phase = Phase::Command;
        }
    }

    fn calculate(&mut self) {
        let input = self.input;
        let [a, b, c, d, e, f, _] = input;
        let vector = [a, b, c];
        let object = object(self.command);
        let matrix = &self.matrices[object];
        self.output = match self.command {
            0x00 => [times(a, b), 0, 0, 0],
            0x20 => [times(a, b) + 1, 0, 0, 0],
            0x10 | 0x30 => {
                let number = Scaled {
                    value: a,
                    exponent: b,
                };
                let inverse = number.inverse();
                [inverse.value, inverse.exponent, 0, 0]
            }
            0x04 | 0x24 => [times(sin(a), b), times(cos(a), b), 0, 0],
            0x08 => {
                let sum = square(vector) << 1;
                [sum, sum >> 16, 0, 0]
            }
            0x18 => [square(vector).wrapping_sub(d * d) >> 15, 0, 0, 0],
            0x38 => [(square(vector).wrapping_sub(d * d) >> 15) + 1, 0, 0, 0],
            0x28 => [length(vector), 0, 0, 0],
            0x0c | 0x2c => {
                let (x, y) = turn(b, c, sin(a), cos(a));
                [x, y, 0, 0]
            }
            0x1c | 0x3c => first(turn_all(vector, [d, e, f])),
            0x14 | 0x34 => first(gyrate(vector, [d, e, f])),
            0x02 | 0x12 | 0x22 | 0x32 => {
                let answers;
                (self.view, answers) = View::new(&input);
                answers
            }
            0x0a => self.view.raster(a),
            0x0e | 0x1e | 0x2e | 0x3e => {
                let [x, y] = self.view.target(a, b);
                [x, y, 0, 0]
            }
            0x06 | 0x16 | 0x26 | 0x36 => first(self.view.project(vector)),
            0x01 | 0x05 | 0x31 | 0x35 | 0x11 | 0x15 | 0x21 | 0x25 => {
                self.matrices[object] = attitude(a, [b, c, d]);
                [0; 4]
            }
            0x0d | 0x09 | 0x39 | 0x3d | 0x1d | 0x19 | 0x2d | 0x29 => {
                first(matrix.map(|row| dot(vector, row)))
            }
            0x03 | 0x33 | 0x13 | 0x23 => {
                let column = |axis| dot(vector, matrix.map(|row| row[axis]));
                first([column(0), column(1), column(2)])
            }
            0x0b | 0x3b | 0x1b | 0x2b => {
                let products = vector.iter().zip(matrix[0]).map(|(&a, b)| a * b);
                let sum = products.fold(0, i32::wrapping_add);
                [sum >> 15, 0, 0, 0]
            }
            0x2f | 0x27 => [0x0100, 0, 0, 0],
            _ => [0; 4],
        };
    }
}

const fn first([a, b, c]: [i32; 3]) -> [i32; 4] {
    [a, b, c, 0]
}

/// Commands 1C: turns a point around Z, Y and X.
fn turn_all([a, b, c]: [i32; 3], [x, y, z]: [i32; 3]) -> [i32; 3] {
    let (x, y) = turn(x, y, sin(a), cos(a));
    let (z, x) = turn(z, x, sin(b), cos(b));
    let (y, z) = turn(y, z, sin(c), cos(c));
    [x, y, z]
}

/// Commands 01: the matrix of an object that is turned around Z, Y and X, times half of `scale`.
fn attitude(scale: i32, [z, y, x]: [i32; 3]) -> Matrix {
    let scale = scale >> 1;
    let (sin_x, cos_x) = (sin(x), cos(x));
    let (sin_y, cos_y) = (sin(y), cos(y));
    let (across, along) = (times(scale, cos(z)), times(scale, sin(z)));
    [
        [
            times(across, cos_y),
            -times(along, cos_y),
            times(scale, sin_y),
        ],
        [
            times(along, cos_x) + times(times(across, sin_x), sin_y),
            times(across, cos_x) - times(times(along, sin_x), sin_y),
            -times(times(scale, sin_x), cos_y),
        ],
        [
            times(along, sin_x) - times(times(across, cos_x), sin_y),
            times(across, sin_x) + times(times(along, cos_x), sin_y),
            times(times(scale, cos_x), cos_y),
        ],
    ]
}

/// Command 14: the angles of an object after a small turn that is given from its own point of view.
fn gyrate([z, x, y]: [i32; 3], [up, front, left]: [i32; 3]) -> [i32; 3] {
    let secant = Scaled::new(cos(x), 0).inverse();
    let (sin_y, cos_y) = (sin(y), cos(y));
    let across = Scaled::from_products((up * cos_y).wrapping_sub(front * sin_y));
    let turned_z = across.times(secant).limited();
    let turned_x = times(up, sin_y) + times(front, cos_y);
    let along = Scaled::from_products((up * cos_y).wrapping_add(front * sin_y));
    let slope = Scaled::new(sin(x), secant.exponent + along.exponent);
    let slope = Scaled {
        value: times(slope.value, secant.value),
        ..slope
    };
    let turned_y = Scaled::new(-times(slope.value, along.value), slope.exponent).limited();
    [
        wrap(z + turned_z),
        wrap(x + turned_x),
        wrap(y + turned_y + left),
    ]
}

impl Field for Phase {
    fn transfer(&mut self, state: &mut State) {
        let mut number = match self {
            Self::Command => 0u8,
            Self::Input => 1,
            Self::Output => 2,
            Self::Stuck => 3,
        };
        number.transfer(state);
        *self = match number {
            1 => Self::Input,
            2 => Self::Output,
            3 => Self::Stuck,
            _ => Self::Command,
        };
    }
}

impl Field for Dsp1 {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.data,
            &mut self.is_high,
            &mut self.phase,
            &mut self.command,
            &mut self.at,
            &mut self.input,
            &mut self.output,
            &mut self.matrices,
            &mut self.view,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_words(chip: &mut Dsp1, words: &[u16]) {
        for byte in words.iter().flat_map(|word| word.to_le_bytes()) {
            chip.write(byte);
        }
    }

    fn read_word(chip: &mut Dsp1) -> u16 {
        word(chip.read(), chip.read())
    }

    #[test]
    fn the_status_tells_which_byte_is_next() {
        let mut chip = Dsp1::default();
        assert_eq!(chip.status(), 0x84);
        chip.write(0x00);
        assert_eq!(chip.status(), 0x80);
        chip.write(0x34);
        assert_eq!(chip.status(), 0x90);
        chip.write(0x12);
        write_words(&mut chip, &[0x4000]);
        assert_eq!(read_word(&mut chip), 0x091a);
        assert_eq!(chip.status(), 0x84);
    }

    #[test]
    fn some_commands_stop_the_chip() {
        let mut chip = Dsp1::default();
        chip.write(0x1a);
        write_words(&mut chip, &[0x8000; 9]);
        assert_eq!(chip.status(), 0x04);
    }

    #[test]
    fn the_command_for_mode_7_goes_on_until_it_is_told() {
        let mut chip = Dsp1::default();
        chip.write(0x02);
        write_words(&mut chip, &[100, 200, 300, 50, 256, 0x1000, 0x2000]);
        let _ = [(); 4].map(|()| read_word(&mut chip));
        chip.write(0x0a);
        write_words(&mut chip, &[5]);
        let first = [(); 4].map(|()| read_word(&mut chip));
        let second = [(); 4].map(|()| read_word(&mut chip));
        assert_ne!(first, second, "the next line");
        write_words(&mut chip, &[0, 0, 0, STOP]);
        assert_eq!(chip.status(), 0x84);
        chip.write(0x0a);
        write_words(&mut chip, &[6]);
        assert_eq!([(); 4].map(|()| read_word(&mut chip)), second);
    }

    #[test]
    fn a_save_state_in_the_middle_of_a_command_goes_on() {
        let mut chip = Dsp1::default();
        chip.write(0x04);
        write_words(&mut chip, &[0x1234]);
        chip.write(0x00);
        let mut measure = State::measure();
        chip.transfer(&mut measure);
        let mut bytes = vec![0; measure.size()];
        chip.transfer(&mut State::save(&mut bytes));
        let mut other = Dsp1::default();
        other.transfer(&mut State::load(&bytes));
        for chip in [&mut chip, &mut other] {
            chip.write(0x40);
        }
        let answers = [read_word(&mut chip), read_word(&mut chip)];
        assert_eq!(answers, [read_word(&mut other), read_word(&mut other)]);
        assert_ne!(answers[0], 0);
    }
}
