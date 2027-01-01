//! The front end for the 65816: turns a region into one Cranelift function.
//!
//! Every value is 32 bits wide with the unused upper bits 0. The interpreter is the reference
//! for what each instruction does, and the files here are split in the same way.

mod alu;
mod ask;
mod flow;
pub mod memory;
mod repeat;
mod seen;
mod stack;

use super::backend::Backend;
use super::graph::{Node, Region, Step};
use super::key::{FAST_ROM, Key, M, Mode};
use super::ops::Ops;
use super::program::Run;
use super::stubs;
use super::view::View;
use crate::bus::calls::LONGEST_TIME;
use crate::bus::memory::Frame;
use crate::decode::{Op, flag};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block, BlockArg, Function, InstBuilder, Value, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use seen::Seen;
use std::mem::offset_of;

/// What a region keeps in registers.
#[derive(Clone, Copy)]
enum Reg {
    /// Clocks until the CPU must stop, not yet less those of the running node.
    Left,
    /// The accumulator. With 8 bits, its lower half only.
    A,
    /// With an 8-bit accumulator, the upper half in its place. Otherwise not used.
    High,
    X,
    Y,
    S,
    /// The N flag, in bit 15. The other bits mean nothing.
    N,
    /// 0 when the Z flag is set.
    Z,
    /// The C flag, 0 or 1.
    C,
    /// The V flag, in bit 15. The other bits mean nothing.
    V,
}
const REGS: usize = 10;

struct Emitter<'a> {
    b: FunctionBuilder<'a>,
    view: View<'a>,
    region: &'a Region,
    /// The code itself, when it is in work RAM.
    own: &'a [Run],
    /// One for each node.
    blocks: Vec<Block>,
    /// The way back to the interpreter.
    exit: Block,
    vars: [Variable; REGS],
    /// The base register.
    base: Value,
    /// The instruction being compiled, and how many come before it in its node.
    step: Step,
    count: u8,
    /// Clocks of the running node that are not taken from `Left` yet, up to this instruction.
    clocks: u32,
    /// Clocks that this instruction takes, as far as they are known when compiling.
    now: u32,
    /// Clocks that only the running code knows.
    later: Vec<Value>,
    /// What the last instruction worked out for the end of its node: an address, or a part of the mode.
    pulled: Option<Value>,
    /// What this node has seen of memory.
    seen: Seen,
    /// Where instructions of this node go when the interpreter has to run them.
    ways_out: Vec<WayOut>,
}

/// A block to fill with the way back to the interpreter, once the node is done.
#[derive(Clone, Copy)]
struct WayOut {
    block: Block,
    key: Key,
    count: u8,
    clocks: u32,
}

/// Turns a region into a function.
#[must_use]
pub fn build(view: View, region: &Region, own: &[Run], config: TargetFrontendConfig) -> Function {
    let mut function = Backend::new_function(Backend::region_signature());
    let mut context = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut function, &mut context);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let blocks = region.nodes.iter().map(|_| b.create_block()).collect();
    let exit = b.create_block();
    let vars = std::array::from_fn(|_| b.declare_var(types::I32));
    let base = b.ins().get_pinned_reg(types::I64);
    let mut emitter = Emitter {
        b,
        view,
        region,
        own,
        blocks,
        exit,
        vars,
        base,
        step: region.nodes[0].steps[0],
        count: 0,
        clocks: 0,
        now: 0,
        later: Vec::new(),
        pulled: None,
        seen: Seen::default(),
        ways_out: Vec::new(),
    };
    emitter.enter(entry);
    for index in 0..region.nodes.len() {
        emitter.node(index);
    }
    emitter.fill_exit();
    let mut b = emitter.b;
    b.seal_all_blocks();
    b.finalize(config);
    function
}

impl<'a> Ops<'a> for Emitter<'a> {
    fn builder(&mut self) -> &mut FunctionBuilder<'a> {
        &mut self.b
    }
}

