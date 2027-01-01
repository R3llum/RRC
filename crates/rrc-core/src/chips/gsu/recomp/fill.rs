//! `LOOP` to itself with `PLOT` behind it: this is how programs fill a line with one color.
//!
//! What such a loop draws in a row of eight pixels goes there at once. The last pixel of the line, and everything
//! unusual, is left to an ordinary pass.

use super::super::CACHE;
use super::super::pixels::DITHER;
use super::super::status::ALT1;
use super::emit::{Emitter, PIXELS, Reg, SET, in_row, line_of};
use super::graph::{End, Flow, Node, Place};
use crate::recomp::cpu::memory::flags;
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block, InstBuilder, Value, types};

/// The last pixel of a row.
const LAST: u32 = 7;
const PLOT: u8 = 0x4c;

impl Emitter<'_> {
    /// Whether a node is such a loop, with all of it in the cache.
    pub fn is_fill(&self, node: &Node) -> bool {
        let End::Jump(jump, Flow::Loop(Some(_)), [_, delay]) = &node.end else {
            return false;
        };
        let place = node.place;
        let is_cached = |pc: u16| usize::from(pc.wrapping_sub(place.base)) < CACHE;
        node.steps.is_empty()
            && delay.op == PLOT
            && !delay.place.prefix.has(ALT1)
            && delay.after() == place
            && is_cached(jump.next_pc())
            && is_cached(place.pc)
    }

    /// Draws in one row and begins the loop again, or leaves it to an ordinary pass. The builder is then in the
    /// block for that.
    pub fn fill(&mut self, node: &Node) {
        let pass = self.b.create_block();
        let (x, y) = self.coordinates();
        let place = self.place_of_row(x, y);
        self.check_loop(node.place, 2, pass);
        let passes = self.get(Reg::R(12));
        let is_last = self.is(IntCC::Equal, passes, 1);
        self.go_unless(is_last, pass);
        let color = self.get(Reg::Color);
        if let Some(mask) = self.drawn_colors() {
            let bits = self.and(color, mask);
            let is_nothing = self.is(IntCC::Equal, bits, 0);
            self.go_unless(is_nothing, pass);
        }
        // From here on an ordinary pass finds the right row.
        self.find_row(place);
        let first = self.and(x, LAST);
        let count = self.count_pixels(first);
        // A bit for each of these pixels.
        let one = self.number(1);
        let bits = self.b.ins().ishl(one, count);
        let bits = self.plus(bits, -1);
        let bits = self.b.ins().ishl(bits, first);
        let old = self.load_row(SET, types::I8);
        let set = self.b.ins().bor(old, bits);
        // The row may only be full with the last one of them.
        let above = self.right(bits, 1);
        let before = self.b.ins().band(bits, above);
        let before = self.b.ins().bor(old, before);
        let is_full = self.is(IntCC::Equal, before, 0xff);
        self.go_unless(is_full, pass);
        self.store_pixels(color, y, first, count);
        self.b.ins().istore8(flags(), set, self.base, in_row(SET));
        self.start_row_if_full(set, place);
        self.count_on(count);
        self.go_on(node.place);
        self.b.seal_block(pass);
        self.b.switch_to_block(pass);
    }

    /// Goes to `other` unless R13 leads to the start of a loop, and its bytes are in the cache.
    pub fn check_loop(&mut self, place: Place, bytes: u16, other: Block) {
        let start = self.get(Reg::R(13));
        // Nothing here is as usual if any of these has a bit set.
        let other_target = self.b.ins().bxor_imm_u(start, i64::from(place.pc));
        let last = place.pc.wrapping_add(bytes - 1);
        let lines = 1 << line_of(place.base, place.pc) | 1 << line_of(place.base, last);
        let cached = self.get(Reg::Cached);
        let cached = self.and(cached, lines);
        let missing = self.b.ins().bxor_imm_u(cached, i64::from(lines));
        let unusual = self.b.ins().bor(other_target, missing);
        self.go_unless(unusual, other);
    }

    /// Goes to `other` if a value is not 0.
    pub fn go_unless(&mut self, value: Value, other: Block) {
        let on = self.b.create_block();
        self.b.ins().brif(value, other, &[], on, &[]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
    }

    /// The pixels from the first one to the end of the row, or fewer if the loop or the time ends before.
    fn count_pixels(&mut self, first: Value) -> Value {
        let after = self.b.ins().bxor_imm_u(first, i64::from(LAST));
        let room = self.plus(after, 1);
        let count = self.get(Reg::R(12));
        let more = self.plus(count, -1);
        let count = self.b.ins().umin(room, more);
        // A pass takes two or four clocks, and begins as long as some are left. The first one has begun.
        let clocks = self.clocks_of_pass();
        let left = self.get(Reg::Left);
        let left = self.plus(left, clocks.cast_signed() - 1);
        let passes = self.b.ins().sshr_imm_u(left, i64::from(clocks.ilog2()));
        let one = self.number(1);
        let passes = self.b.ins().smax(passes, one);
        self.b.ins().umin(count, passes)
    }

    fn clocks_of_pass(&self) -> u32 {
        2 * self.region.setup.times().1
    }

    /// Puts the color in some pixels of the row.
    fn store_pixels(&mut self, color: Value, y: Value, first: Value, count: Value) {
        let setup = self.region.setup;
        let two = if setup.options() & DITHER != 0 && !setup.is_deep() {
            // The first pixel of two, in a line with an even number, has the lower half of the color.
            let (low, high) = (self.and(color, 0x0f), self.right(color, 4));
            let is_odd = self.and(y, 1);
            let one = self.b.ins().select(is_odd, high, low);
            let other = self.b.ins().select(is_odd, low, high);
            let other = self.left(other, 8);
            self.b.ins().bor(one, other)
        } else {
            let other = self.left(color, 8);
            self.b.ins().bor(color, other)
        };
        let two = self.widen(two, types::I64);
        let four = self.b.ins().ishl_imm_u(two, 16);
        let four = self.b.ins().bor(two, four);
        let eight = self.b.ins().ishl_imm_u(four, 32);
        let new = self.b.ins().bor(four, eight);
        let (first, count) = (self.left(first, 3), self.left(count, 3));
        let ones = self.b.ins().iconst(types::I64, -1);
        // Shifts by 64 less this, as only the lower bits of the distance count. There is one pixel at least.
        let others = self.b.ins().ineg(count);
        let mask = self.b.ins().ushr(ones, others);
        let mask = self.b.ins().ishl(mask, first);
        let old = self
            .b
            .ins()
            .load(types::I64, flags(), self.base, in_row(PIXELS));
        let pixels = self.b.ins().bitselect(mask, new, old);
        self.b
            .ins()
            .store(flags(), pixels, self.base, in_row(PIXELS));
    }

    /// As if so many passes had run.
    fn count_on(&mut self, count: Value) {
        let x = self.get(Reg::R(1));
        let x = self.b.ins().iadd(x, count);
        let x = self.and(x, 0xffff);
        self.set(Reg::R(1), x);
        let passes = self.get(Reg::R(12));
        let passes = self.b.ins().isub(passes, count);
        let passes = self.and(passes, 0xffff);
        self.set(Reg::R(12), passes);
        self.set(Reg::Sign, passes);
        self.set(Reg::Zero, passes);
        let clocks = self.clocks_of_pass().ilog2();
        let clocks = self.left(count, clocks);
        self.pass_some(clocks);
    }
}
