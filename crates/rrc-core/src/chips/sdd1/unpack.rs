//! Unpacks the graphics that the S-DD1 stores: each bit is guessed from the pixels around it, and
//! runs of right guesses are stored as Golomb codes.
//!
//! Follows ares, `ares/sfc/coprocessor/sdd1/decompressor.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC). Andreas Naive worked out the format.

use crate::bits::{byte, low_word};

/// How certain a guess is: the length of its runs as a power of two, the next state after a full run
/// of right guesses, and the next after a wrong one.
const STATES: [(u8, u8, u8); 33] = [
    (0, 25, 25),
    (0, 2, 1),
    (0, 3, 1),
    (0, 4, 2),
    (0, 5, 3),
    (1, 6, 4),
    (1, 7, 5),
    (1, 8, 6),
    (1, 9, 7),
    (2, 10, 8),
    (2, 11, 9),
    (2, 12, 10),
    (2, 13, 11),
    (3, 14, 12),
    (3, 15, 13),
    (3, 16, 14),
    (3, 17, 15),
    (4, 18, 16),
    (4, 19, 17),
    (5, 20, 18),
    (5, 21, 19),
    (6, 22, 20),
    (6, 23, 21),
    (7, 24, 22),
    (7, 24, 23),
    (0, 26, 1),
    (1, 27, 2),
    (2, 28, 4),
    (3, 29, 8),
    (4, 30, 12),
    (5, 31, 16),
    (6, 32, 18),
    (7, 24, 22),
];
/// The bits before this one in its plane that make the guess: some from the line above, and some
/// just before it. Bits 4 and 5 of the first byte choose the pair.
const NEIGHBORS: [(u16, u16); 4] = [(0x1c0, 1), (0x180, 1), (0x0c0, 1), (0x180, 3)];

/// The compressed bits. `rom` gives a byte of the ROM.
struct Input<Rom> {
    rom: Rom,
    /// The next byte to read.
    address: u32,
    /// The next bits, the first one in the highest place, and how many are there.
    bits: u32,
    count: u32,
}

impl<Rom: Fn(u32) -> u8> Input<Rom> {
    /// Two for each guess of a run that is right, and one if a wrong one follows. There are at most 8 bits in it.
    #[inline]
    fn run(&mut self, length: u8) -> u32 {
        if self.count < 8 {
            self.bits |= u32::from((self.rom)(self.address)) << (24 - self.count);
            self.address += 1;
            self.count += 8;
        }
        let bits = self.bits;
        let is_whole = bits >> 31 == 0;
        // Half of the runs are whole, and no processor guesses which: so there is no branch.
        let whole = 0_u32.wrapping_sub(u32::from(is_whole));
        let used = 1 + (u32::from(length) & !whole);
        self.bits <<= used;
        self.count -= used;
        // The rest is stored backwards and inverted.
        let rest = (!(bits << 1).reverse_bits() | whole) & ((1 << length) - 1);
        2 * rest + 1 + u32::from(is_whole)
    }
}

/// What is known about one kind of place in the picture, a byte for each: the guessed bit, the length of the state, and
/// what comes after a run of right guesses and after a wrong one, as places in `GUESSES`.
#[derive(Clone, Copy)]
struct Guess(u32);

/// For each state, that with a guess of 0 and that with 1. The rest is not used, but needs no check.
static GUESSES: [Guess; 128] = {
    let mut guesses = [Guess(0); 128];
    let mut at = 0;
    while at < 2 * STATES.len() {
        let bit = (at % 2 != 0) as u8;
        let (length, after_run, after_wrong) = STATES[at / 2];
        // Only the first two states change their mind.
        let other = bit ^ (at / 2 < 2) as u8;
        guesses[at] = Guess(u32::from_le_bytes([
            bit,
            length,
            2 * after_run + bit,
            2 * after_wrong + other,
        ]));
        at += 1;
    }
    guesses
};

impl Guess {
    const fn bit(self) -> u16 {
        low_word(self.0 & 1)
    }

    const fn length(self) -> u8 {
        byte(self.0, 1) & 7
    }

    fn after(self, is_wrong: bool) -> Self {
        GUESSES[usize::from(byte(self.0, 2 + u32::from(is_wrong)) & 0x7f)]
    }
}

struct Unpacker<Rom> {
    input: Input<Rom>,
    /// What is left of the run that is being used, for each length. See `Input::run`.
    runs: [u32; 8],
    /// The upper half is for the planes with an odd number.
    guesses: [Guess; 32],
    /// The last bits of the planes, two in each: the first plane in the lower half.
    planes: [u64; 4],
    /// As in `NEIGHBORS`, for both halves.
    neighbors: (u64, u64),
}

