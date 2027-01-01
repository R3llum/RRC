//! Unpacks the graphics that the SPC7110 stores. Each bit is guessed from the pixels around it, and an
//! arithmetic code says whether the guess was right.
//!
//! Follows ares, `ares/sfc/coprocessor/spc7110/decompressor.cpp` at e4500a5, by neviksti (the
//! original) and talarubi (the fast version).
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use crate::state::{Field, State};

/// How certain a guess is: the share of wrong ones, and the next state after a right and a wrong one.
const STATES: [(u8, u8, u8); 53] = [
    (0x5a, 1, 1),
    (0x25, 2, 6),
    (0x11, 3, 8),
    (0x08, 4, 10),
    (0x03, 5, 12),
    (0x01, 5, 15),
    (0x5a, 7, 7),
    (0x3f, 8, 19),
    (0x2c, 9, 21),
    (0x20, 10, 22),
    (0x17, 11, 23),
    (0x11, 12, 25),
    (0x0c, 13, 26),
    (0x09, 14, 28),
    (0x07, 15, 29),
    (0x05, 16, 31),
    (0x04, 17, 32),
    (0x03, 18, 34),
    (0x02, 5, 35),
    (0x5a, 20, 20),
    (0x48, 21, 39),
    (0x3a, 22, 40),
    (0x2e, 23, 42),
    (0x26, 24, 44),
    (0x1f, 25, 45),
    (0x19, 26, 46),
    (0x15, 27, 25),
    (0x11, 28, 26),
    (0x0e, 29, 26),
    (0x0b, 30, 27),
    (0x09, 31, 28),
    (0x08, 32, 29),
    (0x07, 33, 30),
    (0x05, 34, 31),
    (0x04, 35, 33),
    (0x04, 36, 33),
    (0x03, 37, 34),
    (0x02, 38, 35),
    (0x02, 5, 36),
    (0x58, 40, 39),
    (0x4d, 41, 47),
    (0x43, 42, 48),
    (0x3b, 43, 49),
    (0x34, 44, 50),
    (0x2e, 45, 51),
    (0x29, 46, 44),
    (0x25, 24, 45),
    (0x56, 48, 47),
    (0x4f, 49, 47),
    (0x47, 50, 48),
    (0x41, 51, 49),
    (0x3c, 52, 50),
    (0x37, 43, 51),
];
/// Half of the range. A guess that is wrong more often than this is turned around.
const HALF: u8 = 0x55;
/// The pixel values, the last one used in the lowest place.
const ALL_VALUES: u64 = 0xfedc_ba98_7654_3210;

/// A guess for one kind of place in the picture.
#[derive(Clone, Copy, Default)]
struct Guess {
    state: u8,
    bit: u8,
}

/// Tiles have 1, 2 or 4 planes.
#[derive(Default)]
pub struct Unpacker {
    guesses: [[Guess; 15]; 5],
    planes: u8,
    address: u32,
    /// Bits left in the lower byte of `input`.
    bits: u8,
    range: u16,
    input: u16,
    output: u8,
    pixels: u64,
    recent: u64,
}

/// Moves a value to the lowest place.
fn to_front(list: u64, value: u64) -> u64 {
    let places = (0..64).step_by(4);
    let place = places.into_iter().find(|place| list >> place & 15 == value);
    let below = (1 << place.unwrap_or(0)) - 1;
    list & !(below << 4 | 15) | (list & below) << 4 | value
}

/// How the pixels to the left, above, and above to the left are alike.
const fn likeness(left: u64, above: u64, corner: u64) -> usize {
    if left == above && above == corner {
        0
    } else if above == corner {
        1
    } else if left == corner {
        2
    } else if left == above {
        3
    } else {
        4
    }
}

/// Takes the bits of eight pixels apart, into a byte for each plane. The highest bit comes first.
fn split(pixels: u64, planes: u8) -> [u8; 4] {
    let mut bytes = [0; 4];
    for pixel in 0..8 {
        let value = pixels >> (pixel * planes);
        for plane in 0..planes {
            let bit = value >> plane & 1 != 0;
            bytes[usize::from(planes - 1 - plane)] |= u8::from(bit) << pixel;
        }
    }
    bytes
}

