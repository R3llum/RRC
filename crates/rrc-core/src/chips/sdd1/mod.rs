//! The S-DD1: finds its place in a ROM of up to 16 MB, and unpacks graphics during a DMA.
//!
//! Follows ares, `ares/sfc/coprocessor/sdd1/sdd1.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod unpack;

use crate::cart::mirror;
use crate::parallel;
use crate::recomp::key::BySpread;
use crate::state::{Field, State};
use std::collections::HashMap;
use unpack::unpack;

/// Which megabytes of the ROM are in the banks from `$C0` on, after power on.
const USUAL: [u8; 4] = [0, 1, 2, 3];
/// In the second and the last of them: the lower banks show their first megabyte twice.
const REPEATS: u8 = 0x80;
/// A larger ROM is one that a game cannot see at once, so it moves the ROM all the time.
pub const PLAIN: usize = 0x40_0000;
/// The most bytes in a DMA.
const LONGEST: usize = 0x1_0000;
/// The most bytes that are kept: more than a ROM of 4 MB holds. After that it begins again.
const MOST_KEPT: usize = 16 << 20;

/// Packed graphics that a game has used: the address, what the banks show there, and how many bytes come out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Packed {
    pub address: u32,
    pub megabytes: [u8; 4],
    pub length: usize,
}

impl Packed {
    /// A game cannot ask for more.
    #[must_use]
    pub const fn is_possible(&self) -> bool {
        self.address >> 22 == 3 && self.length > 0 && self.length <= LONGEST
    }

    fn place(&self) -> u64 {
        u64::from(u32::from_le_bytes(self.megabytes)) << 32 | u64::from(self.address)
    }

    fn unpack(&self, rom: &[u8], to: &mut [u8]) {
        let byte = |address: u32| {
            let megabyte = usize::from(self.megabytes[address as usize >> 20 & 3] & 0xf);
            rom[mirror(megabyte << 20 | address as usize & 0xf_ffff, rom.len())]
        };
        unpack(byte, self.address, to);
    }
}

/// What was unpacked before, by its place. Games load the same graphics again and again.
#[derive(Default)]
struct Kept {
    pieces: HashMap<u64, Box<[u8]>, BySpread>,
    size: usize,
    /// What the game has used and nobody has taken yet. Ends when there was no room once.
    new: Vec<Packed>,
    was_full: bool,
}

impl Kept {
    /// The first bytes of what is packed there, if so many are known.
    fn find(&self, place: u64, length: usize) -> Option<&[u8]> {
        self.pieces.get(&place)?.get(..length)
    }

    fn has_room(&self, length: usize) -> bool {
        self.size + length <= MOST_KEPT
    }

    fn add(&mut self, place: u64, bytes: &[u8]) {
        if !self.has_room(bytes.len()) {
            self.pieces.clear();
            (self.size, self.was_full) = (0, true);
        }
        self.size += bytes.len();
        if let Some(shorter) = self.pieces.insert(place, bytes.into()) {
            self.size -= shorter.len();
        }
    }
}

pub struct Sdd1 {
    /// `$4800` and `$4801`: the DMA channels that unpack need a bit in both.
    channels: [u8; 2],
    /// `$4804` to `$4807`
    megabytes: [u8; 4],
    moved: bool,
    /// What the DMA that is running gives.
    pub unpacked: Box<[u8; LONGEST]>,
    kept: Kept,
}

impl Default for Sdd1 {
    fn default() -> Self {
        Self {
            channels: [0; 2],
            megabytes: USUAL,
            moved: false,
            unpacked: Box::new([0; LONGEST]),
            kept: Kept::default(),
        }
    }
}

impl Sdd1 {
    #[must_use]
    pub fn read(&self, register: u32, open_bus: u8) -> u8 {
        match register {
            0 | 1 => self.channels[register as usize],
            4..=7 => self.megabytes[register as usize - 4],
            _ => open_bus,
        }
    }

    pub fn write(&mut self, register: u32, value: u8) {
        match register {
            0 | 1 => self.channels[register as usize] = value,
            4..=7 => {
                self.megabytes[register as usize - 4] = value & 0x8f;
                self.moved = true;
            }
            _ => {}
        }
    }

    /// Whether the ROM has moved since the last call.
    pub const fn take_moved(&mut self) -> bool {
        std::mem::replace(&mut self.moved, false)
    }

    /// Whether the ROM is where compiled code expects it, for a ROM of this size.
    #[must_use]
    pub fn has_usual_rom(&self, size: usize) -> bool {
        if size > PLAIN {
            // No code comes from the other banks. See `Cart::may_change`.
            self.megabytes[0] == USUAL[0] && (self.megabytes[1] | self.megabytes[3]) & REPEATS == 0
        } else {
            self.megabytes == USUAL
        }
    }

