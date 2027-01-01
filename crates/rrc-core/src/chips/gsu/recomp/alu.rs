//! The instructions that only use registers.

use super::super::status::{ALT1, ALT2};
use super::emit::{Emitter, Reg};
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};

impl Emitter<'_> {
    /// Writes a result, with the flags for its sign and for zero.
    pub fn finish(&mut self, value: Value) {
        self.set_target(value);
        self.set_sign_and_zero(value);
    }

    fn set_sign_and_zero(&mut self, value: Value) {
        self.set(Reg::Sign, value);
        self.set(Reg::Zero, value);
    }

    /// The sign of a byte is its own highest bit.
    fn finish_byte(&mut self, value: Value) {
        self.finish(value);
        let sign = self.left(value, 8);
        self.set(Reg::Sign, sign);
    }

    /// Repeats the highest bit of the lower part of a value.
    fn sign_extend(&mut self, value: Value, from: Type) -> Value {
        let value = self.longer(value);
        let low = self.b.ins().ireduce(from, value);
        self.b.ins().sextend(types::I32, low)
    }

    fn word(&mut self, value: Value) -> Value {
        self.and(value, 0xffff)
    }

    /// The same number, but its upper bits can be anything. Without a need for them to be 0, the
    /// instruction that made them so can go away.
    pub fn longer(&mut self, value: Value) -> Value {
        self.masked_with_number(value)
            .filter(|(_, mask)| mask & 0xffff == 0xffff)
            .map_or(value, |(longer, _)| longer)
    }

    /// `value` and `step` together, as 16 bits.
    pub fn count(&mut self, value: Value, step: i32) -> Value {
        self.step(value, step, 0xffff)
    }

    pub fn calculate(&mut self, op: u8) {
        let source = self.source();
        match op {
            0x03 | 0x04 | 0x96 | 0x97 => self.shift(op, source),
            0x10..=0x1f => self.set_register(op, source),
            0x3c => self.count_register(12, -1),
            0x4d => {
                let (low, high) = (self.right(source, 8), self.left(source, 8));
                let value = self.b.ins().bor(low, high);
                let value = self.word(value);
                self.finish(value);
            }
            0x4f => {
                let value = self.b.ins().bxor_imm_u(source, 0xffff);
                self.finish(value);
            }
            0x50..=0x5f => self.add(source),
            0x60..=0x6f => self.subtract(source),
            0x70 => self.merge(),
            0x71..=0x7f | 0xc1..=0xcf => self.combine(op < 0x80, source),
            0x80..=0x8f => self.multiply_bytes(source),
            0x91..=0x94 => {
                let value = self.plus(self.r15, i32::from(op & 0x0f));
                let value = self.word(value);
                self.set_register(11, value);
            }
            0x95 => {
                let value = self.sign_extend(source, types::I8);
                let value = self.word(value);
                self.finish(value);
            }
            0x9e => {
                let value = self.and(source, 0xff);
                self.finish_byte(value);
            }
            0x9f => self.multiply_words(source),
            0xb0..=0xbf => {
                let value = self.register(op);
                self.finish(value);
                let overflow = self.left(value, 8);
                self.set(Reg::Overflow, overflow);
            }
            0xc0 => {
                let value = self.right(source, 8);
                self.finish_byte(value);
            }
            _ => self.count_register(op & 0x0f, if op < 0xe0 { 1 } else { -1 }),
        }
    }

    fn count_register(&mut self, n: u8, step: i32) {
        let value = self.register(n);
        let value = self.count(value, step);
        self.set_register(n, value);
        self.set_sign_and_zero(value);
    }

    fn shift(&mut self, op: u8, source: Value) {
        let carry = self.get(Reg::Carry);
        let out = self.and(source, 1);
        let half = self.right(source, 1);
        let (value, out) = match op {
            0x03 => (half, out),
            0x04 => {
                let double = self.left(source, 1);
                let value = self.b.ins().bor(double, carry);
                (self.word(value), self.right(source, 15))
            }
            0x96 => {
                let value = self.sign_extend(source, types::I16);
                let value = self.b.ins().sshr_imm_u(value, 1);
                let value = self.word(value);
                (self.without_minus_one(source, value), out)
            }
            _ => {
                let carry = self.left(carry, 15);
                (self.b.ins().bor(half, carry), out)
            }
        };
        self.finish(value);
        self.set(Reg::Carry, out);
    }

    /// `DIV2` makes 0 of -1.
    fn without_minus_one(&mut self, source: Value, value: Value) -> Value {
        if !self.has(ALT1) {
            return value;
        }
        let nothing = self.number(0);
        let is_special = self.is(IntCC::Equal, source, 0xffff);
        self.b.ins().select(is_special, nothing, value)
    }

    fn add(&mut self, a: Value) {
        let b = self.other();
        let mut sum = self.b.ins().iadd(a, b);
        if self.has(ALT1) {
            let carry = self.get(Reg::Carry);
            sum = self.b.ins().iadd(sum, carry);
        }
        let differ = self.b.ins().bxor(a, b);
        let changed = self.b.ins().bxor(b, sum);
        let overflow = self.b.ins().band_not(changed, differ);
        self.set(Reg::Overflow, overflow);
        let carry = self.right(sum, 16);
        self.set(Reg::Carry, carry);
        let value = self.word(sum);
        self.finish(value);
    }

    fn subtract(&mut self, a: Value) {
        let (alt1, alt2) = (self.has(ALT1), self.has(ALT2));
        let n = self.step.op & 0x0f;
        let b = if alt2 && !alt1 {
            self.number(n.into())
        } else {
            self.register(n)
        };
        let mut difference = self.b.ins().isub(a, b);
        if alt1 && !alt2 {
            let carry = self.get(Reg::Carry);
            let borrow = self.b.ins().bxor_imm_u(carry, 1);
            difference = self.b.ins().isub(difference, borrow);
        }
        let differ = self.b.ins().bxor(a, b);
        let changed = self.b.ins().bxor(a, difference);
        let overflow = self.b.ins().band(differ, changed);
        self.set(Reg::Overflow, overflow);
        let borrow = self.right(difference, 31);
        let carry = self.b.ins().bxor_imm_u(borrow, 1);
        self.set(Reg::Carry, carry);
        let value = self.word(difference);
        if alt1 && alt2 {
            self.set_sign_and_zero(value);
        } else {
            self.finish(value);
        }
    }

    fn merge(&mut self) {
        let high = self.get(Reg::R(7));
        let high = self.and(high, 0xff00);
        let low = self.get(Reg::R(8));
        let low = self.right(low, 8);
        let value = self.b.ins().bor(high, low);
        self.set_target(value);
        let mut any = |mask| {
            let bits = self.and(value, mask);
            let any = self.is(IntCC::NotEqual, bits, 0);
            self.widen(any, types::I32)
        };
        let (overflow, sign, carry, zero) = (any(0xc0c0), any(0x8080), any(0xe0e0), any(0xf0f0));
        let overflow = self.left(overflow, 15);
        let sign = self.left(sign, 15);
        // Z is set if one of those bits is, and the register for Z is 0 then.
        let zero = self.b.ins().bxor_imm_u(zero, 1);
        self.set(Reg::Overflow, overflow);
        self.set(Reg::Sign, sign);
        self.set(Reg::Carry, carry);
        self.set(Reg::Zero, zero);
    }

    fn combine(&mut self, is_and: bool, a: Value) {
        let b = self.other();
        let value = match (is_and, self.has(ALT1)) {
            (true, false) => self.b.ins().band(a, b),
            (true, true) => self.b.ins().band_not(a, b),
            (false, false) => self.b.ins().bor(a, b),
            (false, true) => self.b.ins().bxor(a, b),
        };
        self.finish(value);
    }

    fn multiply_bytes(&mut self, a: Value) {
        let b = self.other();
        let [a, b] = [a, b].map(|value| {
            if self.has(ALT1) {
                self.and(value, 0xff)
            } else {
                self.sign_extend(value, types::I8)
            }
        });
        let product = self.b.ins().imul(a, b);
        let value = self.word(product);
        self.finish(value);
        if !self.region.setup.multiplies_fast() {
            self.pass(self.region.setup.times().1);
        }
    }

    fn multiply_words(&mut self, a: Value) {
        let b = self.get(Reg::R(6));
        let a = self.sign_extend(a, types::I16);
        let b = self.sign_extend(b, types::I16);
        let product = self.b.ins().imul(a, b);
        if self.has(ALT1) {
            let low = self.word(product);
            self.set_register(4, low);
        }
        let high = self.right(product, 16);
        self.finish(high);
        let carry = self.right(product, 15);
        let carry = self.and(carry, 1);
        self.set(Reg::Carry, carry);
        let setup = self.region.setup;
        let cycles = if setup.multiplies_fast() { 3 } else { 7 };
        self.pass(cycles * setup.times().1);
    }
}
