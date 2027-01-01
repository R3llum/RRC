//! Arithmetic and registers. `wide` means 16 bits.

use super::Cpu;
use crate::bits::{low_byte, low_word};
use crate::decode::{Modify, flag};

const fn mask(wide: bool) -> u16 {
    if wide { 0xffff } else { 0x00ff }
}

const fn sign(wide: bool) -> u16 {
    if wide { 0x8000 } else { 0x0080 }
}

impl Cpu {
    fn set_nz(&mut self, value: u16, wide: bool) {
        self.put(flag::Z, value & mask(wide) == 0);
        self.put(flag::N, value & sign(wide) != 0);
    }

    pub(super) fn a_of(&self, wide: bool) -> u16 {
        self.a & mask(wide)
    }

    /// Writes the accumulator and the flags N and Z. A narrow write keeps the upper half.
    pub(super) fn set_a(&mut self, value: u16, wide: bool) {
        let mask = mask(wide);
        self.a = self.a & !mask | value & mask;
        self.set_nz(value, wide);
    }

    pub(super) fn set_x(&mut self, value: u16, wide: bool) {
        self.x = value & mask(wide);
        self.set_nz(value, wide);
    }

    pub(super) fn set_y(&mut self, value: u16, wide: bool) {
        self.y = value & mask(wide);
        self.set_nz(value, wide);
    }

    pub(super) fn set_d(&mut self, value: u16) {
        self.d = value;
        self.set_nz(value, true);
    }

    /// Writes the data bank and the flags N and Z.
    pub(super) fn set_db(&mut self, value: u8) {
        self.db = value;
        self.set_nz(u16::from(value), false);
    }

    /// The stack pointer stays in page 1 in emulation mode.
    pub(super) fn set_s(&mut self, value: u16) {
        self.s = if self.e { 0x0100 | value & 0xff } else { value };
    }

    pub(super) fn swap_a(&mut self) {
        self.a = self.a.swap_bytes();
        self.set_nz(self.a, false);
    }

    /// `XCE`: swaps the carry with emulation mode.
    pub(super) fn swap_mode(&mut self) {
        let emulation = self.has(flag::C);
        self.put(flag::C, self.e);
        self.e = emulation;
        self.set_status(self.p);
        self.set_s(self.s);
    }

    pub(super) fn compare(&mut self, register: u16, value: u16, wide: bool) {
        self.put(flag::C, register >= value);
        self.set_nz(register.wrapping_sub(value), wide);
    }

    /// `BIT`. With an immediate operand it changes Z alone.
    pub(super) fn test_bits(&mut self, value: u16, wide: bool, immediate: bool) {
        self.put(flag::Z, value & self.a_of(wide) == 0);
        if !immediate {
            self.put(flag::N, value & sign(wide) != 0);
            self.put(flag::V, value & sign(wide) >> 1 != 0);
        }
    }

    /// Any of the operations that read a value, change it and write it back.
    pub(super) fn modified(&mut self, op: Modify, value: u16, wide: bool) -> u16 {
        let carry = u16::from(self.has(flag::C));
        let result = match op {
            Modify::Asl => value << 1,
            Modify::Rol => value << 1 | carry,
            Modify::Lsr => value >> 1,
            Modify::Ror if wide => value >> 1 | carry << 15,
            Modify::Ror => value >> 1 | carry << 7,
            Modify::Inc => value.wrapping_add(1),
            Modify::Dec => value.wrapping_sub(1),
            Modify::Tsb => value | self.a_of(wide),
            Modify::Trb => value & !self.a_of(wide),
        } & mask(wide);
        match op {
            Modify::Asl | Modify::Rol => self.put(flag::C, value & sign(wide) != 0),
            Modify::Lsr | Modify::Ror => self.put(flag::C, value & 1 != 0),
            Modify::Inc | Modify::Dec => {}
            Modify::Tsb | Modify::Trb => {
                self.put(flag::Z, value & self.a_of(wide) == 0);
                return result;
            }
        }
        self.set_nz(result, wide);
        result
    }

    pub(super) fn add(&mut self, value: u16, wide: bool) {
        self.add_with(value, wide, decimal_after_add);
    }

    /// Subtracting is adding the complement. Only the decimal correction differs.
    pub(super) fn subtract(&mut self, value: u16, wide: bool) {
        self.add_with(!value & mask(wide), wide, decimal_after_subtract);
    }

    fn add_with(&mut self, value: u16, wide: bool, correct: fn(i32, u32) -> i32) {
        let a = self.a_of(wide);
        let carry = i32::from(self.has(flag::C));
        let last = if wide { 12 } else { 4 };
        let top = 0x10 << last;
        // `before` is the sum before the last digit is corrected. The hardware takes V from it.
        let (before, sum) = if self.has(flag::D) {
            let before = decimal_sum(a, value, carry, last, correct);
            (before, correct(before, last))
        } else {
            let sum = i32::from(a) + i32::from(value) + carry;
            (sum, sum)
        };
        let before = low_word(before.cast_unsigned());
        self.put(flag::V, !(a ^ value) & (a ^ before) & sign(wide) != 0);
        self.put(flag::C, sum >= top);
        self.set_a(low_word(sum.cast_unsigned()), wide);
    }
}

/// Adds digit by digit up to the one at bit `last`, which stays uncorrected.
fn decimal_sum(a: u16, value: u16, carry: i32, last: u32, correct: fn(i32, u32) -> i32) -> i32 {
    let digit = |number: u16, shift: u32| i32::from(number) & 0xf << shift;
    let mut sum = digit(a, 0) + digit(value, 0) + carry;
    for shift in (4..=last).step_by(4) {
        let below = correct(sum, shift - 4);
        let carry = i32::from(below >= 1 << shift);
        sum =
            digit(a, shift) + digit(value, shift) + (carry << shift) + (below & ((1 << shift) - 1));
    }
    sum
}

fn decimal_after_add(sum: i32, shift: u32) -> i32 {
    if sum >= 0xa << shift {
        sum + (6 << shift)
    } else {
        sum
    }
}

fn decimal_after_subtract(sum: i32, shift: u32) -> i32 {
    if sum < 0x10 << shift {
        sum - (6 << shift)
    } else {
        sum
    }
}

/// Both halves of a program counter offset from a branch operand.
pub fn branch_offset(operand: u16, long: bool) -> u16 {
    if long {
        operand
    } else {
        crate::bits::sign_extend(low_byte(operand))
    }
}
