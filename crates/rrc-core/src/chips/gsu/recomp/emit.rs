//! Turns a region of the Super FX into one Cranelift function.
//!
//! Every value is 32 bits wide with the unused upper bits 0. The interpreter, `run`, is the reference
//! for what each instruction does.

use super::super::pixels::Row;
use super::super::status::{ALT1, ALT2};
use super::super::{CACHE, Frame, Gsu, LINE};
use super::graph::{End, Flow, Node, Place, Prefix, Region, Step, changed};
use super::{CARRY, OVERFLOW, in_chip, in_frame};
use crate::recomp::backend::Backend;
use crate::recomp::cpu::memory::flags;
use crate::recomp::key::KEY_SHIFT;
use crate::recomp::ops::Ops;
use crate::recomp::stubs::{DISPATCH, LEAVE, choose, import};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, Block, BlockArg, Function, InstBuilder, Signature, Type, Value, types,
};
use cranelift_codegen::isa::{CallConv, TargetFrontendConfig};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use std::mem::offset_of;

/// What a region keeps in registers.
#[derive(Clone, Copy)]
pub enum Reg {
    /// R0 to R14.
    R(u8),
    /// The last address in the RAM.
    LastRam,
    /// The byte at R14.
    RomData,
    Color,
    /// A bit for each line of the cache.
    Cached,
    /// Clocks until the chip must stop, not yet less those in `clocks`.
    Left,
    /// What `Left` will be when the ROM and the RAM are ready.
    RomLeft,
    RamLeft,
    /// S is bit 15 of the first, and Z is set when the second is 0.
    Sign,
    Zero,
    /// 0 or 1.
    Carry,
    /// In bit 15. The other bits mean nothing.
    Overflow,
}
const REGS: usize = 26;

impl Reg {
    const fn index(self) -> usize {
        match self {
            Self::R(n) => n as usize,
            Self::LastRam => changed::LAST_RAM as usize,
            Self::RomData => changed::ROM_DATA as usize,
            Self::Color => changed::COLOR as usize,
            Self::Cached => changed::CACHED as usize,
            Self::Left => 19,
            Self::RomLeft => 20,
            Self::RamLeft => 21,
            Self::Sign => 22,
            Self::Zero => 23,
            Self::Carry => 24,
            Self::Overflow => 25,
        }
    }
}

/// Registers that regions find in the chip, by their number: where, and how large.
fn home(index: usize) -> (i32, Type) {
    match index {
        0..15 => (in_chip(offset_of!(Gsu, r) + 2 * index), types::I16),
        15 => (in_chip(offset_of!(Gsu, last_ram)), types::I16),
        16 => (in_chip(offset_of!(Gsu, rom_data)), types::I8),
        17 => (in_chip(offset_of!(Gsu, color)), types::I8),
        _ => (in_chip(offset_of!(Gsu, cached)), types::I32),
    }
}
const HOMES: usize = 19;

/// Where the banks are that are in use, as in the frame.
#[derive(Clone, Copy)]
pub enum Start {
    Rom,
    RomMask,
    Ram,
}

impl Start {
    const ALL: [Self; 3] = [Self::Rom, Self::RomMask, Self::Ram];

    const fn home(self) -> (usize, Type) {
        match self {
            Self::Rom => (offset_of!(Frame, rom_start), types::I64),
            Self::RomMask => (offset_of!(Frame, rom_mask), types::I32),
            Self::Ram => (offset_of!(Frame, ram_start), types::I64),
        }
    }
}

/// What is known about the time until the ROM or the RAM is ready.
#[derive(Clone, Copy)]
pub enum Busy {
    Unknown,
    /// This many clocks, or fewer.
    AtMost(u32),
    Exactly(u32),
}

impl Busy {
    pub const READY: Self = Self::Exactly(0);

    const fn after(self, clocks: u32) -> Self {
        match self {
            Self::Unknown => Self::Unknown,
            Self::AtMost(rest) => Self::AtMost(rest.saturating_sub(clocks)),
            Self::Exactly(rest) => Self::Exactly(rest.saturating_sub(clocks)),
        }
    }

    /// The same after a time that only the running code knows.
    const fn after_some_time(self) -> Self {
        match self {
            Self::Exactly(rest) => Self::AtMost(rest),
            Self::Unknown | Self::AtMost(_) => self,
        }
    }
}

