//! Arithmetic and flags of the SPC700.
//!
//! Follows ares, `ares/component/processor/spc700/algorithms.cpp` and `instructions.cpp` at
//! e4500a5. Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::decode::{Alu, Change, Word, flag};
use super::spc::Spc;
use crate::bits::{byte, high_byte, low_byte, word};

impl Spc {
    pub(super) const fn has(&self, flags: u8) -> bool {
        self.p & flags != 0
    }

    pub(super) const fn put(&mut self, flags: u8, on: bool) {
        self.p = if on { self.p | flags } else { self.p & !flags };
    }

    pub(super) const fn set_nz(&mut self, value: u8) {
        self.put(flag::Z, value == 0);
        self.put(flag::N, value & 0x80 != 0);
    }

    pub(super) const fn ya(&self) -> u16 {
        word(self.a, self.y)
    }

    const fn set_ya(&mut self, value: u16) {
        (self.a, self.y) = (low_byte(value), high_byte(value));
        self.put(flag::Z, value == 0);
        self.put(flag::N, value & 0x8000 != 0);
    }

    fn add(&mut self, one: u8, two: u8) -> u8 {
        let sum = u16::from(one) + u16::from(two) + u16::from(self.has(flag::C));
        let result = low_byte(sum);
        self.put(flag::C, sum > 0xff);
        self.put(flag::H, (one ^ two ^ result) & 0x10 != 0);
        self.put(flag::V, !(one ^ two) & (one ^ result) & 0x80 != 0);
        self.set_nz(result);
        result
    }

    /// Gives the result, which `Cmp` leaves equal to the first value.
    pub(super) fn combine(&mut self, alu: Alu, one: u8, two: u8) -> u8 {
        let result = match alu {
            Alu::Adc => return self.add(one, two),
            Alu::Sbc => return self.add(one, !two),
            Alu::Cmp => {
                self.put(flag::C, one >= two);
                self.set_nz(one.wrapping_sub(two));
                return one;
            }
            Alu::Or => one | two,
            Alu::And => one & two,
            Alu::Eor => one ^ two,
            Alu::Load => two,
        };
        self.set_nz(result);
        result
    }

    pub(super) fn change(&mut self, change: Change, value: u8) -> u8 {
        let carry = u8::from(self.has(flag::C));
        let result = match change {
            Change::Asl => value << 1,
            Change::Rol => value << 1 | carry,
            Change::Lsr => value >> 1,
            Change::Ror => value >> 1 | carry << 7,
            Change::Dec => value.wrapping_sub(1),
            Change::Inc => value.wrapping_add(1),
        };
        match change {
            Change::Asl | Change::Rol => self.put(flag::C, value & 0x80 != 0),
            Change::Lsr | Change::Ror => self.put(flag::C, value & 0x01 != 0),
            Change::Dec | Change::Inc => {}
        }
        self.set_nz(result);
        result
    }

    /// Combines YA with a word of memory. `Store`, `Inc` and `Dec` do not come here.
    pub(super) fn combine_word(&mut self, operation: Word, value: u16) {
        let ya = self.ya();
        match operation {
            Word::Load => self.set_ya(value),
            Word::Cmp => {
                let result = ya.wrapping_sub(value);
                self.put(flag::C, ya >= value);
                self.put(flag::Z, result == 0);
                self.put(flag::N, result & 0x8000 != 0);
            }
            Word::Add | Word::Sub => {
                let subtract = operation == Word::Sub;
                let value = if subtract { !value } else { value };
                self.put(flag::C, subtract);
                self.a = self.add(low_byte(ya), low_byte(value));
                self.y = self.add(high_byte(ya), high_byte(value));
                self.put(flag::Z, self.ya() == 0);
            }
            Word::Store | Word::Inc | Word::Dec => {}
        }
    }

    pub(super) fn multiply(&mut self) {
        let product = u16::from(self.y) * u16::from(self.a);
        (self.a, self.y) = (low_byte(product), high_byte(product));
        self.set_nz(self.y);
    }

    /// Divides YA by X. When the result needs more than 9 bits, it is wrong in a known way.
    pub(super) fn divide(&mut self) {
        let (ya, x) = (u32::from(self.ya()), u32::from(self.x));
        self.put(flag::H, self.y & 15 >= self.x & 15);
        self.put(flag::V, self.y >= self.x);
        let (quotient, rest) = if u32::from(self.y) < x << 1 {
            (ya / x, ya % x)
        } else {
            let above = ya - (x << 9);
            let divisor = 256 - x;
            (255u32.wrapping_sub(above / divisor), x + above % divisor)
        };
        (self.a, self.y) = (byte(quotient, 0), byte(rest, 0));
        self.set_nz(self.a);
    }

    pub(super) fn adjust_after_add(&mut self) {
        if self.has(flag::C) || self.a > 0x99 {
            self.a = self.a.wrapping_add(0x60);
            self.put(flag::C, true);
        }
        if self.has(flag::H) || self.a & 15 > 9 {
            self.a = self.a.wrapping_add(0x06);
        }
        self.set_nz(self.a);
    }

    pub(super) fn adjust_after_subtract(&mut self) {
        if !self.has(flag::C) || self.a > 0x99 {
            self.a = self.a.wrapping_sub(0x60);
            self.put(flag::C, false);
        }
        if !self.has(flag::H) || self.a & 15 > 9 {
            self.a = self.a.wrapping_sub(0x06);
        }
        self.set_nz(self.a);
    }
}
