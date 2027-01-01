//! `LOOP` around `STW` and two `INC` of its address: this is how programs fill memory with a word.
//!
//! Every pass after the first takes the same time, as the RAM is then as busy as after the one before. So they can run
//! together. The last pass, and everything unusual, is left to an ordinary one.

use super::super::status::ALT1;
use super::super::{CACHE, Frame};
use super::BANK;
use super::emit::{Emitter, Reg};
use super::graph::{End, Flow, Node};
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value};
use std::mem::offset_of;

const STORE: u8 = 0x30;
const COUNT: u8 = 0xd0;
/// Bytes of the loop.
const LENGTH: u16 = 4;

impl Emitter<'_> {
    /// The register with the address, if a node is such a loop with all of it in the cache. It stores R0.
    pub fn is_clear(&self, node: &Node) -> Option<u8> {
        let End::Jump(_, Flow::Loop(Some(_)), [_, delay]) = &node.end else {
            return None;
        };
        let [store, count] = &node.steps[..] else {
            return None;
        };
        let place = node.place;
        let n = store.op.wrapping_sub(STORE);
        let is_loop = (1..=11).contains(&n)
            && [count.op, delay.op] == [COUNT | n; 2]
            && place.prefix.from == 0
            && !place.prefix.has(ALT1)
            && delay.after() == place;
        let last = place.pc.wrapping_add(LENGTH - 1);
        let is_cached = |pc: u16| usize::from(pc.wrapping_sub(place.base)) < CACHE;
        (is_loop && is_cached(place.pc) && is_cached(last)).then_some(n)
    }

    /// Runs as many passes as there is time for and begins the loop again, or leaves it to an ordinary pass. The
    /// builder is then in the block for that.
    pub fn clear(&mut self, node: &Node, n: u8) {
        let pass = self.b.create_block();
        self.check_loop(node.place, LENGTH, pass);
        let (memory, cache) = self.region.setup.times();
        // After a pass, the RAM is ready so long after the end of the loop.
        let ready = 3 * cache.cast_signed() - memory.cast_signed();
        let (left, ram_left) = (self.get(Reg::Left), self.get(Reg::RamLeft));
        let after = self.b.ins().isub(ram_left, left);
        let differs = self.b.ins().bxor_imm_s(after, i64::from(ready));
        self.go_unless(differs, pass);
        let clocks = (4 * cache).max(memory) + memory;
        let count = self.count_words(n, clocks);
        let is_short = self.is(IntCC::UnsignedLessThanOrEqual, count, 1);
        self.go_unless(is_short, pass);
        self.fill_words(n, count);
        let address = self.get(Reg::R(n));
        let bytes = self.left(count, 1);
        let next = self.b.ins().iadd(address, bytes);
        let last = self.plus(next, -2);
        let last = self.and(last, 0xffff);
        self.set(Reg::LastRam, last);
        let next = self.and(next, 0xffff);
        self.set(Reg::R(n), next);
        self.set(Reg::Sign, next);
        self.set(Reg::Zero, next);
        let passes = self.get(Reg::R(12));
        let passes = self.b.ins().isub(passes, count);
        let passes = self.and(passes, 0xffff);
        self.set(Reg::R(12), passes);
        let clocks = self.b.ins().imul_imm_u(count, i64::from(clocks));
        self.pass_some(clocks);
        let left = self.get(Reg::Left);
        let ram_left = self.plus(left, ready);
        self.set(Reg::RamLeft, ram_left);
        self.go_on(node.place);
        self.b.seal_block(pass);
        self.b.switch_to_block(pass);
    }

    /// The passes before the last one, or fewer if the memory or the time ends before.
    fn count_words(&mut self, n: u8, clocks: u32) -> Value {
        let left = self.get(Reg::Left);
        let left = self.plus(left, clocks.cast_signed() - 1);
        // A pass begins as long as some clocks are left.
        let passes = self.b.ins().udiv_imm_u(left, i64::from(clocks));
        let count = self.get(Reg::R(12));
        let more = self.plus(count, -1);
        let count = self.b.ins().umin(passes, more);
        let address = self.get(Reg::R(n));
        let words = self.and(address, self.ram_mask);
        let words = self.right(words, 1);
        let all = self.number(self.ram_mask / 2 + 1);
        let room = self.b.ins().isub(all, words);
        self.b.ins().umin(count, room)
    }

    /// Stores R0 so many times. At an odd address, the lower byte is behind the upper one.
    fn fill_words(&mut self, n: u8, count: Value) {
        let (address, value) = (self.get(Reg::R(n)), self.get(Reg::R(0)));
        let (low, high) = (self.right(value, 8), self.left(value, 8));
        let turned = self.b.ins().bor(low, high);
        let turned = self.and(turned, 0xffff);
        let is_odd = self.and(address, 1);
        let value = self.b.ins().select(is_odd, turned, value);
        let start = self.and(address, self.ram_mask & !1);
        let count = self.left(count, BANK.ilog2());
        let place = self.b.ins().bor(start, count);
        self.call(offset_of!(Frame, fill_words), place, value);
    }
}