pub struct Emitter<'a> {
    pub b: FunctionBuilder<'a>,
    pub region: &'a Region,
    /// One for each node.
    blocks: Vec<Block>,
    /// The way back to Rust.
    exit: Block,
    vars: [Variable; REGS],
    /// The base register: the chip.
    pub base: Value,
    starts: [Variable; 3],
    pub ram_mask: u32,
    /// The RAM has more than one bank.
    pub has_ram_banks: bool,
    /// The running instruction, and R15 while it runs.
    pub step: Step,
    pub r15: Value,
    /// Clocks that are not taken from `Left` yet.
    clocks: u32,
    /// Lines of the cache that are full for certain.
    lines: u32,
    pub rom: Busy,
    pub ram: Busy,
    /// The running instruction has set R14.
    pub moved_rom: bool,
    /// What the last instruction worked out for the end of its node: an address.
    pub result: Option<Value>,
}

impl<'a> Ops<'a> for Emitter<'a> {
    fn builder(&mut self) -> &mut FunctionBuilder<'a> {
        &mut self.b
    }
}

/// Turns a region into a function. `ram_mask` is that of an address in the RAM.
pub fn build(region: &Region, ram_mask: u32, config: TargetFrontendConfig) -> Function {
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
    let starts = Start::ALL.map(|start| b.declare_var(start.home().1));
    let nothing = b.ins().iconst(types::I32, 0);
    let place = region.nodes[0].place;
    let mut emitter = Emitter {
        b,
        region,
        blocks,
        exit,
        vars,
        base,
        starts,
        ram_mask: ram_mask & 0xffff,
        has_ram_banks: ram_mask > 0xffff,
        step: Step {
            place,
            op: 1,
            operand: 0,
            length: 1,
        },
        r15: nothing,
        clocks: 0,
        lines: 0,
        rom: Busy::Unknown,
        ram: Busy::Unknown,
        moved_rom: false,
        result: None,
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
        self.b.use_var(self.vars[reg.index()])
    }

    pub fn set(&mut self, reg: Reg, value: Value) {
        self.b.def_var(self.vars[reg.index()], value);
    }

    pub const fn has(&self, flag: u16) -> bool {
        self.step.place.prefix.has(flag)
    }

    /// Where a bank is. Rust puts that in the frame.
    pub fn start(&mut self, which: Start) -> Value {
        self.b.use_var(self.starts[which as usize])
    }

    /// Changes it here and in the frame.
    pub fn set_start(&mut self, which: Start, value: Value) {
        self.b.def_var(self.starts[which as usize], value);
        let (offset, size) = which.home();
        self.put_field(value, in_frame(offset), size);
    }

    /// Takes over the registers from the code before this region.
    fn enter(&mut self, entry: Block) {
        for start in Start::ALL {
            let (offset, size) = start.home();
            let ins = self.b.ins();
            let value = ins.load(size, flags(), self.base, in_frame(offset));
            self.b.def_var(self.starts[start as usize], value);
        }
        let params: Vec<Value> = self.b.block_params(entry).to_vec();
        let regs = [Reg::Left, Reg::RomLeft, Reg::RamLeft, Reg::Sign, Reg::Zero];
        for (reg, &value) in regs.into_iter().zip(&params) {
            self.set(reg, value);
        }
        let status = self.b.ins().ireduce(types::I32, params[5]);
        let carry = self.and(status, 1 << CARRY);
        self.set(Reg::Carry, carry);
        let overflow = self.left(status, 15 - OVERFLOW);
        self.set(Reg::Overflow, overflow);
        for index in 0..HOMES {
            let (offset, size) = home(index);
            let value = match size {
                types::I8 => self.b.ins().uload8(types::I32, flags(), self.base, offset),
                types::I16 => self.b.ins().uload16(types::I32, flags(), self.base, offset),
                _ => self.b.ins().load(size, flags(), self.base, offset),
            };
            self.b.def_var(self.vars[index], value);
        }
        choose(&mut self.b, params[5], &self.blocks);
    }

    /// Puts what the region changes back in the chip.
    fn put_back(&mut self) {
        for index in 0..HOMES {
            if self.region.changes >> index & 1 == 0 {
                continue;
            }
            let value = self.b.use_var(self.vars[index]);
            let (offset, size) = home(index);
            self.put_field(value, offset, size);
        }
    }

    pub fn put_field(&mut self, value: Value, offset: i32, size: Type) {
        match size {
            types::I8 => self.b.ins().istore8(flags(), value, self.base, offset),
            types::I16 => self.b.ins().istore16(flags(), value, self.base, offset),
            _ => self.b.ins().store(flags(), value, self.base, offset),
        };
    }

    fn put_number(&mut self, value: u16, offset: usize, size: Type) {
        let value = self.number(value.into());
        self.put_field(value, in_chip(offset), size);
    }

    /// The registers as the next region takes them. `more` goes into the status, if there is anything.
    fn registers(&mut self, more: Option<Value>) -> [Value; 6] {
        self.settle();
        let overflow = self.get(Reg::Overflow);
        let overflow = self.right(overflow, 15 - OVERFLOW);
        let overflow = self.and(overflow, 1 << OVERFLOW);
        let carry = self.get(Reg::Carry);
        let status = self.b.ins().bor(carry, overflow);
        let mut status = self.widen(status, types::I64);
        if let Some(more) = more {
            status = self.b.ins().bor(status, more);
        }
        let regs = [Reg::Left, Reg::RomLeft, Reg::RamLeft, Reg::Sign, Reg::Zero];
        let [left, rom, ram, sign, zero] = regs.map(|reg| self.get(reg));
        [left, rom, ram, sign, zero, status]
    }

    /// Lets this many clocks pass.
    pub const fn pass(&mut self, clocks: u32) {
        self.clocks += clocks;
        (self.rom, self.ram) = (self.rom.after(clocks), self.ram.after(clocks));
    }

    /// Sets `Left` after a time that only the running code knows.
    pub fn set_left(&mut self, left: Value) {
        self.set(Reg::Left, left);
        (self.rom, self.ram) = (self.rom.after_some_time(), self.ram.after_some_time());
    }

    /// Takes the time that has passed from `Left`.
    pub fn settle(&mut self) {
        let clocks = std::mem::take(&mut self.clocks);
        if clocks > 0 {
            let left = self.get(Reg::Left);
            let left = self.plus(left, -clocks.cast_signed());
            self.set(Reg::Left, left);
        }
    }

    /// The place as the status has it, without the PC.
    fn place_bits(&mut self, base: u16, pc: u16) -> Value {
        let setup = self.region.setup.with_base(base);
        let key = setup.plain_key(self.region.bank, pc);
        self.b.ins().iconst(types::I64, key.status(0).cast_signed())
    }

    /// Ends the block with the way back to Rust, after `count` instructions of the node.
    pub fn leave(&mut self, place: Place, count: u8) {
        if count != 0 {
            self.put_number(count.into(), offset_of!(Gsu, since_boundary), types::I8);
        }
        self.put_prefix(place.prefix);
        self.settle();
        let place = self.place_bits(place.base, place.pc);
        self.b.ins().jump(self.exit, &[BlockArg::Value(place)]);
    }

    /// Fills the block that all ways back share.
    fn fill_exit(&mut self) {
        self.b.set_cold_block(self.exit);
        let place = self.b.append_block_param(self.exit, types::I64);
        self.b.switch_to_block(self.exit);
        self.clocks = 0;
        self.put_back();
        let values = self.registers(Some(place));
        let leave = import(&mut self.b, LEAVE);
        self.b.ins().return_call(leave, &values);
    }

    fn node(&mut self, index: usize) {
        let region = self.region;
        let node: &Node = &region.nodes[index];
        self.b.switch_to_block(self.blocks[index]);
        (self.clocks, self.lines) = (0, 0);
        (self.rom, self.ram) = (Busy::Unknown, Busy::Unknown);
        let left = self.get(Reg::Left);
        let late = self
            .b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThanOrEqual, left, 0);
        let (stop, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(stop);
        self.b.ins().brif(late, stop, &[], on, &[]);
        for block in [stop, on] {
            self.b.seal_block(block);
        }
        self.b.switch_to_block(stop);
        self.leave(node.place, 0);
        self.b.switch_to_block(on);
        if self.is_fill(node) {
            self.fill(node);
        } else if let Some(n) = self.is_clear(node) {
            self.clear(node, n);
        }
        for step in &node.steps {
            self.run(step);
        }
        match &node.end {
            End::Next(place) => self.go_on(*place),
            End::Leave(place, count) => self.leave(*place, *count),
            End::Jump(jump, flow, delay) => {
                self.run(jump);
                self.jump(*flow, *delay);
            }
        }
    }

    /// Runs an instruction that no jump came before.
    fn run(&mut self, step: &Step) {
        for more in 1..=step.length {
            self.fetch(step.place.base, step.place.pc.wrapping_add(more));
        }
        self.r15 = self.number(step.next_pc().into());
        self.instruction(step);
        if step.op == 0x02 {
            self.move_cache(step.place.base, step.base_after(step.next_pc()));
        }
    }

    fn move_cache(&mut self, from: u16, to: u16) {
        if from != to {
            let nothing = self.number(0);
            self.set(Reg::Cached, nothing);
            self.lines = 0;
            self.put_number(to, offset_of!(Gsu, cache_base), types::I16);
        }
    }

    fn instruction(&mut self, step: &Step) {
        self.step = *step;
        self.moved_rom = false;
        match step.op {
            // Prefixes, `NOP` and `CACHE`, which `run` does.
            0x10..=0x1f | 0xb0..=0xbf if !self.has(super::super::status::WITH) => {}
            0x01 | 0x02 | 0x20..=0x2f | 0x3d..=0x3f => {}
            // The end of the node does these.
            0x00 | 0x05..=0x0f => {}
            0x98..=0x9d => self.result = Some(self.register(step.op)),
            0x30..=0x3b | 0x40..=0x4b | 0x90 => self.use_ram(step.op),
            0x4c if self.has(ALT1) => self.read_pixel(),
            0x4c => self.plot(),
            0xa0..=0xaf | 0xf0..=0xff => self.use_operand(step),
            0x4e | 0xdf | 0xef => self.use_color_and_rom(step.op),
            _ => self.calculate(step.op),
        }
        if self.moved_rom {
            self.load_rom();
        }
    }

    pub fn register(&mut self, n: u8) -> Value {
        match n & 15 {
            15 => self.r15,
            n => self.get(Reg::R(n)),
        }
    }

    /// `value` has nothing in its upper bits.
    pub fn set_register(&mut self, n: u8, value: Value) {
        match n & 15 {
            15 => self.result = Some(value),
            n => {
                self.set(Reg::R(n), value);
                self.moved_rom |= n == 14;
            }
        }
    }

    pub fn source(&mut self) -> Value {
        self.register(self.step.place.prefix.from)
    }

    pub fn set_target(&mut self, value: Value) {
        self.set_register(self.step.place.prefix.to, value);
    }

    /// The other operand: a register, or after `ALT2` the number itself.
    pub fn other(&mut self) -> Value {
        let n = self.step.op & 0x0f;
        if self.has(ALT2) {
            self.number(n.into())
        } else {
            self.register(n)
        }
    }

    /// Not 0 when the branch jumps.
    fn condition(&mut self, op: u8) -> Value {
        let (sign, overflow) = (self.get(Reg::Sign), self.get(Reg::Overflow));
        let bit = 0x8000;
        match op {
            0x06 | 0x07 => {
                let less = self.b.ins().bxor(sign, overflow);
                self.bit_is(less, bit, op == 0x07)
            }
            0x08 => self.get(Reg::Zero),
            0x09 => {
                let zero = self.get(Reg::Zero);
                self.is(IntCC::Equal, zero, 0)
            }
            0x0a | 0x0b => self.bit_is(sign, bit, op == 0x0b),
            0x0c | 0x0d => {
                let carry = self.get(Reg::Carry);
                self.bit_is(carry, 1, op == 0x0d)
            }
            _ => self.bit_is(overflow, bit, op == 0x0f),
        }
    }

    fn bit_is(&mut self, value: Value, bit: u32, on: bool) -> Value {
        let value = self.and(value, bit);
        let condition = if on { IntCC::NotEqual } else { IntCC::Equal };
        self.is(condition, value, 0)
    }

    /// Runs the instruction behind a jump, and goes where the jump goes.
    fn jump(&mut self, flow: Flow, [on, there]: [Step; 2]) {
        match flow {
            Flow::Branch(_) => {
                let condition = self.condition(self.step.op);
                self.split(condition, |emitter, taken| {
                    emitter.arrive(if taken { &there } else { &on });
                });
            }
            Flow::Loop(target) => {
                let count = self.get(Reg::Zero);
                self.split(count, |emitter, taken| {
                    if taken {
                        emitter.repeat(&there, target);
                    } else {
                        emitter.arrive(&on);
                    }
                });
            }
            Flow::Jump(_) => self.arrive(&there),
            Flow::Dynamic | Flow::On | Flow::Change | Flow::Leave => {
                let target = self.result.take().unwrap_or(self.r15);
                self.arrive_at(&on, target);
            }
        }
    }

    /// Emits both ways of a branch. The first one is taken when `condition` is not 0.
    pub fn split(&mut self, condition: Value, mut way: impl FnMut(&mut Self, bool)) {
        let blocks = [self.b.create_block(), self.b.create_block()];
        self.b.ins().brif(condition, blocks[0], &[], blocks[1], &[]);
        let before = (self.clocks, self.lines, self.rom, self.ram);
        for (block, taken) in blocks.into_iter().zip([true, false]) {
            self.b.seal_block(block);
            self.b.switch_to_block(block);
            (self.clocks, self.lines, self.rom, self.ram) = before;
            way(self, taken);
        }
    }

    /// `LOOP` jumps to R13. Most of the time that is `target`.
    fn repeat(&mut self, delay: &Step, target: Option<u16>) {
        let start = self.get(Reg::R(13));
        let Some(target) = target else {
            return self.arrive_at(delay, start);
        };
        let is_known = self.is(IntCC::Equal, start, target.into());
        self.split(is_known, |emitter, is_known| {
            if is_known {
                emitter.arrive(delay);
            } else {
                emitter.arrive_at(delay, start);
            }
        });
    }

    fn arrive(&mut self, delay: &Step) {
        self.run(delay);
        self.go_on(delay.after());
    }

    /// The same for an address that is only known now.
    fn arrive_at(&mut self, delay: &Step, pc: Value) {
        self.fetch_at(delay.place.base, pc);
        self.r15 = pc;
        self.instruction(delay);
        let place = Place {
            pc: 0,
            ..delay.after()
        };
        let Some(key) = self.region.key(place) else {
            // Nothing is compiled for that. The interpreter goes on.
            self.put_prefix(place.prefix);
            self.settle();
            let pc = self.status_of(pc);
            let place = self.place_bits(place.base, 0);
            let place = self.b.ins().bor(place, pc);
            self.b.ins().jump(self.exit, &[BlockArg::Value(place)]);
            return;
        };
        self.settle();
        let mut nodes = Switch::new();
        for (pc, index) in self.region.returns_like(place) {
            nodes.set_entry(pc.into(), self.blocks[index]);
        }
        let elsewhere = self.b.create_block();
        nodes.emit(&mut self.b, pc, elsewhere);
        self.b.switch_to_block(elsewhere);
        let pc = self.status_of(pc);
        let status = key.status(0).cast_signed();
        let place = self.b.ins().iconst(types::I64, status);
        let place = self.b.ins().bor(place, pc);
        self.put_back();
        let values = self.registers(Some(place));
        let dispatch = import(&mut self.b, DISPATCH);
        self.b.ins().return_call(dispatch, &values);
    }

    fn status_of(&mut self, pc: Value) -> Value {
        let pc = self.widen(pc, types::I64);
        self.b.ins().ishl_imm_u(pc, i64::from(KEY_SHIFT))
    }

    fn put_prefix(&mut self, prefix: Prefix) {
        if prefix != Prefix::default() {
            self.put_number(prefix.from.into(), offset_of!(Gsu, from), types::I8);
            self.put_number(prefix.to.into(), offset_of!(Gsu, to), types::I8);
            let field = offset_of!(Gsu, frame) + offset_of!(Frame, prefix);
            self.put_number(prefix.flags, field, types::I16);
        }
    }

    /// Goes to a node of this region, or to another region.
    pub fn go_on(&mut self, place: Place) {
        if let Some(&index) = self.region.index.get(&place) {
            self.settle();
            self.b.ins().jump(self.blocks[index], &[]);
            return;
        }
        let Some(key) = self.region.key(place) else {
            return self.leave(place, 0);
        };
        self.put_back();
        let values = self.registers(None);
        let next = import(&mut self.b, key.0);
        self.b.ins().return_call(next, &values);
    }

    /// Lets the time pass that fetching a byte of the program takes.
    fn fetch(&mut self, base: u16, pc: u16) {
        let (memory, cache) = self.region.setup.times();
        let offset = pc.wrapping_sub(base);
        if usize::from(offset) >= CACHE {
            self.wait_for_rom();
            self.pass(memory);
            return;
        }
        let line = line_of(base, pc);
        if self.lines >> line & 1 == 0 {
            self.lines |= 1 << line;
            let cached = self.get(Reg::Cached);
            let is_there = self.and(cached, 1 << line);
            let clocks = u32::from(LINE) * memory - cache;
            self.fill_unless(is_there, |emitter| emitter.number(line), clocks);
        }
        self.pass(cache);
    }

    /// Fills a line of the cache if `is_there` is 0. That takes `clocks`.
    fn fill_unless(&mut self, is_there: Value, line: impl FnOnce(&mut Self) -> Value, clocks: u32) {
        let (fill, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(fill);
        self.b.ins().brif(is_there, on, &[], fill, &[]);
        self.b.seal_block(fill);
        self.b.switch_to_block(fill);
        let line = line(self);
        let nothing = self.number(0);
        self.call(offset_of!(Frame, copy_line), line, nothing);
        let one = self.number(1);
        let bit = self.b.ins().ishl(one, line);
        let cached = self.get(Reg::Cached);
        let cached = self.b.ins().bor(cached, bit);
        self.set(Reg::Cached, cached);
        let left = self.get(Reg::Left);
        let left = self.plus(left, -clocks.cast_signed());
        self.set_left(left);
        self.b.ins().jump(on, &[]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
    }

    /// The same as `fetch` for an address that is only known now.
    fn fetch_at(&mut self, base: u16, pc: Value) {
        let (memory, cache) = self.region.setup.times();
        self.settle();
        let offset = self.plus(pc, -i32::from(base));
        let offset = self.and(offset, 0xffff);
        let size = u32::try_from(CACHE).unwrap_or_default();
        let is_inside = self.is(IntCC::UnsignedLessThan, offset, size);
        let on = self.b.create_block();
        self.split(is_inside, |emitter, is_inside| {
            if is_inside {
                let line = emitter.right(offset, LINE.ilog2());
                let cached = emitter.get(Reg::Cached);
                let is_there = emitter.b.ins().ushr(cached, line);
                let is_there = emitter.and(is_there, 1);
                let clocks = u32::from(LINE) * memory - cache;
                emitter.fill_unless(is_there, |_| line, clocks);
                emitter.pass(cache);
            } else {
                emitter.wait_for_rom();
                emitter.pass(memory);
            }
            emitter.settle();
            emitter.b.ins().jump(on, &[]);
        });
        self.b.seal_block(on);
        self.b.switch_to_block(on);
        (self.rom, self.ram) = (Busy::Unknown, Busy::Unknown);
    }

    /// Calls a function of `calls`.
    pub fn call(&mut self, function: usize, a: Value, b: Value) -> Value {
        let mut signature = Signature::new(CallConv::SystemV);
        let sizes = [types::I64, types::I32, types::I32];
        signature.params.extend(sizes.map(AbiParam::new));
        signature.returns.push(AbiParam::new(types::I32));
        let signature = self.b.import_signature(signature);
        let function = self
            .b
            .ins()
            .load(types::I64, flags(), self.base, in_frame(function));
        let call = self
            .b
            .ins()
            .call_indirect(signature, function, &[self.base, a, b]);
        self.b.inst_results(call)[0]
    }
}

/// The line of the cache with an address.
pub fn line_of(base: u16, pc: u16) -> u32 {
    u32::from(pc.wrapping_sub(base) / LINE)
}

/// Where a field of the row that is drawn is, from the base register.
pub const fn in_row(field: usize) -> i32 {
    in_chip(offset_of!(Gsu, rows) + field)
}

/// The offsets of `Row`.
pub const PLACE: usize = offset_of!(Row, place);
pub const SET: usize = offset_of!(Row, set);
pub const PIXELS: usize = offset_of!(Row, pixels);