    /// Where a bank finds the ROM.
    #[must_use]
    pub const fn rom_offset(&self, bank: usize, low: usize) -> Option<usize> {
        if bank >= 0xc0 {
            let megabyte = self.megabytes[bank >> 4 & 3] as usize & 0xf;
            return Some(megabyte << 20 | (bank & 0xf) << 16 | low);
        }
        if bank & 0x40 != 0 || low < 0x8000 {
            return None;
        }
        let repeats = self.megabytes[if bank < 0x80 { 1 } else { 3 }] & REPEATS != 0;
        let bank = bank & if repeats { 0x1f } else { 0x3f };
        Some(bank << 15 | low & 0x7fff)
    }

    /// Unpacks what a DMA reads from a fixed address, if a game has asked for it. That happens once for
    /// each time that it asks.
    pub fn unpack(&mut self, rom: &[u8], channel: usize, address: u32, length: usize) -> bool {
        let asked = self.channels[0] & self.channels[1] & 1 << channel != 0;
        if !asked || address < 0xc0_0000 {
            return false;
        }
        self.channels[1] &= !(1 << channel);
        let packed = Packed {
            address,
            megabytes: self.megabytes,
            length,
        };
        let to = &mut self.unpacked[..length];
        if let Some(bytes) = self.kept.find(packed.place(), length) {
            to.copy_from_slice(bytes);
            return true;
        }
        packed.unpack(rom, to);
        self.kept.add(packed.place(), to);
        if !self.kept.was_full {
            self.kept.new.push(packed);
        }
        true
    }

    /// Unpacks before a game asks for it.
    pub fn unpack_early(&mut self, rom: &[u8], all: &[Packed]) {
        let pieces = parallel::map(all, |packed| {
            let mut bytes = vec![0; packed.length];
            packed.unpack(rom, &mut bytes);
            bytes
        });
        for (packed, bytes) in all.iter().zip(pieces) {
            if self.kept.has_room(bytes.len()) {
                self.kept.add(packed.place(), &bytes);
            }
        }
    }

    /// What was unpacked while the game ran, once each.
    pub fn take_new(&mut self) -> Vec<Packed> {
        std::mem::take(&mut self.kept.new)
    }
}

impl Field for Sdd1 {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.channels, &mut self.megabytes]);
        self.moved |= state.is_loading();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks for a few places again and again, with other lengths and other parts of the ROM in the banks. All
    /// answers are right.
    fn play(chip: &mut Sdd1, rom: &[u8]) {
        let mut next = random();
        for round in 0..2000 {
            let packed = Packed {
                address: 0xcf_fff0 + next() % 8,
                megabytes: [next() % 2, next() % 2, 2, 3].map(|number| number.to_le_bytes()[0]),
                length: 1 + next() as usize % 0x300,
            };
            (chip.megabytes, chip.channels) = (packed.megabytes, [1; 2]);
            assert!(chip.unpack(rom, 0, packed.address, packed.length));
            let mut expected = vec![0; packed.length];
            packed.unpack(rom, &mut expected);
            assert!(chip.unpacked[..packed.length] == expected, "round {round}");
        }
    }

    fn random() -> impl FnMut() -> u32 {
        let mut last = 1_u32;
        move || {
            last = last.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            last >> 16
        }
    }

    #[test]
    fn what_was_unpacked_before_is_the_same_again() {
        let mut next = random();
        let rom: Vec<u8> = (0..PLAIN).map(|_| next().to_le_bytes()[0]).collect();
        let mut chip = Sdd1::default();
        play(&mut chip, &rom);
        // 8 addresses with 4 choices of banks, some of them longer the next time.
        let new = chip.take_new();
        assert!((32..400).contains(&new.len()), "{}", new.len());
        assert_eq!(chip.kept.pieces.len(), 32);
        // A chip that got all of it before the game starts has nothing left to unpack.
        let mut chip = Sdd1::default();
        chip.unpack_early(&rom, &new);
        play(&mut chip, &rom);
        assert_eq!(chip.take_new(), []);
    }

    #[test]
    fn it_does_not_keep_more_than_there_is_room_for() {
        let mut kept = Kept::default();
        let bytes = [7; LONGEST];
        for place in 0..1000 {
            kept.add(place, &bytes[..1000]);
            kept.add(place, &bytes);
            let sum: usize = kept.pieces.values().map(|piece| piece.len()).sum();
            assert_eq!(kept.size, sum);
            assert!(sum <= MOST_KEPT);
            assert_eq!(kept.find(place, LONGEST), Some(&bytes[..]));
        }
        assert!(kept.was_full);
    }
}
