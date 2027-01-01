//! Turns a region of the SPC700 into one Cranelift function.
//!
//! Every value is 32 bits wide with the unused upper bits 0. The interpreter, `spc`, is the
//! reference for what each instruction does.

use super::super::decode::{Condition, Implied, Jump, Mode, Op, Reg as Register, flag};
use super::super::memory::Frame;
use super::graph::{End, Node, Place, Region, Step};
use super::late::{FIRST_PAGE, LAST_PAGE, Late};
use super::status::{CARRY, HALF, OVERFLOW, PLACE, STOP};
use super::{Stop, in_frame, number_of};
use crate::bits::{high_byte, low_byte};
use crate::recomp::backend::Backend;
use crate::recomp::cpu::memory::flags;
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block, BlockArg, Function, InstBuilder, Type, Value, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use std::mem::offset_of;

/// What a region keeps in registers.
#[derive(Clone, Copy)]
pub enum Reg {
    /// Cycles until the SPC700 must stop, not yet less those of the running node.
    Left,
    A,
    X,
    Y,
    S,
    /// The last result, as in the status: Z is set when the lower byte is 0, N when bit 7 or 15 is 1.
    Result,
    /// The C flag, 0 or 1.
    C,
    /// The V flag, in bit 7. The other bits mean nothing.
    V,
    /// The H flag, in bit 4. The other bits mean nothing.
    H,
}
const REGS: usize = 9;

pub struct Emitter<'a> {
    pub b: FunctionBuilder<'a>,
    region: &'a Region,
    /// One for each node.
    blocks: Vec<Block>,
    /// The way back to Rust.
    exit: Block,
    vars: [Variable; REGS],
    /// The base register.
    pub base: Value,
    pub step: Step,
    /// Cycles of the running node that are not taken from `Left` yet, with this instruction.
    pub cycles: u32,
    /// What the last instruction worked out for the end of its node: an address, or a condition.
    pub result: Option<Value>,
    /// Not 0 when a write to a register makes the code stop after this instruction.
    pub stop: Option<Value>,
}

impl<'a> Ops<'a> for Emitter<'a> {
    fn builder(&mut self) -> &mut FunctionBuilder<'a> {
        &mut self.b
    }
}

