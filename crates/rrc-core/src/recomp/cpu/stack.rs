//! Pushing and pulling. The stack of the main CPU is in work RAM, or the interpreter has to do it.

use super::memory::flags;
use super::{Emitter, Ops, Reg};
use crate::bus::memory::Layout;
use crate::decode::{Instr, Mode as Operand, Pull, Push, flag};
use crate::recomp::key::FLAGS;
use crate::recomp::view::Table;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};
use std::mem::offset_of;

/// Clocks for a byte of work RAM.
const BYTE: u32 = 8;
/// Bytes of work RAM that bank 0 shows.
const SHOWN: u32 = 0x2000;

impl Emitter<'_> {
    /// Checks that `bytes` bytes from `low` up are in work RAM, and gives the address of the first.
    fn stack_memory(&mut self, low: Value, bytes: u32) -> Value {
        if !self.view.is_main() {
            // The stack can be anywhere, as its memory is in two places.
            let low = self.and(low, 0xffff);
            let pointer = self.look_up(low, bytes - 1, Table::Write);
            self.spend(&pointer, bytes);
            return pointer.base;
        }
        let last = SHOWN - bytes;
        let outside = self.is(IntCC::UnsignedGreaterThan, low, last);
        self.leave_if(outside);
        self.now += bytes * BYTE;
        let low = self.widen(low, types::I64);
        self.b.ins().iadd(self.base, low)
    }

    /// Makes room for `bytes` bytes and gives the address of the lowest.
    pub fn make_room(&mut self, bytes: u8) -> Value {
        let s = self.get(Reg::S);
        let count = i32::from(bytes);
        let low = self.plus(s, 1 - count);
        let memory = self.stack_memory(low, bytes.into());
        self.protect_code(memory, bytes.into());
        self.seen.overwrite(None);
        let s = self.plus(s, -count);
        let s = self.and(s, 0xffff);
        self.set(Reg::S, s);
        memory
    }

    /// Takes `bytes` bytes and gives the address of the lowest.
    pub fn take(&mut self, bytes: u8) -> Value {
        let s = self.get(Reg::S);
        let low = self.plus(s, 1);
        let memory = self.stack_memory(low, bytes.into());
        let s = self.plus(s, bytes.into());
        self.set(Reg::S, s);
        memory
    }

    pub fn push_value(&mut self, value: Value, wide: bool) {
        let memory = self.make_room(1 + u8::from(wide));
        if wide {
            self.b.ins().istore16(flags(), value, memory, 0);
        } else {
            self.b.ins().istore8(flags(), value, memory, 0);
        }
    }

    pub fn pull_value(&mut self, wide: bool) -> Value {
        let memory = self.take(1 + u8::from(wide));
        if wide {
            self.b.ins().uload16(types::I32, flags(), memory, 0)
        } else {
            self.b.ins().uload8(types::I32, flags(), memory, 0)
        }
    }

    pub fn push(&mut self, instr: &Instr, op: Push) {
        let mode = self.mode();
        let value = match op {
            Push::Pha => self.get(Reg::A),
            Push::Phx => self.get(Reg::X),
            Push::Phy => self.get(Reg::Y),
            Push::Php => self.whole_status(),
            Push::Phb => self.number(mode.db().into()),
            Push::Phk => self.number(self.step.key.bank().into()),
            Push::Phd => self.number(mode.d().into()),
            Push::Pea => self.number(instr.word().into()),
            Push::Per => self.number(self.step.next_pc().wrapping_add(instr.word()).into()),
            Push::Pei => {
                let place = self.resolve(&Instr {
                    mode: Operand::Dp,
                    ..*instr
                });
                self.load(place, true)
            }
        };
        self.push_value(value, instr.wide);
    }

    /// The status with the bits that no register holds.
    fn whole_status(&mut self) -> Value {
        let flags = self.flags();
        let masked = self.masked();
        let status = self.b.ins().bor(flags, masked);
        let fixed = i64::from(self.mode().status());
        self.b.ins().bor_imm_u(status, fixed)
    }

    /// The I flag, in its place in the status.
    fn masked(&mut self) -> Value {
        let offset = offset_of!(Layout, frame.masked);
        let offset = super::memory::small(offset) - super::memory::small(offset_of!(Layout, wram));
        let offset = i32::try_from(offset).unwrap_or_default();
        self.b.ins().load(types::I32, flags(), self.base, offset)
    }

    pub fn pull(&mut self, instr: &Instr, op: Pull) {
        let wide = instr.wide;
        if op == Pull::Plp {
            return self.pull_status();
        }
        let value = self.pull_value(wide);
        match op {
            Pull::Pla => self.set(Reg::A, value),
            Pull::Plx => self.set(Reg::X, value),
            Pull::Ply => self.set(Reg::Y, value),
            // The end of the node takes these for the mode.
            Pull::Plb | Pull::Pld | Pull::Plp => self.pulled = Some(value),
        }
        self.set_nz(value, wide);
    }

    /// `PLP`. The interpreter does it when the I flag changes.
    fn pull_status(&mut self) {
        let s = self.get(Reg::S);
        let low = self.plus(s, 1);
        let memory = self.stack_memory(low, 1);
        let status = self.b.ins().uload8(types::I32, flags(), memory, 0);
        let masked = self.masked();
        let mask = self.and(status, flag::I.into());
        let changes = self.b.ins().icmp(IntCC::NotEqual, mask, masked);
        self.leave_if(changes);
        self.set(Reg::S, low);
        self.set_flags(status);
        self.pulled = Some(status);
    }

    /// The bits of the mode that a pulled status decides, in their places in the key.
    pub fn mode_bits(&mut self, status: Value) -> Value {
        let mut bits = self.number(0);
        for (bit, flag) in FLAGS {
            let one = self.and(status, flag.into());
            let one = self.left(one, bit.trailing_zeros() - flag.trailing_zeros());
            bits = self.b.ins().bor(bits, one);
        }
        bits
    }
}
