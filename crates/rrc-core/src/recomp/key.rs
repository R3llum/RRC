//! What a piece of compiled code is for: a place, and the mode it was compiled for.

use crate::bits::{long, low_byte, low_word};
use crate::bus::memory::Frame;
use crate::cache::table::{INDEX_BITS, SPREAD};
use crate::decode::flag;
use crate::interp::Cpu;
use std::hash::{BuildHasherDefault, Hasher};

/// Everything outside the code itself that decides what it does. Section 5.2 of DESIGN.md.
///
/// The direct page register is in bits 0 to 15, the data bank in bits 16 to 23, and the flags follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mode(pub u32);

pub const DB_SHIFT: u32 = 16;
/// The flags M, X and D of the status, shifted by this, are the bits below.
pub const M: u32 = 1 << 24;
pub const X: u32 = 1 << 25;
pub const DECIMAL: u32 = 1 << 26;
pub const FAST_ROM: u32 = 1 << 27;

/// Mode bits and the status bits they stand for.
pub const FLAGS: [(u32, u8); 3] = [(M, flag::M), (X, flag::X), (DECIMAL, flag::D)];

impl Mode {
    #[must_use]
    pub fn of(cpu: &Cpu, fast_rom: bool) -> Self {
        let registers = u32::from(cpu.d) | u32::from(cpu.db) << DB_SHIFT;
        let mode = Self(registers | if fast_rom { FAST_ROM } else { 0 });
        FLAGS
            .iter()
            .fold(mode, |mode, &(bit, flag)| mode.with(bit, cpu.has(flag)))
    }

    #[must_use]
    pub const fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    #[must_use]
    pub const fn with(self, bit: u32, on: bool) -> Self {
        Self(if on { self.0 | bit } else { self.0 & !bit })
    }

    #[must_use]
    pub const fn d(self) -> u16 {
        low_word(self.0)
    }

    #[must_use]
    pub const fn db(self) -> u8 {
        low_byte(low_word(self.0 >> DB_SHIFT))
    }

    #[must_use]
    pub const fn with_d(self, value: u16) -> Self {
        Self(self.0 & !0xffff | value as u32)
    }

    #[must_use]
    pub const fn with_db(self, value: u8) -> Self {
        Self(self.0 & !(0xff << DB_SHIFT) | (value as u32) << DB_SHIFT)
    }

    /// The bits of the status that the mode decides.
    #[must_use]
    pub fn status(self) -> u8 {
        let set = FLAGS.iter().filter(|&&(bit, _)| self.has(bit));
        set.fold(0, |status, &(_, flag)| status | flag)
    }

    /// The mode after the bits `flags` of the status were set or cleared.
    #[must_use]
    pub fn with_status(self, flags: u8, on: bool) -> Self {
        let changed = FLAGS.iter().filter(|&&(_, flag)| flags & flag != 0);
        changed.fold(self, |mode, &(bit, _)| mode.with(bit, on))
    }
}

/// For tables of keys that are searched while a game runs. The usual way to spread keys withstands attacks, and
/// takes longer.
#[derive(Default)]
pub struct Spread(u64);
pub type BySpread = BuildHasherDefault<Spread>;

impl Hasher for Spread {
    fn finish(&self) -> u64 {
        // The table looks at the lowest bits first, and the highest ones are the best.
        self.0.rotate_left(INDEX_BITS)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(byte.into());
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(SPREAD);
    }
}

/// A place and a mode: the place in bits 0 to 23, the mode above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(pub u64);

/// Compiled code hands on one 64-bit status: the flags N, V, Z and C in their places in the low byte,
/// then the key, then the count of instructions since the last boundary.
pub const KEY_SHIFT: u32 = 8;
pub const COUNT_SHIFT: u32 = 60;
/// Where the mode is in a key.
pub const MODE_SHIFT: u32 = 24;
/// The flags that the status carries.
pub const CARRIED: u8 = flag::N | flag::V | flag::Z | flag::C;

/// This bit of the status, which carries no flag, says that another pass of a loop begins that only waits.
pub const AGAIN: u64 = flag::I as u64;

/// A key with this bit is for the SPC700. Then only the lower 17 bits are used besides: the place,
/// and above it whether the direct page is at `$0100`.
const SOUND: u64 = 1 << 52;
/// A key with this bit is for the Super FX. It has its own bits of the mode.
const CHIP: u64 = 1 << 53;
/// A key with this bit is for the SA-1. The rest is as for the main CPU. Its compiled code does not have
/// the bit.
const SA1: u64 = 1 << 54;

impl Key {
    #[must_use]
    pub const fn of_sound(pc: u16, high_page: bool) -> Self {
        Self(SOUND | (high_page as u64) << 16 | pc as u64)
    }

