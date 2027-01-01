//! Arithmetic, as in `apu::alu`.

use super::super::decode::{Alu, Bit, Change, Mode, Pair, Reg as Register, Word};
use super::emit::{Emitter, Reg};
use crate::bits::{high_byte, low_byte};
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};

impl Emitter<'_> {
    pub fn combine_reg(&mut self, alu: Alu, reg: Register, value: Value) {
        let before = self.register(reg);
        let result = self.combine(alu, before, value);
        if alu != Alu::Cmp {
            self.set_register(reg, result);
        }
    }

    /// Combines two bytes and sets the flags.
    fn combine(&mut self, alu: Alu, one: Value, two: Value) -> Value {
        let result = match alu {
            Alu::Adc => return self.add(one, two),
            Alu::Sbc => {
                let two = self.b.ins().bxor_imm_u(two, 0xff);
                return self.add(one, two);
            }
            Alu::Cmp => {
                let carry = self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, one, two);
                let carry = self.widen(carry, types::I32);
                self.set(Reg::C, carry);
                let difference = self.b.ins().isub(one, two);
                self.and(difference, 0xff)
            }
            Alu::Or => self.b.ins().bor(one, two),
            Alu::And => self.b.ins().band(one, two),
            Alu::Eor => self.b.ins().bxor(one, two),
            Alu::Load => two,
        };
        self.set(Reg::Result, result);
        result
    }

    fn add(&mut self, one: Value, two: Value) -> Value {
        let carry = self.get(Reg::C);
        let sum = self.sum(one, two);
        let sum = self.sum(sum, carry);
        let carry = self.right(sum, 8);
        self.set(Reg::C, carry);
        let from_one = self.b.ins().bxor(one, sum);
        let from_two = self.b.ins().bxor(two, sum);
        // It overflows when both have the same sign and the sum has the other one.
        let overflow = self.b.ins().band(from_one, from_two);
        self.set(Reg::V, overflow);
        let half = self.b.ins().bxor(from_one, two);
        self.set(Reg::H, half);
        let result = self.and(sum, 0xff);
        self.set(Reg::Result, result);
        result
    }

    pub fn combine_pair(&mut self, alu: Alu, pair: Pair, operand: u16) {
        let (first, second) = (low_byte(operand), high_byte(operand));
        let to = match pair {
            Pair::DirectDirect | Pair::DirectImmediate => self.spot(Mode::Direct, second.into()),
            Pair::AtXAtY => self.spot(Mode::AtX, 0),
        };
        let value = match pair {
            Pair::DirectDirect => self.load(Mode::Direct, first.into()),
            Pair::DirectImmediate => self.number(first.into()),
            Pair::AtXAtY => self.load(Mode::DirectY, 0),
        };
        if alu == Alu::Load {
            return self.put(to, value);
        }
        let target = self.byte(to);
        let result = self.combine(alu, target, value);
        if alu != Alu::Cmp {
            self.put(to, result);
        }
    }

    pub fn change(&mut self, change: Change, value: Value) -> Value {
        let carry = self.get(Reg::C);
        let result = match change {
            Change::Asl | Change::Rol => {
                let out = self.right(value, 7);
                self.set(Reg::C, out);
                let shifted = self.left(value, 1);
                let shifted = self.and(shifted, 0xff);
                if change == Change::Rol {
                    self.b.ins().bor(shifted, carry)
                } else {
                    shifted
                }
            }
            Change::Lsr | Change::Ror => {
                let out = self.and(value, 1);
                self.set(Reg::C, out);
                let shifted = self.right(value, 1);
                if change == Change::Ror {
                    let carry = self.left(carry, 7);
                    self.b.ins().bor(shifted, carry)
                } else {
                    shifted
                }
            }
            Change::Inc | Change::Dec => {
                let sum = self.plus(value, if change == Change::Inc { 1 } else { -1 });
                self.and(sum, 0xff)
            }
        };
        self.set(Reg::Result, result);
        result
    }

    pub fn word(&mut self, word: Word, offset: u8) {
        let spots = [offset, offset.wrapping_add(1)];
        let spots = spots.map(|offset| self.spot(Mode::Direct, offset.into()));
        let (a, y) = (self.get(Reg::A), self.get(Reg::Y));
        if word == Word::Store {
            self.put(spots[0], a);
            return self.put(spots[1], y);
        }
        let [low, high] = spots.map(|spot| self.byte(spot));
        let shifted = self.left(high, 8);
        let value = self.b.ins().bor(low, shifted);
        match word {
            Word::Load => {
                self.set(Reg::A, low);
                self.set(Reg::Y, high);
                self.set_wide_result(value);
            }
            Word::Inc | Word::Dec => {
                let sum = self.plus(value, if word == Word::Inc { 1 } else { -1 });
                let sum = self.and(sum, 0xffff);
                let high = self.right(sum, 8);
                self.put(spots[0], sum);
                self.put(spots[1], high);
                self.set_wide_result(sum);
            }
            Word::Cmp => {
                let high = self.left(y, 8);
                let ya = self.b.ins().bor(a, high);
                let carry = self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, ya, value);
                let carry = self.widen(carry, types::I32);
                self.set(Reg::C, carry);
                let difference = self.b.ins().isub(ya, value);
                let difference = self.and(difference, 0xffff);
                self.set_wide_result(difference);
            }
            Word::Add | Word::Sub => self.add_word(word == Word::Sub, [low, high]),
            Word::Store => {}
        }
    }

    fn add_word(&mut self, subtract: bool, value: [Value; 2]) {
        let carry = self.number(subtract.into());
        self.set(Reg::C, carry);
        let flip = if subtract { 0xff } else { 0 };
        let [low, high] = value.map(|byte| self.b.ins().bxor_imm_u(byte, flip));
        let (a, y) = (self.get(Reg::A), self.get(Reg::Y));
        let a = self.add(a, low);
        self.set(Reg::A, a);
        let y = self.add(y, high);
        self.set(Reg::Y, y);
        let high = self.left(y, 8);
        let ya = self.b.ins().bor(a, high);
        self.set_wide_result(ya);
    }

    /// N and Z of 16 bits.
    fn set_wide_result(&mut self, value: Value) {
        let sign = self.and(value, 0x8000);
        let some = self.is(IntCC::NotEqual, value, 0);
        let some = self.widen(some, types::I32);
        let result = self.b.ins().bor(sign, some);
        self.set(Reg::Result, result);
    }

    /// The operand is an address of 13 bits, with the number of a bit above it.
    pub fn bit(&mut self, bit: Bit, operand: u16) {
        let (address, index) = (operand & 0x1fff, u32::from(operand >> 13));
        let writes = matches!(bit, Bit::Store | Bit::Not);
        let spot = self.spot(Mode::Absolute, address);
        let value = self.byte(spot);
        let carry = self.get(Reg::C);
        if writes {
            let value = if bit == Bit::Not {
                self.b.ins().bxor_imm_u(value, 1 << index)
            } else {
                let others = self.and(value, 0xff ^ 1 << index);
                let carry = self.left(carry, index);
                self.b.ins().bor(others, carry)
            };
            return self.put(spot, value);
        }
        let one = self.right(value, index);
        let one = self.and(one, 1);
        let is_flipped = matches!(bit, Bit::OrNot | Bit::AndNot);
        let one = self.b.ins().bxor_imm_u(one, i64::from(is_flipped));
        let carry = match bit {
            Bit::Or | Bit::OrNot => self.b.ins().bor(carry, one),
            Bit::And | Bit::AndNot => self.b.ins().band(carry, one),
            Bit::Eor => self.b.ins().bxor(carry, one),
            Bit::Load | Bit::Store | Bit::Not => one,
        };
        self.set(Reg::C, carry);
    }

    pub fn put_bit(&mut self, bit: u8, on: bool, offset: u8) {
        let spot = self.spot(Mode::Direct, offset.into());
        let value = self.byte(spot);
        let value = if on {
            self.b.ins().bor_imm_u(value, 1 << bit)
        } else {
            self.and(value, 0xff ^ 1 << bit)
        };
        self.put(spot, value);
    }

    pub fn test_bits(&mut self, set: bool, address: u16) {
        let spot = self.spot(Mode::Absolute, address);
        let value = self.byte(spot);
        let a = self.get(Reg::A);
        let difference = self.b.ins().isub(a, value);
        let difference = self.and(difference, 0xff);
        self.set(Reg::Result, difference);
        let value = if set {
            self.b.ins().bor(value, a)
        } else {
            self.b.ins().band_not(value, a)
        };
        self.put(spot, value);
    }
}
