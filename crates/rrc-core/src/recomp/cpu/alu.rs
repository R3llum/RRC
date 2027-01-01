//! Arithmetic, and moves between registers.

use super::{Emitter, Ops, Reg};
use crate::decode::{Implied, Instr, Mode as Operand, Modify, Read, Write, flag};
use crate::recomp::key::{M, Mode, X};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};

impl Emitter<'_> {
    /// Moves the top bit of a value to bit 15.
    fn top(&mut self, value: Value, wide: bool) -> Value {
        if wide { value } else { self.left(value, 8) }
    }

    pub fn set_nz(&mut self, value: Value, wide: bool) {
        let n = self.top(value, wide);
        self.set(Reg::N, n);
        self.set(Reg::Z, value);
    }

    /// Sets A, as wide as it is now, with N and Z.
    fn set_a(&mut self, value: Value, wide: bool) {
        self.set(Reg::A, value);
        self.set_nz(value, wide);
    }

    fn set_index(&mut self, reg: Reg, value: Value, wide: bool) {
        self.set(reg, value);
        self.set_nz(value, wide);
    }

    pub fn read(&mut self, instr: &Instr, op: Read) {
        let wide = instr.wide;
        let value = if instr.mode == Operand::Immediate {
            self.number(instr.word().into())
        } else {
            let place = self.resolve(instr);
            self.load(place, wide)
        };
        let a = self.get(Reg::A);
        match op {
            Read::Lda => self.set_a(value, wide),
            Read::Ldx => self.set_index(Reg::X, value, wide),
            Read::Ldy => self.set_index(Reg::Y, value, wide),
            Read::Ora => {
                let value = self.b.ins().bor(a, value);
                self.set_a(value, wide);
            }
            Read::And => {
                let value = self.b.ins().band(a, value);
                self.set_a(value, wide);
            }
            Read::Eor => {
                let value = self.b.ins().bxor(a, value);
                self.set_a(value, wide);
            }
            Read::Adc => self.add(value, wide),
            Read::Sbc => self.subtract(value, wide),
            Read::Cmp => self.compare(a, value, wide),
            Read::Cpx => {
                let x = self.get(Reg::X);
                self.compare(x, value, wide);
            }
            Read::Cpy => {
                let y = self.get(Reg::Y);
                self.compare(y, value, wide);
            }
            Read::Bit => self.test_bits(value, wide, instr.mode == Operand::Immediate),
        }
    }

    pub fn write(&mut self, instr: &Instr, op: Write) {
        let value = match op {
            Write::Sta => self.get(Reg::A),
            Write::Stx => self.get(Reg::X),
            Write::Sty => self.get(Reg::Y),
            Write::Stz => self.number(0),
        };
        let place = self.resolve(instr);
        self.store(place, value, instr.wide);
    }

    pub fn modify(&mut self, instr: &Instr, op: Modify) {
        let wide = instr.wide;
        if instr.mode == Operand::Accumulator {
            let a = self.get(Reg::A);
            let value = self.modified(op, a, wide);
            self.set(Reg::A, value);
            return;
        }
        let place = self.resolve(instr);
        self.update(place, wide, |emitter, value| {
            emitter.modified(op, value, wide)
        });
    }

    fn compare(&mut self, register: Value, value: Value, wide: bool) {
        let carry = self
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, register, value);
        let carry = self.widen(carry, types::I32);
        let difference = self.b.ins().isub(register, value);
        self.set(Reg::C, carry);
        self.set_nz(difference, wide);
    }

    fn test_bits(&mut self, value: Value, wide: bool, immediate: bool) {
        let a = self.get(Reg::A);
        let both = self.b.ins().band(a, value);
        self.set(Reg::Z, both);
        if !immediate {
            let n = self.top(value, wide);
            let v = self.left(n, 1);
            self.set(Reg::N, n);
            self.set(Reg::V, v);
        }
    }

    fn add(&mut self, value: Value, wide: bool) {
        let (a, carry) = (self.get(Reg::A), self.get(Reg::C));
        let sum = self.sum(a, value);
        let sum = self.sum(sum, carry);
        let carry = self.right(sum, if wide { 16 } else { 8 });
        // It overflows when both have the same sign and the sum has the other one.
        let from_a = self.b.ins().bxor(a, sum);
        let from_value = self.b.ins().bxor(value, sum);
        let overflow = self.b.ins().band(from_a, from_value);
        self.finish_sum(sum, carry, overflow, wide);
    }

    fn subtract(&mut self, value: Value, wide: bool) {
        let (a, carry) = (self.get(Reg::A), self.get(Reg::C));
        let borrow = self.plus(carry, -1);
        let sum = self.b.ins().isub(a, value);
        let sum = self.sum(sum, borrow);
        let negative = self.right(sum, 31);
        let carry = self.b.ins().bxor_imm_u(negative, 1);
        let from_value = self.b.ins().bxor(a, value);
        let from_a = self.b.ins().bxor(a, sum);
        let overflow = self.b.ins().band(from_a, from_value);
        self.finish_sum(sum, carry, overflow, wide);
    }

    fn finish_sum(&mut self, sum: Value, carry: Value, overflow: Value, wide: bool) {
        let v = self.top(overflow, wide);
        self.set(Reg::V, v);
        self.set(Reg::C, carry);
        let result = self.and(sum, Self::mask(wide));
        self.set_a(result, wide);
    }

    /// Any of the operations that read a value, change it and write it back.
    fn modified(&mut self, op: Modify, value: Value, wide: bool) -> Value {
        let last = if wide { 15 } else { 7 };
        let mask = Self::mask(wide);
        let carry = self.get(Reg::C);
        let result = match op {
            Modify::Asl | Modify::Rol => {
                let out = self.right(value, last);
                self.set(Reg::C, out);
                let shifted = self.left(value, 1);
                let shifted = self.and(shifted, mask);
                if op == Modify::Rol {
                    self.b.ins().bor(shifted, carry)
                } else {
                    shifted
                }
            }
            Modify::Lsr | Modify::Ror => {
                let out = self.and(value, 1);
                self.set(Reg::C, out);
                let shifted = self.right(value, 1);
                if op == Modify::Ror {
                    let carry = self.left(carry, last);
                    self.b.ins().bor(shifted, carry)
                } else {
                    shifted
                }
            }
            Modify::Inc | Modify::Dec => {
                self.step(value, if op == Modify::Inc { 1 } else { -1 }, mask)
            }
            Modify::Tsb | Modify::Trb => return self.change_bits(op, value),
        };
        self.set_nz(result, wide);
        result
    }

    /// `TSB` and `TRB`: Z tells whether any of the bits of A was set.
    fn change_bits(&mut self, op: Modify, value: Value) -> Value {
        let a = self.get(Reg::A);
        let both = self.b.ins().band(value, a);
        self.set(Reg::Z, both);
        if op == Modify::Tsb {
            self.b.ins().bor(value, a)
        } else {
            self.b.ins().band_not(value, a)
        }
    }

    pub fn implied(&mut self, instr: &Instr, op: Implied) {
        let wide = instr.wide;
        let mode = self.mode();
        match op {
            Implied::Tax => self.a_to_index(Reg::X, wide),
            Implied::Tay => self.a_to_index(Reg::Y, wide),
            Implied::Tsx => self.move_to(Reg::S, Reg::X, wide),
            Implied::Txy => self.move_to(Reg::X, Reg::Y, wide),
            Implied::Tyx => self.move_to(Reg::Y, Reg::X, wide),
            Implied::Txa => self.move_to(Reg::X, Reg::A, wide),
            Implied::Tya => self.move_to(Reg::Y, Reg::A, wide),
            Implied::Txs => {
                let x = self.get(Reg::X);
                self.set(Reg::S, x);
            }
            Implied::Tcs => {
                let a = self.whole_a(mode);
                self.set(Reg::S, a);
            }
            Implied::Tsc => {
                let s = self.get(Reg::S);
                self.set_whole_a(s, mode);
                self.set_nz(s, true);
            }
            Implied::Tdc => {
                let d = self.number(mode.d().into());
                self.set_whole_a(d, mode);
                self.set_nz(d, true);
            }
            // The end of the node takes the value for the mode.
            Implied::Tcd => {
                let a = self.whole_a(mode);
                self.pulled = Some(a);
                self.set_nz(a, true);
            }
            Implied::Inx => self.step_index(Reg::X, 1, wide),
            Implied::Iny => self.step_index(Reg::Y, 1, wide),
            Implied::Dex => self.step_index(Reg::X, -1, wide),
            Implied::Dey => self.step_index(Reg::Y, -1, wide),
            Implied::Xba => self.swap_a(mode),
            Implied::Set(bit) => self.put_flags(bit, true),
            Implied::Clear(bit) => self.put_flags(bit, false),
            Implied::Rep => self.put_flags(instr.operand.to_le_bytes()[0], false),
            Implied::Sep => self.put_flags(instr.operand.to_le_bytes()[0], true),
            // `XCE` leaves.
            Implied::Nop | Implied::Xce => {}
        }
    }

    fn a_to_index(&mut self, to: Reg, wide: bool) {
        let a = if wide {
            self.whole_a(self.mode())
        } else {
            self.get(Reg::A)
        };
        let value = self.and(a, Self::mask(wide));
        self.set_index(to, value, wide);
    }

    fn move_to(&mut self, from: Reg, to: Reg, wide: bool) {
        let value = self.get(from);
        // S is always whole.
        let is_whole = match from {
            Reg::A => !self.mode().has(M),
            Reg::X | Reg::Y => !self.mode().has(X),
            Reg::S | Reg::High | Reg::Left | Reg::N | Reg::Z | Reg::C | Reg::V => true,
        };
        let value = if is_whole && !wide {
            self.and(value, 0xff)
        } else {
            value
        };
        self.set(to, value);
        self.set_nz(value, wide);
    }

    fn step_index(&mut self, reg: Reg, step: i32, wide: bool) {
        let value = self.get(reg);
        let value = self.step(value, step, Self::mask(wide));
        self.set_index(reg, value, wide);
    }

    fn swap_a(&mut self, mode: Mode) {
        let a = self.whole_a(mode);
        let low = self.right(a, 8);
        let high = self.left(a, 8);
        let high = self.and(high, 0xff00);
        if mode.has(M) {
            self.set(Reg::A, low);
            self.set(Reg::High, high);
        } else {
            let both = self.b.ins().bor(low, high);
            self.set(Reg::A, both);
        }
        self.set_nz(low, false);
    }

    /// Sets or clears flags that are known when compiling, and changes how wide the registers are.
    fn put_flags(&mut self, bits: u8, on: bool) {
        let mode = self.mode();
        let sign = self.number(if on { 0x8000 } else { 0 });
        let one = self.number(on.into());
        let zero = self.number((!on).into());
        for (bit, reg, value) in [
            (flag::N, Reg::N, sign),
            (flag::V, Reg::V, sign),
            (flag::C, Reg::C, one),
            (flag::Z, Reg::Z, zero),
        ] {
            if bits & bit != 0 {
                self.set(reg, value);
            }
        }
        self.change_widths(mode, mode.with_status(bits, on));
    }

    pub fn change_widths(&mut self, before: Mode, after: Mode) {
        if before.has(M) != after.has(M) {
            let a = self.whole_a(before);
            let zero = self.number(0);
            self.set(Reg::High, zero);
            self.set_whole_a(a, after);
        }
        if after.has(X) && !before.has(X) {
            for reg in [Reg::X, Reg::Y] {
                let value = self.get(reg);
                let value = self.and(value, 0xff);
                self.set(reg, value);
            }
        }
    }
}