/// The bits that stay when the two planes in one number have moved up.
const LAST_BITS: u64 = 0xffff * BOTH;
/// To have a number in both halves.
const BOTH: u64 = 1 << 32 | 1;

impl<Rom: Fn(u32) -> u8> Unpacker<Rom> {
    /// The next bit of a plane. `guess` is the one at `place`.
    #[inline]
    fn bit(&mut self, guess: Guess, place: usize) -> u16 {
        let run = &mut self.runs[usize::from(guess.length())];
        // Nine of ten bits are in the middle of a run.
        if *run > 2 {
            *run -= 2;
            return guess.bit();
        }
        self.end_run(guess, place)
    }

    /// The same when a run ends with this bit or before it.
    #[inline(never)]
    fn end_run(&mut self, guess: Guess, place: usize) -> u16 {
        let run = &mut self.runs[usize::from(guess.length())];
        if *run == 0 {
            *run = self.input.run(guess.length());
        }
        if *run > 2 {
            *run -= 2;
            return guess.bit();
        }
        let is_wrong = *run == 1;
        *run = 0;
        self.guesses[place & 0x1f] = guess.after(is_wrong);
        guess.bit() ^ u16::from(is_wrong)
    }

    /// The next bits of two planes, after `before`. They have no guess in common, so both can be looked up at once.
    #[inline]
    fn both(&mut self, (above, left): (u64, u64), before: u64) -> u64 {
        let places = (before & above) >> 5 | before & left;
        let places = [places, places >> 32 | 0x10].map(|place| (place & 0x1f) as usize);
        let guesses = places.map(|place| self.guesses[place]);
        let first = self.bit(guesses[0], places[0]);
        let second = self.bit(guesses[1], places[1]);
        before << 1 | u64::from(first) | u64::from(second) << 32
    }

    /// Eight pixels of two planes.
    fn row(&mut self, pair: usize) -> [u8; 2] {
        // Taken out of the loop, so that they stay in registers.
        let neighbors = self.neighbors;
        let bits = (0..8).fold(self.planes[pair], |bits, _| self.both(neighbors, bits));
        self.planes[pair] = bits & LAST_BITS;
        [bits.to_le_bytes()[0], bits.to_le_bytes()[4]]
    }

    /// A pixel of eight planes.
    fn pixel(&mut self) -> u8 {
        (0..4).fold(0, |pixel, pair| {
            let bits = self.both(self.neighbors, self.planes[pair]);
            self.planes[pair] = bits & LAST_BITS;
            pixel | (bits.to_le_bytes()[0] & 1 | (bits.to_le_bytes()[4] & 1) << 1) << (2 * pair)
        })
    }
}