impl Unpacker {
    pub const fn planes(&self) -> u8 {
        self.planes
    }

    fn next_byte(&mut self, rom: &impl Fn(u32) -> u8) -> u16 {
        self.address += 1;
        rom(self.address - 1).into()
    }

    /// `mode` is the logarithm of the number of planes.
    pub fn new(mode: u8, address: u32, rom: &impl Fn(u32) -> u8) -> Self {
        let mut unpacker = Self {
            planes: 1 << mode,
            address,
            bits: 8,
            range: 0x100,
            recent: ALL_VALUES,
            ..Self::default()
        };
        unpacker.input = unpacker.next_byte(rom) << 8;
        unpacker.input |= unpacker.next_byte(rom);
        unpacker
    }

    /// The last eight pixels, as a byte for each plane.
    pub fn row(&self) -> [u8; 4] {
        split(self.pixels, self.planes)
    }

    /// Unpacks the next eight pixels.
    pub fn go_on(&mut self, rom: &impl Fn(u32) -> u8) {
        for column in 0..8 {
            if self.planes == 1 {
                self.dot(column, rom);
            } else {
                self.pixel(rom);
            }
        }
    }

    /// A pixel of one plane.
    fn dot(&mut self, column: u8, rom: &impl Fn(u32) -> u8) {
        let set = usize::from(column >= 4);
        self.bit(set, column & 3, rom);
        let above = self.pixels >> 15 & 1;
        self.pixels = self.pixels << 1 | u64::from(self.output & 1) ^ above;
    }

    /// A pixel of two or four planes: its place in the list of values that were near here.
    fn pixel(&mut self, rom: &impl Fn(u32) -> u8) {
        let planes = self.planes;
        let values = (1 << planes) - 1;
        let near = |pixels: u8| self.pixels >> (pixels * planes) & values;
        // Rows of eight pixels follow each other. With two planes, the last pixel is the one before.
        let (left, above, corner) = if planes == 2 {
            (near(1), near(7), near(8))
        } else {
            (near(0), near(7), near(8))
        };
        let alike = likeness(left, above, corner);
        self.recent = to_front(self.recent, left);
        let order = to_front(to_front(to_front(self.recent, corner), above), left);
        for plane in 0..planes {
            let before = self.output & ((1 << plane) - 1);
            let is_near = planes == 2 || plane >= 2 && before <= 1;
            self.bit(if is_near { alike } else { 0 }, plane, rom);
        }
        let index = u64::from(self.output) & values;
        self.pixels = self.pixels << planes | order >> (4 * index) & 15;
    }

    /// Reads a bit into `output`. The last `count` bits there choose the guess.
    fn bit(&mut self, set: usize, count: u8, rom: &impl Fn(u32) -> u8) {
        let first = 1 << count;
        let place = first - 1 + usize::from(self.output) % first;
        let mut guess = self.guesses[set][place];
        let (share, after_right, after_wrong) = STATES[usize::from(guess.state)];
        let right = self.range - u16::from(share);
        let is_wrong = self.input >= right << 8;
        self.output = self.output << 1 | u8::from(is_wrong) ^ guess.bit;
        if is_wrong {
            self.range -= right;
            self.input -= right << 8;
        } else {
            self.range = right;
        }
        while self.range <= 0x7f {
            guess.state = if is_wrong { after_wrong } else { after_right };
            self.range <<= 1;
            self.input <<= 1;
            self.bits -= 1;
            if self.bits == 0 {
                self.bits = 8;
                self.input += self.next_byte(rom);
            }
        }
        if is_wrong && share > HALF {
            guess.bit ^= 1;
        }
        self.guesses[set][place] = guess;
    }
}

impl Field for Guess {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.state, &mut self.bit]);
    }
}

impl Field for Unpacker {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.guesses,
            &mut self.planes,
            &mut self.address,
            &mut self.bits,
            &mut self.range,
            &mut self.input,
            &mut self.output,
            &mut self.pixels,
            &mut self.recent,
        ]);
    }
}