/// Turns a region into a function.
pub fn build(region: &Region, config: TargetFrontendConfig) -> Function {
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
        region,
        blocks,
        exit,
        vars,
        base,
        step: region.nodes[0].steps[0],
        cycles: 0,
        result: None,
        stop: None,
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

impl Emitter<'_> {
    pub fn get(&mut self, reg: Reg) -> Value {
        self.b.use_var(self.vars[reg as usize])
    }

    pub fn set(&mut self, reg: Reg, value: Value) {
        self.b.def_var(self.vars[reg as usize], value);
    }

    pub fn load_frame(&mut self, offset: i32, size: Type) -> Value {
        self.b.ins().load(size, flags(), self.base, offset)
    }

    /// Takes over the registers from the code before this region.
    fn enter(&mut self, entry: Block) {
        let params: Vec<Value> = self.b.block_params(entry).to_vec();
        for (reg, &value) in [Reg::Left, Reg::A, Reg::X, Reg::Y, Reg::S]
            .iter()
            .zip(&params)
        {
            self.set(*reg, value);
        }
        let status = self.b.ins().ireduce(types::I32, params[5]);
        let result = self.and(status, 0xffff);
        self.set(Reg::Result, result);
        let carry = self.right(status, CARRY);
        let carry = self.and(carry, 1);
        self.set(Reg::C, carry);
        let overflow = self.right(status, OVERFLOW - 7);
        self.set(Reg::V, overflow);
        let half = self.right(status, HALF - 4);
        self.set(Reg::H, half);
        self.b.ins().jump(self.blocks[0], &[]);
    }

    /// The flags as the next region takes them.
    fn status(&mut self) -> Value {
        let carry = self.get(Reg::C);
        let carry = self.left(carry, CARRY);
        let overflow = self.get(Reg::V);
        let overflow = self.and(overflow, 0x80);
        let overflow = self.left(overflow, OVERFLOW - 7);
        let half = self.get(Reg::H);
        let half = self.and(half, 0x10);
        let half = self.left(half, HALF - 4);
        let result = self.get(Reg::Result);
        let status = [carry, overflow, half]
            .into_iter()
            .fold(result, |all, flag| self.b.ins().bor(all, flag));
        self.widen(status, types::I64)
    }

    /// The registers as the next region takes them.
    fn registers(&mut self) -> [Value; 6] {
        let left = self.left_after();
        let others = [Reg::A, Reg::X, Reg::Y, Reg::S].map(|reg| self.get(reg));
        let status = self.status();
        [left, others[0], others[1], others[2], others[3], status]
    }

    /// Cycles that are left after this instruction.
    pub fn left_after(&mut self) -> Value {
        let left = self.get(Reg::Left);
        self.minus(left, self.cycles)
    }

    fn minus(&mut self, value: Value, cycles: u32) -> Value {
        let cycles = self.number(cycles);
        self.b.ins().isub(value, cycles)
    }

    /// Ends the block with the way back to Rust. The SPC700 is at this place.
    fn leave(&mut self, place: Place, why: Stop) {
        let bits = u64::from(number_of(place.key())) | u64::from(why as u8) << STOP;
        let place = (bits << PLACE).cast_signed();
        let place = self.b.ins().iconst(types::I64, place);
        self.leave_at(place);
    }

    /// The place and the reason are in the upper half of `place`.
    fn leave_at(&mut self, place: Value) {
        let left = self.left_after();
        let params = [left, place].map(BlockArg::Value);
        self.b.ins().jump(self.exit, &params);
    }

    /// Fills the block that all ways back share.
    fn fill_exit(&mut self) {
        self.b.set_cold_block(self.exit);
        for size in [types::I32, types::I64] {
            self.b.append_block_param(self.exit, size);
        }
        self.b.switch_to_block(self.exit);
        let [left, place] = std::array::from_fn(|index| self.b.block_params(self.exit)[index]);
        let status = self.status();
        let status = self.b.ins().bor(status, place);
        let others = [Reg::A, Reg::X, Reg::Y, Reg::S].map(|reg| self.get(reg));
        let values = [left, others[0], others[1], others[2], others[3], status];
        for (value, (_, offset)) in values.into_iter().zip(super::fields()) {
            self.b.ins().store(flags(), value, self.base, offset);
        }
        self.b.ins().return_(&[]);
    }

    /// Goes back to Rust at this place when `condition` is not 0.
    fn leave_if(&mut self, condition: Value, place: Place, why: Stop) {
        let (rare, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(rare);
        self.b.ins().brif(condition, rare, &[], on, &[]);
        self.b.seal_block(rare);
        self.b.seal_block(on);
        self.b.switch_to_block(rare);
        self.leave(place, why);
        self.b.switch_to_block(on);
    }

    fn node(&mut self, index: usize) {
        let region = self.region;
        let node = &region.nodes[index];
        self.b.switch_to_block(self.blocks[index]);
        self.cycles = 0;
        self.look_at_time(node);
        for step in &node.steps {
            self.step = *step;
            self.cycles += u32::from(step.instr.cycles);
            self.instruction();
            if let Some(stop) = self.stop.take() {
                self.leave_if(stop, step.next(), Stop::Missing);
            }
        }
        self.end(node);
    }

    /// Goes back to Rust if there is no time for the whole node, unless it may end late.
    fn look_at_time(&mut self, node: &Node) {
        let left = self.get(Reg::Left);
        let last = i64::from(node.time_to_last());
        let compare = IntCC::SignedLessThanOrEqual;
        let is_late = self.b.ins().icmp_imm_s(compare, left, last);
        let Some(late) = Late::of(node) else {
            return self.leave_if(is_late, node.place, Stop::Time);
        };
        let [rare, on, stop] = [(); 3].map(|()| self.b.create_block());
        for block in [rare, stop] {
            self.b.set_cold_block(block);
        }
        self.b.ins().brif(is_late, rare, &[], on, &[]);
        self.b.seal_block(rare);
        self.b.switch_to_block(rare);
        let time = i64::from(late.time);
        let compare = IntCC::SignedGreaterThan;
        let in_time = self.b.ins().icmp_imm_s(compare, left, time);
        let allowed = self.load_frame(in_frame(offset_of!(Frame, may_be_late)), types::I32);
        let mut may = self.widen(in_time, types::I32);
        may = self.b.ins().band(may, allowed);
        for place in late.pages {
            let page = self.load_frame(i32::from(place), types::I8);
            let page = self.widen(page, types::I32);
            let offset = self.plus(page, -i32::from(FIRST_PAGE));
            let compare = IntCC::UnsignedLessThanOrEqual;
            let is_free = self.is(compare, offset, u32::from(LAST_PAGE - FIRST_PAGE));
            let is_free = self.widen(is_free, types::I32);
            may = self.b.ins().band(may, is_free);
        }
        self.b.ins().brif(may, on, &[], stop, &[]);
        self.b.seal_block(stop);
        self.b.seal_block(on);
        self.b.switch_to_block(stop);
        self.leave(node.place, Stop::Time);
        self.b.switch_to_block(on);
    }

    fn instruction(&mut self) {
        let instr = self.step.instr;
        let operand = instr.operand;
        match instr.op {
            Op::Read(alu, reg, mode) => {
                let value = self.load(mode, operand);
                self.combine_reg(alu, reg, value);
            }
            Op::Combine(alu, pair) => self.combine_pair(alu, pair, operand),
            Op::Store(reg, mode) => {
                let spot = self.spot(mode, operand);
                let value = self.register(reg);
                self.put(spot, value);
            }
            Op::Change(change, mode) => {
                let spot = self.spot(mode, operand);
                let value = self.byte(spot);
                let value = self.change(change, value);
                self.put(spot, value);
            }
            Op::ChangeReg(change, reg) => {
                let value = self.register(reg);
                let value = self.change(change, value);
                self.set_register(reg, value);
            }
            Op::Word(word) => self.word(word, low_byte(operand)),
            Op::Bit(bit) => self.bit(bit, operand),
            Op::PutBit(bit, on) => self.put_bit(bit, on, low_byte(operand)),
            Op::TestBits(set) => self.test_bits(set, operand),
            Op::Branch(condition) => self.result = Some(self.holds(condition)),
            Op::Jump(jump) => self.jump(jump),
            Op::Move(from, to) => {
                let value = self.register(from);
                self.set_register(to, value);
                if to != Register::Stack {
                    self.set(Reg::Result, value);
                }
            }
            Op::Push(reg) => {
                let value = self.register(reg);
                self.push(value);
            }
            Op::Pull(reg) => {
                let value = self.pull();
                self.set_register(reg, value);
            }
            Op::Implied(implied) => self.implied(implied),
        }
    }

    pub fn register(&mut self, reg: Register) -> Value {
        match reg {
            Register::A => self.get(Reg::A),
            Register::X => self.get(Reg::X),
            Register::Y => self.get(Reg::Y),
            Register::Stack => self.get(Reg::S),
            Register::Flags => self.flags(),
        }
    }

    /// The flags are never pulled here.
    pub fn set_register(&mut self, reg: Register, value: Value) {
        match reg {
            Register::A => self.set(Reg::A, value),
            Register::X => self.set(Reg::X, value),
            Register::Y => self.set(Reg::Y, value),
            Register::Stack => self.set(Reg::S, value),
            Register::Flags => {}
        }
    }

    /// All flags in their places in the processor.
    fn flags(&mut self) -> Value {
        let n = self.negative();
        let n = self.left(n, 7);
        let zero = self.zero();
        let z = self.left(zero, 1);
        let v = self.get(Reg::V);
        let v = self.right(v, 1);
        let v = self.and(v, flag::V.into());
        let h = self.get(Reg::H);
        let h = self.right(h, 1);
        let h = self.and(h, flag::H.into());
        let kept = self.load_frame(in_frame(offset_of!(Frame, kept)), types::I32);
        let page = if self.step.place.high_page {
            flag::P
        } else {
            0
        };
        let page = self.number(page.into());
        let c = self.get(Reg::C);
        [n, z, v, h, kept, page]
            .into_iter()
            .fold(c, |all, flag| self.b.ins().bor(all, flag))
    }

    /// The N flag, 0 or 1.
    fn negative(&mut self) -> Value {
        let result = self.get(Reg::Result);
        let bits = self.and(result, 0x8080);
        let is = self.is(IntCC::NotEqual, bits, 0);
        self.widen(is, types::I32)
    }

    /// The Z flag, 0 or 1.
    fn zero(&mut self) -> Value {
        let result = self.get(Reg::Result);
        let low = self.and(result, 0xff);
        let is = self.is(IntCC::Equal, low, 0);
        self.widen(is, types::I32)
    }

    /// Not 0 when the branch jumps. It also does the other work of the instruction.
    fn holds(&mut self, condition: Condition) -> Value {
        let first = low_byte(self.step.instr.operand);
        match condition {
            Condition::Always => self.number(1),
            Condition::Flag(flags, on) => self.has_flag(flags, on),
            Condition::Bit(bit, on) => {
                let value = self.load(Mode::Direct, first.into());
                let bit = self.and(value, 1 << bit);
                self.is(condition_of(on), bit, 0)
            }
            Condition::NotEqual | Condition::NotEqualX => {
                let mode = if condition == Condition::NotEqual {
                    Mode::Direct
                } else {
                    Mode::DirectX
                };
                let value = self.load(mode, first.into());
                let a = self.get(Reg::A);
                self.b.ins().icmp(IntCC::NotEqual, a, value)
            }
            Condition::Countdown => {
                let spot = self.spot(Mode::Direct, first.into());
                let value = self.byte(spot);
                let value = self.plus(value, -1);
                let value = self.and(value, 0xff);
                self.put(spot, value);
                value
            }
            Condition::CountdownY => {
                let y = self.get(Reg::Y);
                let y = self.plus(y, -1);
                let y = self.and(y, 0xff);
                self.set(Reg::Y, y);
                y
            }
        }
    }

    fn has_flag(&mut self, flags: u8, on: bool) -> Value {
        let result = self.get(Reg::Result);
        let (value, on) = match flags {
            flag::Z => (self.and(result, 0xff), !on),
            flag::N => (self.and(result, 0x8080), on),
            flag::C => (self.get(Reg::C), on),
            _ => {
                let overflow = self.get(Reg::V);
                (self.and(overflow, 0x80), on)
            }
        };
        self.is(condition_of(on), value, 0)
    }

    fn jump(&mut self, jump: Jump) {
        let operand = self.step.instr.operand;
        let target = match jump {
            Jump::PointerX => Some(self.jump_table(operand)),
            Jump::CallTable(row) => {
                Some(self.fixed_word(super::super::spc::CALL_TABLE - 2 * u16::from(row)))
            }
            Jump::Return => {
                let low = self.pull();
                let high = self.pull();
                let high = self.left(high, 8);
                Some(self.b.ins().bor(low, high))
            }
            Jump::Absolute | Jump::Call | Jump::CallPage | Jump::Break | Jump::ReturnInterrupt => {
                None
            }
        };
        if matches!(jump, Jump::Call | Jump::CallPage | Jump::CallTable(_)) {
            let back = self.step.next_pc();
            for byte in [high_byte(back), low_byte(back)] {
                let byte = self.number(byte.into());
                self.push(byte);
            }
        }
        self.result = target;
    }

    fn end(&mut self, node: &Node) {
        match node.end {
            End::Next(place) | End::Again(place) => {
                let last = node.steps.last().map(|step| step.instr.op);
                self.cycles += taken(last);
                self.go_on(place, matches!(node.end, End::Again(_)));
            }
            End::Branch {
                taken: target,
                again,
                next,
                ..
            } => {
                let condition = self.result();
                let blocks = [self.b.create_block(), self.b.create_block()];
                self.b.ins().brif(condition, blocks[0], &[], blocks[1], &[]);
                let cycles = self.cycles;
                let last = node.steps.last().map(|step| step.instr.op);
                let ways = [(target, again, taken(last)), (next, false, 0)];
                for (block, (place, again, more)) in blocks.into_iter().zip(ways) {
                    self.b.seal_block(block);
                    self.b.switch_to_block(block);
                    self.cycles = cycles + more;
                    self.go_on(place, again);
                }
            }
            End::Call(place) => {
                let index = self
                    .b
                    .ins()
                    .iconst(types::I64, i64::from(number_of(place.key())));
                self.go_out(index);
            }
            End::Dynamic => {
                let page = number_of(self.step.place.key()) & 0x1_0000;
                let target = self.result();
                let index = self.widen(target, types::I64);
                let index = self.b.ins().bor_imm_u(index, i64::from(page));
                self.go_out(index);
            }
            End::Leave(place) => self.leave(place, Stop::Cannot),
        }
    }

    /// What the last instruction worked out.
    fn result(&mut self) -> Value {
        match self.result.take() {
            Some(value) => value,
            None => self.number(0),
        }
    }

    /// Goes to a node of this region, or to another region.
    fn go_on(&mut self, place: Place, again: bool) {
        if again {
            self.compare_pass(place);
        }
        if let Some(&index) = self.region.index.get(&place) {
            let left = self.left_after();
            self.set(Reg::Left, left);
            self.b.ins().jump(self.blocks[index], &[]);
            return;
        }
        let index = self
            .b
            .ins()
            .iconst(types::I64, i64::from(number_of(place.key())));
        self.go_out(index);
    }

    /// Goes back to Rust if the registers are those of the last jump back to this place. It may wait there.
    fn compare_pass(&mut self, place: Place) {
        let slot = offset_of!(Frame, seen) + 4 * usize::from(place.pc & 7);
        let before = self.load_frame(in_frame(slot), types::I32);
        let mut now = self.get(Reg::A);
        for (reg, shift) in [(Reg::X, 8), (Reg::Y, 16), (Reg::S, 24)] {
            let value = self.get(reg);
            let value = self.left(value, shift);
            now = self.b.ins().bor(now, value);
        }
        let is_same = self.b.ins().icmp(IntCC::Equal, before, now);
        self.leave_if(is_same, place, Stop::Back);
        let (offset, base) = (in_frame(slot), self.base);
        self.b.ins().store(flags(), now, base, offset);
    }

    /// Goes to the region at a place, if it is in the table.
    fn go_out(&mut self, index: Value) {
        let table = self.load_frame(in_frame(offset_of!(Frame, table)), types::I64);
        let offset = self.b.ins().ishl_imm_u(index, 3);
        let entry = self.b.ins().iadd(table, offset);
        let code = self.b.ins().load(types::I64, flags(), entry, 0);
        let (there, missing) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(missing);
        self.b.ins().brif(code, there, &[], missing, &[]);
        for block in [there, missing] {
            self.b.seal_block(block);
        }
        self.b.switch_to_block(missing);
        let why = i64::from(Stop::Missing as u8) << STOP;
        let place = self.b.ins().bor_imm_u(index, why);
        let place = self.b.ins().ishl_imm_u(place, i64::from(PLACE));
        self.leave_at(place);
        self.b.switch_to_block(there);
        let values = self.registers();
        let signature = self.b.import_signature(Backend::region_signature());
        self.b.ins().return_call_indirect(signature, code, &values);
    }

    fn implied(&mut self, implied: Implied) {
        match implied {
            Implied::Multiply => {
                let (y, a) = (self.get(Reg::Y), self.get(Reg::A));
                let product = self.b.ins().imul(y, a);
                let low = self.and(product, 0xff);
                let high = self.right(product, 8);
                self.set(Reg::A, low);
                self.set(Reg::Y, high);
                self.set(Reg::Result, high);
            }
            Implied::SwapNibbles => {
                let a = self.get(Reg::A);
                let (low, high) = (self.right(a, 4), self.left(a, 4));
                let high = self.and(high, 0xf0);
                let a = self.b.ins().bor(low, high);
                self.set(Reg::A, a);
                self.set(Reg::Result, a);
            }
            Implied::Flags(flags, on) => self.put_flags(flags, on),
            Implied::NotCarry => {
                let carry = self.get(Reg::C);
                let carry = self.b.ins().bxor_imm_u(carry, 1);
                self.set(Reg::C, carry);
            }
            Implied::LoadNext => {
                let a = self.load(Mode::AtX, 0);
                self.set(Reg::A, a);
                self.set(Reg::Result, a);
                self.next_x();
            }
            Implied::StoreNext => {
                let spot = self.spot(Mode::AtX, 0);
                let a = self.get(Reg::A);
                self.put(spot, a);
                self.next_x();
            }
            // The last four leave.
            Implied::Nop
            | Implied::Divide
            | Implied::AdjustAdd
            | Implied::AdjustSub
            | Implied::Halt => {}
        }
    }

    fn next_x(&mut self) {
        let x = self.get(Reg::X);
        let x = self.plus(x, 1);
        let x = self.and(x, 0xff);
        self.set(Reg::X, x);
    }

    /// Only C is ever set or cleared alone, and V with H. The place of the direct page is known.
    fn put_flags(&mut self, flags: u8, on: bool) {
        let all = self.number(if on { 0xff } else { 0 });
        for (bit, reg) in [(flag::V, Reg::V), (flag::H, Reg::H)] {
            if flags & bit != 0 {
                self.set(reg, all);
            }
        }
        if flags & flag::C != 0 {
            let carry = self.number(on.into());
            self.set(Reg::C, carry);
        }
    }
}

const fn condition_of(on: bool) -> IntCC {
    if on { IntCC::NotEqual } else { IntCC::Equal }
}

/// A branch that jumps takes two cycles more.
const fn taken(op: Option<Op>) -> u32 {
    if matches!(op, Some(Op::Branch(_))) {
        2
    } else {
        0
    }
}