impl Emitter<'_> {
    fn get(&mut self, reg: Reg) -> Value {
        self.b.use_var(self.vars[reg as usize])
    }

    fn set(&mut self, reg: Reg, value: Value) {
        self.b.def_var(self.vars[reg as usize], value);
    }

    fn mode(&self) -> Mode {
        self.step.key.mode()
    }

    /// The bits of a value of this width.
    const fn mask(wide: bool) -> u32 {
        if wide { 0xffff } else { 0xff }
    }

    /// The whole accumulator.
    fn whole_a(&mut self, mode: Mode) -> Value {
        let a = self.get(Reg::A);
        if !mode.has(M) {
            return a;
        }
        let high = self.get(Reg::High);
        self.b.ins().bor(a, high)
    }

    fn set_whole_a(&mut self, value: Value, mode: Mode) {
        if mode.has(M) {
            let low = self.and(value, 0xff);
            let high = self.and(value, 0xff00);
            self.set(Reg::A, low);
            self.set(Reg::High, high);
        } else {
            self.set(Reg::A, value);
        }
    }

    /// Takes over the registers from the code before this region.
    fn enter(&mut self, entry: Block) {
        let params: Vec<Value> = self.b.block_params(entry).to_vec();
        self.set(Reg::Left, params[0]);
        self.take_a(params[1], self.mode());
        self.set(Reg::X, params[2]);
        self.set(Reg::Y, params[3]);
        self.set(Reg::S, params[4]);
        let flags = self.b.ins().ireduce(types::I32, params[5]);
        self.set_flags(flags);
        // Whether the code is there is only checked at the start.
        if !self.own.is_empty() {
            self.b.ins().jump(self.blocks[0], &[]);
            return;
        }
        let modes = self.region.nodes.iter().map(|node| node.key.mode());
        // In some nodes the accumulator is in other registers.
        let is_other = |mode: &Mode| mode.has(M) != self.mode().has(M);
        let others: Vec<(usize, Mode)> = modes
            .enumerate()
            .filter(|(_, mode)| is_other(mode))
            .collect();
        let mut starts = self.blocks.clone();
        for &(node, _) in &others {
            starts[node] = self.b.create_block();
        }
        stubs::choose(&mut self.b, params[5], &starts);
        for (node, mode) in others {
            self.b.switch_to_block(starts[node]);
            self.b.set_cold_block(starts[node]);
            self.take_a(params[1], mode);
            self.b.ins().jump(self.blocks[node], &[]);
        }
    }

    /// Takes over the accumulator for code in this mode.
    fn take_a(&mut self, value: Value, mode: Mode) {
        self.set_whole_a(value, mode);
        if !mode.has(M) {
            let zero = self.number(0);
            self.set(Reg::High, zero);
        }
    }

    /// Takes the four flags from their places in the status.
    fn set_flags(&mut self, status: Value) {
        let n = self.left(status, 8);
        let v = self.left(status, 9);
        let c = self.and(status, u32::from(flag::C));
        let z = self.and(status, u32::from(flag::Z));
        let z = self.b.ins().bxor_imm_u(z, i64::from(flag::Z));
        self.set(Reg::N, n);
        self.set(Reg::V, v);
        self.set(Reg::C, c);
        self.set(Reg::Z, z);
    }

    /// Puts the four flags in their places in the status.
    fn flags(&mut self) -> Value {
        let n = self.get(Reg::N);
        let n = self.right(n, 8);
        let n = self.and(n, u32::from(flag::N));
        let v = self.get(Reg::V);
        let v = self.right(v, 9);
        let v = self.and(v, u32::from(flag::V));
        let z = self.get(Reg::Z);
        let z = self.is(IntCC::Equal, z, 0);
        let z = self.widen(z, types::I32);
        let z = self.left(z, 1);
        let c = self.get(Reg::C);
        let nv = self.b.ins().bor(n, v);
        let zc = self.b.ins().bor(z, c);
        self.b.ins().bor(nv, zc)
    }

    /// The registers as the next region takes them. `clocks` are those not yet taken from `Left`.
    fn registers(&mut self, clocks: u32, mode: Mode, flags: Value) -> [Value; 6] {
        let left = self.get(Reg::Left);
        let left = self.minus(left, clocks);
        let a = self.whole_a(mode);
        let x = self.get(Reg::X);
        let y = self.get(Reg::Y);
        let s = self.get(Reg::S);
        let status = self.widen(flags, types::I64);
        [left, a, x, y, s, status]
    }

    fn minus(&mut self, value: Value, clocks: u32) -> Value {
        let clocks = self.number(clocks);
        self.b.ins().isub(value, clocks)
    }

    /// Ends the current block with the way back to the interpreter, at this place.
    fn leave(&mut self, at: Key, count: u8, clocks: u32) {
        self.leave_with(at.mode(), at.status(count), clocks);
    }

    /// The same with the whole status but the flags.
    fn leave_with(&mut self, mode: Mode, status: u64, clocks: u32) {
        let left = self.get(Reg::Left);
        let left = self.minus(left, clocks);
        let a = self.whole_a(mode);
        let place = self.b.ins().iconst(types::I64, status.cast_signed());
        let params = [left, a, place].map(BlockArg::Value);
        self.b.ins().jump(self.exit, &params);
    }

    /// Fills the block that all ways back share. It would be most of the code if each had its own.
    fn fill_exit(&mut self) {
        self.b.set_cold_block(self.exit);
        for size in [types::I32, types::I32, types::I64] {
            self.b.append_block_param(self.exit, size);
        }
        self.b.switch_to_block(self.exit);
        let [left, a, place] = std::array::from_fn(|index| self.b.block_params(self.exit)[index]);
        let flags = self.flags();
        let flags = self.widen(flags, types::I64);
        let status = self.b.ins().bor(flags, place);
        let others = [Reg::X, Reg::Y, Reg::S].map(|reg| self.get(reg));
        self.go(
            stubs::LEAVE,
            &[left, a, others[0], others[1], others[2], status],
        );
    }

    /// Ends the block with a jump to another piece of compiled code.
    fn go(&mut self, target: u64, values: &[Value]) {
        let function = stubs::import(&mut self.b, target);
        self.b.ins().return_call(function, values);
    }

    /// Lets the interpreter run this instruction when `condition` is not 0.
    /// The registers must still be as they were before the instruction.
    fn leave_if(&mut self, condition: Value) {
        let key = self.step.key;
        let block = match self.ways_out.last() {
            Some(way) if way.key == key => way.block,
            _ => self.b.create_block(),
        };
        self.b.set_cold_block(block);
        self.ways_out.push(WayOut {
            block,
            key,
            count: self.count,
            clocks: self.clocks,
        });
        let on = self.b.create_block();
        self.b.ins().brif(condition, block, &[], on, &[]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
    }

    /// Fills the ways out of a node.
    fn fill_ways_out(&mut self) {
        let mut ways = std::mem::take(&mut self.ways_out);
        ways.dedup_by_key(|way| way.block);
        for way in ways {
            self.b.seal_block(way.block);
            self.b.switch_to_block(way.block);
            self.leave(way.key, way.count, way.clocks);
        }
    }

    fn node(&mut self, index: usize) {
        let region = self.region;
        let node = &region.nodes[index];
        let start = self.blocks[index];
        self.b.switch_to_block(start);
        self.clocks = 0;
        self.seen.forget();
        self.step = node.steps.first().copied().unwrap_or(self.step);
        let repeat = self.find_repeat(node);
        if let Some(repeat) = &repeat {
            self.repeat(repeat);
            // The end of the node goes back to here.
            self.blocks[index] = self.b.create_block();
            self.b.ins().jump(self.blocks[index], &[]);
            self.b.switch_to_block(self.blocks[index]);
        }
        self.check_time(node);
        for (count, step) in (0..).zip(&node.steps) {
            self.step = *step;
            self.count = count;
            self.instruction();
        }
        self.end(node);
        self.blocks[index] = start;
        self.fill_ways_out();
    }

    /// Compiles one instruction, and counts its clocks.
    fn instruction(&mut self) {
        let instr = self.step.instr;
        let key = self.step.key;
        let view = self.view;
        let fetch = view.cost(key.address(), key.mode().has(FAST_ROM));
        self.pulled = None;
        self.now = fetch * u32::from(instr.length) + view.idle() * u32::from(instr.idle);
        match instr.op {
            Op::Read(op) => self.read(&instr, op),
            Op::Write(op) => self.write(&instr, op),
            Op::Modify(op) => self.modify(&instr, op),
            Op::Implied(op) => self.implied(&instr, op),
            Op::Push(op) => self.push(&instr, op),
            Op::Pull(op) => self.pull(&instr, op),
            Op::Jump(op) => self.jump(&instr, op),
            Op::Long(op) => self.move_byte(&instr, op),
            // The end of the node does these.
            Op::Branch(_) => {}
        }
        self.clocks += self.now;
        for clocks in std::mem::take(&mut self.later) {
            let left = self.get(Reg::Left);
            let left = self.b.ins().isub(left, clocks);
            self.set(Reg::Left, left);
        }
    }

    /// Stops at the start of a node when the time is up. Right before an exact event, a node still
    /// runs if it certainly ends before that.
    fn check_time(&mut self, node: &Node) {
        let left = self.get(Reg::Left);
        let (on, near, stop) = (
            self.b.create_block(),
            self.b.create_block(),
            self.b.create_block(),
        );
        self.b.set_cold_block(near);
        self.b.set_cold_block(stop);
        let time = self.b.ins().icmp_imm_s(IntCC::SignedGreaterThan, left, 0);
        self.b.ins().brif(time, on, &[], near, &[]);
        self.b.seal_block(near);
        self.b.switch_to_block(near);
        let slack = self.load_frame(offset_of!(Frame, slack), types::I32);
        let until_event = self.b.ins().iadd(left, slack);
        let time = i64::from(node.longest_time()) - i64::from(LONGEST_TIME);
        let fits = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThan, left, time.min(0));
        let before = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThan, until_event, 0);
        let both = self.b.ins().band(fits, before);
        self.b.ins().brif(both, on, &[], stop, &[]);
        self.b.seal_block(on);
        self.b.seal_block(stop);
        self.b.switch_to_block(stop);
        self.leave(node.key, 0, 0);
        self.b.switch_to_block(on);
    }
}