    #[must_use]
    pub const fn is_sound(self) -> bool {
        self.0 & SOUND != 0
    }

    #[must_use]
    pub const fn of_chip(bank: u8, pc: u16, mode: Mode) -> Self {
        Self(CHIP | Self::new(bank, pc, mode).0)
    }

    /// For a chip in the cartridge.
    #[must_use]
    pub const fn is_chip(self) -> bool {
        self.0 & (CHIP | SA1) != 0
    }

    #[must_use]
    pub const fn for_sa1(self) -> Self {
        Self(self.0 | SA1)
    }

    #[must_use]
    pub const fn is_sa1(self) -> bool {
        self.0 & SA1 != 0
    }

    /// The key as compiled code of the SA-1 has it.
    #[must_use]
    pub const fn inside_sa1(self) -> Self {
        Self(self.0 & !SA1)
    }

    #[must_use]
    pub const fn new(bank: u8, pc: u16, mode: Mode) -> Self {
        Self(long(bank, pc) as u64 | (mode.0 as u64) << MODE_SHIFT)
    }

    #[must_use]
    pub fn of(cpu: &Cpu, fast_rom: bool) -> Self {
        Self::new(cpu.pb, cpu.pc, Mode::of(cpu, fast_rom))
    }

    #[must_use]
    pub const fn mode(self) -> Mode {
        Mode(low_long(self.0 >> MODE_SHIFT) & 0x0fff_ffff)
    }

    #[must_use]
    pub const fn address(self) -> u32 {
        low_long(self.0) & 0xff_ffff
    }

    #[must_use]
    pub const fn pc(self) -> u16 {
        low_word(self.address())
    }

    #[must_use]
    pub const fn bank(self) -> u8 {
        crate::bits::bank_byte(self.address())
    }

    /// Another place in the same bank.
    #[must_use]
    pub const fn at(self, pc: u16, mode: Mode) -> Self {
        Self::new(self.bank(), pc, mode)
    }

    /// The key and the count as they are in the status.
    #[must_use]
    pub const fn status(self, count: u8) -> u64 {
        self.0 << KEY_SHIFT | (count as u64) << COUNT_SHIFT
    }
}

pub const fn low_long(value: u64) -> u32 {
    #[allow(clippy::cast_possible_truncation, reason = "the name says so")]
    let low = value as u32;
    low
}

impl Cpu {
    /// Hands the registers to compiled code.
    pub fn enter(&self, frame: &mut Frame, key: Key, left: i32) {
        frame.left = left;
        frame.a = self.a.into();
        frame.x = self.x.into();
        frame.y = self.y.into();
        frame.s = self.s.into();
        frame.masked = (self.p & flag::I).into();
        frame.status = key.status(0) | u64::from(self.p & CARRIED);
    }

    /// Whether compiled code has just stopped for another pass of a loop that only waits.
    #[must_use]
    pub const fn waits_again(frame: &Frame) -> bool {
        frame.status & AGAIN != 0
    }

    /// Takes the registers back, with the clocks left and the instructions since the last boundary.
    pub fn leave(&mut self, frame: &Frame) -> (i32, u32) {
        self.a = low_word(frame.a);
        self.x = low_word(frame.x);
        self.y = low_word(frame.y);
        self.s = low_word(frame.s);
        let key = Key(frame.status >> KEY_SHIFT & ((1 << (COUNT_SHIFT - KEY_SHIFT)) - 1));
        let mode = key.mode();
        self.pc = key.pc();
        self.pb = key.bank();
        self.d = mode.d();
        self.db = mode.db();
        let flags = low_byte(low_word(low_long(frame.status))) & CARRIED;
        self.p = self.p & flag::I | mode.status() | flags;
        (frame.left, low_long(frame.status >> COUNT_SHIFT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_carries_everything_that_is_not_in_a_register() {
        let cpu = Cpu {
            pc: 0x8123,
            pb: 0x9f,
            db: 0x7e,
            d: 0x1f00,
            p: flag::N | flag::C | flag::I | flag::M | flag::D,
            e: false,
            a: 0x1234,
            ..Cpu::default()
        };
        let key = Key::of(&cpu, true);
        assert_eq!((key.address(), key.mode().has(FAST_ROM)), (0x9f_8123, true));
        let mut back = Cpu {
            p: flag::I | flag::X | flag::Z,
            e: false,
            ..Cpu::default()
        };
        let mut frame = Frame::default();
        cpu.enter(&mut frame, key, 7);
        frame.status |= 5 << COUNT_SHIFT;
        assert_eq!(back.leave(&frame), (7, 5));
        assert_eq!(back, cpu);
    }
}
