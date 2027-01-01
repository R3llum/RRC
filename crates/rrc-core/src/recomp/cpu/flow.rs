//! Ends of nodes: where the code goes on.

use super::memory::{Place, Pointer};
use super::{Emitter, Ops, Reg};
use crate::bits::long;
use crate::decode::{Condition, Implied, Instr, Jump, Mode as Operand, Op, Pull, flag};
use crate::recomp::graph::{End, Node};
use crate::recomp::key::{AGAIN, DB_SHIFT, DECIMAL, KEY_SHIFT, Key, M, MODE_SHIFT, X};
use crate::recomp::stubs;
use crate::recomp::view::Table;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};

impl Emitter<'_> {
    pub fn end(&mut self, node: &Node) {
        let clocks = self.clocks;
        match node.end {
            End::Next(key) => {
                // Taking a branch costs a cycle.
                let last = node.steps.last().map(|step| step.instr.op);
                let taken = matches!(last, Some(Op::Branch(_)));
                let idle = self.view.idle();
                self.go_on(key, clocks + if taken { idle } else { 0 });
            }
            End::Branch {
                condition,
                taken,
                next,
            } => {
                let holds = self.holds(condition);
                let idle = self.view.idle();
                self.split(holds, (taken, clocks + idle), (next, clocks));
            }
            End::Repeat { again, next } => {
                let count = self.pulled();
                self.split(count, (again, clocks), (next, clocks));
            }
            End::Call(key) => self.go_out(key, clocks),
            End::Dynamic => self.go_to_mode_or_place(node, clocks),
            End::Leave(key) => {
                let count = u8::try_from(node.steps.len()).unwrap_or_default();
                self.leave(key, count, clocks);
            }
        }
    }

    /// Goes to the first place when `condition` is not 0, otherwise to the second.
    fn split(&mut self, condition: Value, yes: (Key, u32), no: (Key, u32)) {
        let blocks = [self.b.create_block(), self.b.create_block()];
        self.b.ins().brif(condition, blocks[0], &[], blocks[1], &[]);
        for (block, (key, clocks)) in blocks.into_iter().zip([yes, no]) {
            self.b.seal_block(block);
            self.b.switch_to_block(block);
            self.go_on(key, clocks);
        }
    }

    /// A value that is not 0 when the branch is taken.
    fn holds(&mut self, condition: Condition) -> Value {
        let (bit, on) = match condition {
            Condition::Always => return self.number(1),
            Condition::Set(bit) => (bit, true),
            Condition::Clear(bit) => (bit, false),
        };
        let (value, on) = match bit {
            // The value for Z is 0 when the flag is set.
            flag::Z => (self.get(Reg::Z), !on),
            flag::C => (self.get(Reg::C), on),
            _ => {
                let value = self.get(if bit == flag::N { Reg::N } else { Reg::V });
                (self.and(value, 0x8000), on)
            }
        };
        let condition = if on { IntCC::NotEqual } else { IntCC::Equal };
        self.is(condition, value, 0)
    }

    /// Goes to a node of this region, or to another region.
    fn go_on(&mut self, key: Key, clocks: u32) {
        if self.region.waits_again(self.step.key, key) {
            return self.leave_with(key.mode(), key.status(0) | AGAIN, clocks);
        }
        let Some(&index) = self.region.index.get(&key) else {
            return self.go_out(key, clocks);
        };
        let left = self.get(Reg::Left);
        let left = self.minus(left, clocks);
        self.set(Reg::Left, left);
        self.b.ins().jump(self.blocks[index], &[]);
    }

    /// The registers fit the mode of `key` already: only the flags in it changed.
    fn go_out(&mut self, key: Key, clocks: u32) {
        let flags = self.flags();
        let values = self.registers(clocks, key.mode(), flags);
        self.go(key.0, &values);
    }

    /// Finds the next region while running.
    fn go_to_mode_or_place(&mut self, node: &Node, clocks: u32) {
        let Some(step) = node.steps.last() else {
            return;
        };
        let place = step.key.at(step.next_pc(), step.key.mode());
        let key = match step.instr.op {
            Op::Pull(Pull::Plb) => self.with_mode(place, 0xff << DB_SHIFT, DB_SHIFT),
            Op::Pull(Pull::Pld) | Op::Implied(Implied::Tcd) => self.with_mode(place, 0xffff, 0),
            Op::Pull(Pull::Plp) => self.with_status(place),
            // A jump works out an address, and leaves the mode as it is.
            Op::Jump(_)
            | Op::Branch(_)
            | Op::Read(_)
            | Op::Write(_)
            | Op::Modify(_)
            | Op::Implied(_)
            | Op::Push(_)
            | Op::Pull(_)
            | Op::Long(_) => {
                let address = self.pulled();
                let address = self.widen(address, types::I64);
                let mode = u64::from(step.key.mode().0) << MODE_SHIFT;
                self.b.ins().bor_imm_u(address, mode.cast_signed())
            }
        };
        let flags = self.flags();
        let mut values = self.registers(clocks, step.key.mode(), flags);
        let key = self.b.ins().ishl_imm_u(key, i64::from(KEY_SHIFT));
        values[5] = self.b.ins().bor(values[5], key);
        self.go(stubs::DISPATCH, &values);
    }

    /// What the last instruction worked out.
    fn pulled(&mut self) -> Value {
        match self.pulled.take() {
            Some(value) => value,
            None => self.number(0),
        }
    }

    /// The key of `place` with some bits of the mode from the value that was pulled.
    fn with_mode(&mut self, place: Key, bits: u32, shift: u32) -> Value {
        let value = self.pulled();
        let value = self.left(value, shift);
        self.join(place, bits, value)
    }

    fn join(&mut self, place: Key, bits: u32, value: Value) -> Value {
        let value = self.widen(value, types::I64);
        let value = self.b.ins().ishl_imm_u(value, i64::from(MODE_SHIFT));
        let rest = place.0 & !(u64::from(bits) << MODE_SHIFT);
        self.b.ins().bor_imm_u(value, rest.cast_signed())
    }

    /// The key after `PLP`. The registers get narrower when the status says so.
    fn with_status(&mut self, place: Key) -> Value {
        let status = self.pulled();
        let mode = self.step.key.mode();
        let wide = self.is_clear(status, flag::X);
        for reg in [Reg::X, Reg::Y] {
            let value = self.get(reg);
            let narrow = self.and(value, 0xff);
            let value = self.b.ins().select(wide, value, narrow);
            self.set(reg, value);
        }
        debug_assert_eq!(mode, place.mode());
        let bits = self.mode_bits(status);
        self.join(place, M | X | DECIMAL, bits)
    }

    fn is_clear(&mut self, status: Value, flag: u8) -> Value {
        let bit = self.and(status, flag.into());
        self.is(IntCC::Equal, bit, 0)
    }

    pub fn jump(&mut self, instr: &Instr, op: Jump) {
        let last = self.step.next_pc().wrapping_sub(1);
        let bank = long(self.step.key.bank(), 0);
        match (op, instr.mode) {
            (Jump::Jsr, Operand::Abs) => {
                let back = self.number(last.into());
                self.push_value(back, true);
            }
            (Jump::Jsl, _) => {
                let back = self.number(bank | u32::from(last));
                self.push_long(back);
            }
            (Jump::Jsr | Jump::Jmp, Operand::AbsXInd) => {
                let table = self.jump_table(instr, bank);
                // The return address may go where the table is.
                if op == Jump::Jsr {
                    let back = self.number(last.into());
                    self.push_value(back, true);
                }
                let target = self.load_from(&table, true);
                self.pulled = Some(self.b.ins().bor_imm_u(target, i64::from(bank)));
            }
            (Jump::Jmp, Operand::AbsInd) => {
                let target = self.load(fixed(instr.word()), true);
                self.pulled = Some(self.b.ins().bor_imm_u(target, i64::from(bank)));
            }
            (Jump::Jml, Operand::AbsIndLong) => {
                let low = self.load(fixed(instr.word()), true);
                let high = self.load(fixed(instr.word().wrapping_add(2)), false);
                let high = self.left(high, 16);
                self.pulled = Some(self.b.ins().bor(low, high));
            }
            (Jump::Rts, _) => {
                let back = self.pull_value(true);
                let target = self.plus(back, 1);
                let target = self.and(target, 0xffff);
                self.pulled = Some(self.b.ins().bor_imm_u(target, i64::from(bank)));
            }
            (Jump::Rtl, _) => self.return_long(),
            // The others are at the end of the node, or leave.
            _ => {}
        }
    }

    /// Finds the target of `JMP (abs,X)`, which is in the program bank.
    fn jump_table(&mut self, instr: &Instr, bank: u32) -> Pointer {
        let x = self.get(Reg::X);
        let offset = self.b.ins().iadd_imm_u(x, i64::from(instr.word()));
        let offset = self.and(offset, 0xffff);
        let place = Place::At {
            bank,
            offset,
            most: 0xffff,
        };
        let pointer = self.pointer(place, true, Table::Read);
        self.spend(&pointer, 2);
        pointer
    }

    fn push_long(&mut self, value: Value) {
        let memory = self.make_room(3);
        let high = self.right(value, 16);
        let flags = super::memory::flags();
        self.b.ins().istore16(flags, value, memory, 0);
        self.b.ins().istore8(flags, high, memory, 2);
    }

    fn return_long(&mut self) {
        let memory = self.take(3);
        let flags = super::memory::flags();
        let low = self.b.ins().uload16(types::I32, flags, memory, 0);
        let bank = self.b.ins().uload8(types::I32, flags, memory, 2);
        let low = self.plus(low, 1);
        let low = self.and(low, 0xffff);
        let bank = self.left(bank, 16);
        self.pulled = Some(self.b.ins().bor(low, bank));
    }
}

fn fixed(address: u16) -> Place {
    Place::Fixed {
        address: address.into(),
        stays: true,
    }
}