/// Fills `to` with what is packed at `address`.
pub fn unpack(rom: impl Fn(u32) -> u8, address: u32, to: &mut [u8]) {
    let first = rom(address);
    let (above, left) = NEIGHBORS[usize::from(first >> 4 & 3)];
    let mut unpacker = Unpacker {
        input: Input {
            rom,
            address: address + 1,
            bits: u32::from(first) << 28,
            count: 4,
        },
        runs: [0; 8],
        guesses: [GUESSES[0]; 32],
        planes: [0; 4],
        neighbors: (u64::from(above) * BOTH, u64::from(left) * BOTH),
    };
    // Tiles have 2, 8 or 4 planes, and each pair of planes takes 8 rows.
    let pairs = match first >> 6 {
        0 => 1,
        1 => 4,
        2 => 2,
        _ => return to.fill_with(|| unpacker.pixel()),
    };
    for (index, bytes) in to.chunks_mut(2).enumerate() {
        let row = unpacker.row(index / 8 % pairs);
        bytes.copy_from_slice(&row[..bytes.len()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_does_the_same_as_the_plain_version() {
        let mut random = 1_u32;
        let mut next = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            random >> 16
        };
        for round in 0_u32..400 {
            // A 0 is a whole run of right guesses, so with few other bits the runs become long.
            let few = round / 4 % 4;
            let mut bytes: Vec<u8> = (0..0x1000)
                .map(|_| (0..few).fold(next(), |bits, _| bits & next()).to_le_bytes()[0])
                .collect();
            // The first half byte tells the kind of the tiles, and the neighbors.
            bytes[3] = bytes[3] & 0x0f | next().to_le_bytes()[0] & 0xf0;
            let rom = |address: u32| bytes[address as usize % bytes.len()];
            let length = 1 + next() as usize % 0x1000;
            let (mut fast, mut slow) = (vec![0; length], vec![0; length]);
            unpack(rom, 3, &mut fast);
            plain::unpack(rom, 3, &mut slow);
            assert!(fast == slow, "round {round}");
        }
    }
}

/// The unpacker as ares has it, a bit at a time. The reference for the fast one.
#[cfg(test)]
mod plain {
    use super::{NEIGHBORS, STATES};

    /// The compressed bits. `rom` gives a byte of the ROM.
    struct Input<Rom> {
        rom: Rom,
        address: u32,
        /// The bits of the byte at `address` that are used up.
        used: u32,
    }

    impl<Rom: Fn(u32) -> u8> Input<Rom> {
        /// Up to 8 bits, the first one in the highest place.
        fn take(&mut self, count: u32) -> u32 {
            let pair = [(self.rom)(self.address), (self.rom)(self.address + 1)];
            let bits = u32::from(u16::from_be_bytes(pair)) << self.used & 0xffff;
            self.used += count;
            self.address += self.used / 8;
            self.used %= 8;
            bits >> (16 - count)
        }

        /// A run of right guesses, and whether a wrong one follows.
        fn run(&mut self, length: u8) -> Run {
            let length = u32::from(length);
            if self.take(1) == 0 {
                return Run {
                    right: 1 << length,
                    wrong: false,
                };
            }
            // The rest is stored backwards and inverted.
            let rest = !self.take(length).reverse_bits();
            Run {
                right: rest.unbounded_shr(32 - length),
                wrong: true,
            }
        }
    }

    #[derive(Clone, Copy, Default)]
    struct Run {
        right: u32,
        wrong: bool,
    }

    /// What is known about one kind of place in the picture.
    #[derive(Clone, Copy, Default)]
    struct Guess {
        state: u8,
        bit: u16,
    }

    struct Unpacker<Rom> {
        input: Input<Rom>,
        /// The run that is being used, for each length.
        runs: [Run; 8],
        guesses: [Guess; 32],
        /// The last bits of each plane.
        planes: [u16; 8],
        neighbors: (u16, u16),
    }

    impl<Rom: Fn(u32) -> u8> Unpacker<Rom> {
        /// The next bit of a plane.
        fn bit(&mut self, plane: usize) -> u16 {
            let before = self.planes[plane];
            let (above, left) = self.neighbors;
            let place = usize::from((before & above) >> 5 | before & left) | (plane & 1) << 4;
            let guess = &mut self.guesses[place];
            let (length, after_run, after_wrong) = STATES[usize::from(guess.state)];
            let run = &mut self.runs[usize::from(length)];
            if run.right == 0 && !run.wrong {
                *run = self.input.run(length);
            }
            let mut bit = guess.bit;
            if run.right > 0 {
                run.right -= 1;
                if run.right == 0 && !run.wrong {
                    guess.state = after_run;
                }
            } else {
                run.wrong = false;
                bit ^= 1;
                if guess.state < 2 {
                    guess.bit ^= 1;
                }
                guess.state = after_wrong;
            }
            self.planes[plane] = before << 1 | bit;
            bit
        }

        /// Eight pixels of two planes.
        fn row(&mut self, plane: usize) -> [u8; 2] {
            let mut row = [0; 2];
            for _ in 0..8 {
                for (offset, byte) in row.iter_mut().enumerate() {
                    *byte = *byte << 1 | u8::from(self.bit(plane + offset) != 0);
                }
            }
            row
        }

        /// A pixel of eight planes.
        fn pixel(&mut self) -> u8 {
            (0..8).fold(0, |pixel, plane| {
                pixel | u8::from(self.bit(plane) != 0) << plane
            })
        }
    }

    /// Fills `to` with what is packed at `address`.
    pub fn unpack(rom: impl Fn(u32) -> u8, address: u32, to: &mut [u8]) {
        let first = rom(address);
        let mut unpacker = Unpacker {
            input: Input {
                rom,
                address,
                used: 4,
            },
            runs: [Run::default(); 8],
            guesses: [Guess::default(); 32],
            planes: [0; 8],
            neighbors: NEIGHBORS[usize::from(first >> 4 & 3)],
        };
        // Tiles have 2, 8 or 4 planes, and each pair of planes takes 8 rows.
        let pairs = match first >> 6 {
            0 => 1,
            1 => 4,
            2 => 2,
            _ => return to.fill_with(|| unpacker.pixel()),
        };
        for (index, bytes) in to.chunks_mut(2).enumerate() {
            let row = unpacker.row(index / 8 % pairs * 2);
            bytes.copy_from_slice(&row[..bytes.len()]);
        }
    }
}
