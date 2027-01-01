//! Loops that only copy or fill memory: all passes but the last ones in one call. See `bus::repeat`.

use super::{Emitter, Ops, Reg};
use crate::bus::memory::Frame;
use crate::bus::repeat::{CLOCKS_SHIFT, DOWN, FILL, MOST_CLOCKS, WIDE};
use crate::recomp::backend::Backend;
use crate::recomp::graph::Node;
use crate::recomp::key::X;
use crate::recomp::repeat::{Index, Moving, Repeat, Until, Value as Source};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};
use std::mem::offset_of;

/// With fewer passes, the call costs more than it saves.
const FEWEST: i64 = 8;

impl Index {
    const fn reg(self) -> Reg {
        match self {
            Self::X => Reg::X,
            Self::Y => Reg::Y,
        }
    }
}

impl Emitter<'_> {
    /// The loop that this node is, if it can run in one call: compiled code may have to look whether it writes
    /// to itself.
    pub fn find_repeat(&self, node: &Node) -> Option<Repeat> {
        let can_call = self.view.is_main() && self.own.is_empty();
        Repeat::find(self.view, node).filter(|repeat| can_call && repeat.clocks <= MOST_CLOCKS)
    }

    /// Runs passes that are certainly not the last one, and leaves time for another one. That one sets the flags
    /// and the accumulator.
    pub fn repeat(&mut self, repeat: &Repeat) {
        let passes = self.passes(repeat);
        let [call, on] = [self.b.create_block(), self.b.create_block()];
        let ins = self.b.ins();
        let is_long = ins.icmp_imm_s(IntCC::SignedGreaterThanOrEqual, passes, FEWEST);
        self.b.ins().brif(is_long, call, &[], on, &[]);
        self.b.seal_block(call);
        self.b.switch_to_block(call);
        self.call_repeat(repeat, passes);
        let left = self.load_frame(offset_of!(Frame, left), types::I32);
        self.set(Reg::Left, left);
        let done = self.load_frame(offset_of!(Frame, passes), types::I32);
        for index in [Index::X, Index::Y] {
            self.go_ahead(index.reg(), repeat.step(index), done);
        }
        if repeat.until == Until::Moved {
            let mode = self.mode();
            let count = self.whole_a(mode);
            let count = self.b.ins().isub(count, done);
            self.set_whole_a(count, mode);
        }
        self.b.ins().jump(on, &[]);
        self.b.switch_to_block(on);
    }

    fn go_ahead(&mut self, reg: Reg, step: i32, passes: Value) {
        let bytes = self.b.ins().imul_imm_s(passes, i64::from(step));
        let value = self.get(reg);
        let value = self.b.ins().iadd(value, bytes);
        self.set(reg, value);
    }

    fn call_repeat(&mut self, repeat: &Repeat, passes: Value) {
        let mut plan = repeat.clocks << CLOCKS_SHIFT;
        let source = match repeat.value {
            Source::From(from) => self.address(from),
            Source::A | Source::Zero => {
                plan |= FILL;
                if repeat.value == Source::A {
                    self.get(Reg::A)
                } else {
                    self.number(0)
                }
            }
        };
        if repeat.wide {
            plan |= WIDE;
        }
        if repeat.step(repeat.to.index) < 0 {
            plan |= DOWN;
        }
        let to = self.address(repeat.to);
        let plan = self.b.ins().bor_imm_u(passes, i64::from(plan));
        let left = self.get(Reg::Left);
        let signature = self.b.import_signature(Backend::bridge_signature(4));
        let function = self.load_frame(offset_of!(Frame, repeat), types::I64);
        let bus = self.load_frame(offset_of!(Frame, bus), types::I64);
        let params = [bus, source, to, plan, left];
        self.b.ins().call_indirect(signature, function, &params);
    }

    fn address(&mut self, place: Moving) -> Value {
        let index = self.get(place.index.reg());
        self.b.ins().iadd_imm_u(index, i64::from(place.base))
    }

    /// How many passes come before the last one, if no register starts again from its other end before that.
    /// 0 or less when that is not known.
    fn passes(&mut self, repeat: &Repeat) -> Value {
        let mut passes = self.passes_until(repeat);
        let from = match repeat.value {
            Source::From(from) => Some(from),
            Source::A | Source::Zero => None,
        };
        for index in [Index::X, Index::Y] {
            let is_used = repeat.to.index == index || from.is_some_and(|from| from.index == index);
            if is_used && repeat.until.index() != Some(index) {
                let most = self.passes_to_end(index, repeat.step(index));
                passes = self.b.ins().smin(passes, most);
            }
        }
        passes
    }

    fn passes_until(&mut self, repeat: &Repeat) -> Value {
        let (index, distance) = match repeat.until {
            Until::Moved => return self.whole_a(self.mode()),
            Until::Zero(index) if repeat.step(index) > 0 => {
                return self.passes_to_end(index, repeat.step(index));
            }
            Until::Zero(index) => {
                let value = self.get(index.reg());
                (index, self.plus(value, -1))
            }
            Until::Negative(index) => {
                let value = self.get(index.reg());
                let size = if self.mode().has(X) {
                    types::I8
                } else {
                    types::I16
                };
                let value = self.b.ins().ireduce(size, value);
                (index, self.b.ins().sextend(types::I32, value))
            }
            Until::Is(index, end) => {
                let value = self.get(index.reg());
                let end = self.number(end.into());
                let distance = if repeat.step(index) > 0 {
                    self.b.ins().isub(end, value)
                } else {
                    self.b.ins().isub(value, end)
                };
                (index, self.plus(distance, -1))
            }
        };
        self.over_step(distance, repeat.step(index))
    }

    /// How many passes a register can move before it starts again from its other end.
    fn passes_to_end(&mut self, index: Index, step: i32) -> Value {
        let value = self.get(index.reg());
        let distance = if step > 0 {
            let most = if self.mode().has(X) { 0xff } else { 0xffff };
            let most = self.number(most);
            self.b.ins().isub(most, value)
        } else {
            value
        };
        self.over_step(distance, step)
    }

    fn over_step(&mut self, distance: Value, step: i32) -> Value {
        if step.abs() == 1 {
            return distance;
        }
        self.b.ins().sshr_imm_u(distance, 1)
    }
}
