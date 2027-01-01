//! Runs one `Instr` of the SPC700.
//!
//! All cycles are spent before the memory accesses, because most instructions touch memory in
//! their last cycle. The reads that the processor does and ignores are left out.
//!
//! Follows ares, `ares/component/processor/spc700/instructions.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::decode::{
    Alu, Bit, Condition, Implied, Instr, Jump, Mode, Op, Pair, Reg, Word, decode, flag,
};
use crate::bits::{high_byte, low_byte, sign_extend, word};
use crate::state::{Field, State};

/// What the SPC700 is connected to.
pub trait Bus {
    /// The bytes of an instruction, and maybe some after it.
    fn fetch(&mut self, address: u16) -> [u8; 3] {
        [0, 1, 2].map(|index| self.read(address.wrapping_add(index)))
    }

    fn read(&mut self, address: u16) -> u8;
    fn write(&mut self, address: u16, value: u8);
    /// Lets this many cycles pass.
    fn spend(&mut self, cycles: u8);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spc {
    pub pc: u16,
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub s: u8,
    pub p: u8,
    /// After `sleep` or `stop`.
    pub halted: bool,
}

/// Where the 16 words of `tcall` begin, from high to low.
pub const CALL_TABLE: u16 = 0xffde;

/// Runs the instruction at `spc.pc`.
pub fn step(spc: &mut Spc, bus: &mut impl Bus) -> Instr {
    let instr = decode(bus.fetch(spc.pc));
    spc.pc = spc.pc.wrapping_add(u16::from(instr.length));
    bus.spend(instr.cycles);
    spc.execute(bus, &instr);
    instr
}

impl Spc {
    fn execute(&mut self, bus: &mut impl Bus, instr: &Instr) {
        let operand = instr.operand;
        let low = low_byte(operand);
        match instr.op {
            Op::Read(alu, reg, mode) => {
                let value = self.load(bus, mode, operand);
                let result = self.combine(alu, self.reg(reg), value);
                self.set_reg(reg, result);
            }
            Op::Combine(alu, pair) => {
                let (to, value) = self.pair(bus, pair, operand);
                self.combine_in_memory(bus, alu, to, value);
            }
            Op::Store(reg, mode) => {
                let address = self.address(bus, mode, operand);
                bus.write(address, self.reg(reg));
            }
            Op::Change(change, mode) => {
                let address = self.address(bus, mode, operand);
                let value = bus.read(address);
                bus.write(address, self.change(change, value));
            }
            Op::ChangeReg(change, reg) => {
                let value = self.change(change, self.reg(reg));
                self.set_reg(reg, value);
            }
            Op::Word(operation) => self.word(bus, operation, low),
            Op::Bit(operation) => self.bit(bus, operation, operand),
            Op::PutBit(bit, on) => {
                let address = self.direct(low);
                let value = bus.read(address) & !(1 << bit);
                bus.write(address, value | u8::from(on) << bit);
            }
            Op::TestBits(set) => {
                let value = bus.read(operand);
                self.set_nz(self.a.wrapping_sub(value));
                let result = if set { value | self.a } else { value & !self.a };
                bus.write(operand, result);
            }
            Op::Branch(condition) => self.branch(bus, condition, operand),
            Op::Jump(jump) => self.jump(bus, jump, operand),
            Op::Move(from, to) => {
                let value = self.reg(from);
                self.set_reg(to, value);
                if to != Reg::Stack {
                    self.set_nz(value);
                }
            }
            Op::Push(reg) => self.push(bus, self.reg(reg)),
            Op::Pull(reg) => {
                let value = self.pull(bus);
                self.set_reg(reg, value);
            }
            Op::Implied(implied) => self.implied(bus, implied),
        }
    }

    const fn reg(&self, reg: Reg) -> u8 {
        match reg {
            Reg::A => self.a,
            Reg::X => self.x,
            Reg::Y => self.y,
            Reg::Stack => self.s,
            Reg::Flags => self.p,
        }
    }

    const fn set_reg(&mut self, reg: Reg, value: u8) {
        match reg {
            Reg::A => self.a = value,
            Reg::X => self.x = value,
            Reg::Y => self.y = value,
            Reg::Stack => self.s = value,
            Reg::Flags => self.p = value,
        }
    }

    /// An address in the direct page.
    const fn direct(&self, offset: u8) -> u16 {
        word(offset, self.has(flag::P) as u8)
    }

    /// A word in the direct page. It wraps inside the page.
    fn direct_word(&self, bus: &mut impl Bus, offset: u8) -> u16 {
        let low = bus.read(self.direct(offset));
        word(low, bus.read(self.direct(offset.wrapping_add(1))))
    }

    fn address(&self, bus: &mut impl Bus, mode: Mode, operand: u16) -> u16 {
        let low = low_byte(operand);
        match mode {
            Mode::Immediate | Mode::Absolute => operand,
            Mode::AbsoluteX => operand.wrapping_add(u16::from(self.x)),
            Mode::AbsoluteY => operand.wrapping_add(u16::from(self.y)),
            Mode::Direct => self.direct(low),
            Mode::DirectX => self.direct(low.wrapping_add(self.x)),
            Mode::DirectY => self.direct(low.wrapping_add(self.y)),
            Mode::AtX => self.direct(self.x),
            Mode::PointerX => self.direct_word(bus, low.wrapping_add(self.x)),
            Mode::PointerY => self.direct_word(bus, low).wrapping_add(u16::from(self.y)),
        }
    }

    fn load(&self, bus: &mut impl Bus, mode: Mode, operand: u16) -> u8 {
        if mode == Mode::Immediate {
            return low_byte(operand);
        }
        let address = self.address(bus, mode, operand);
        bus.read(address)
    }

    /// The target of an instruction from memory to memory, and the other value.
    fn pair(&self, bus: &mut impl Bus, pair: Pair, operand: u16) -> (u16, u8) {
        let (first, second) = (low_byte(operand), high_byte(operand));
        match pair {
            Pair::DirectDirect => (self.direct(second), bus.read(self.direct(first))),
            Pair::DirectImmediate => (self.direct(second), first),
            Pair::AtXAtY => (self.direct(self.x), bus.read(self.direct(self.y))),
        }
    }

    /// `mov` keeps the flags here, unlike `mov` to a register.
    fn combine_in_memory(&mut self, bus: &mut impl Bus, alu: Alu, to: u16, value: u8) {
        match alu {
            Alu::Load => bus.write(to, value),
            Alu::Cmp => {
                let target = bus.read(to);
                self.combine(alu, target, value);
            }
            Alu::Or | Alu::And | Alu::Eor | Alu::Adc | Alu::Sbc => {
                let target = bus.read(to);
                bus.write(to, self.combine(alu, target, value));
            }
        }
    }

    fn word(&mut self, bus: &mut impl Bus, operation: Word, offset: u8) {
        let (low, high) = (self.direct(offset), self.direct(offset.wrapping_add(1)));
        match operation {
            Word::Store => {
                bus.write(low, self.a);
                bus.write(high, self.y);
            }
            Word::Inc | Word::Dec => {
                let step = if operation == Word::Inc { 1 } else { 0xffff };
                let value = self.direct_word(bus, offset).wrapping_add(step);
                bus.write(low, low_byte(value));
                bus.write(high, high_byte(value));
                self.put(flag::Z, value == 0);
                self.put(flag::N, value & 0x8000 != 0);
            }
            Word::Add | Word::Sub | Word::Cmp | Word::Load => {
                let value = self.direct_word(bus, offset);
                self.combine_word(operation, value);
            }
        }
    }

    /// The operand is an address of 13 bits, with the number of a bit above it.
    fn bit(&mut self, bus: &mut impl Bus, operation: Bit, operand: u16) {
        let (address, bit) = (operand & 0x1fff, operand >> 13);
        let value = bus.read(address);
        let (on, carry) = (value >> bit & 1 != 0, self.has(flag::C));
        let carry = match operation {
            Bit::Or => carry | on,
            Bit::OrNot => carry | !on,
            Bit::And => carry & on,
            Bit::AndNot => carry & !on,
            Bit::Eor => carry ^ on,
            Bit::Load => on,
            Bit::Store => {
                bus.write(address, value & !(1 << bit) | u8::from(carry) << bit);
                carry
            }
            Bit::Not => {
                bus.write(address, value ^ 1 << bit);
                carry
            }
        };
        self.put(flag::C, carry);
    }

    fn branch(&mut self, bus: &mut impl Bus, condition: Condition, operand: u16) {
        let first = low_byte(operand);
        let (jumps, distance) = match condition {
            Condition::Always => (true, first),
            Condition::Flag(flags, on) => (self.has(flags) == on, first),
            Condition::CountdownY => {
                self.y = self.y.wrapping_sub(1);
                (self.y != 0, first)
            }
            Condition::Bit(bit, on) => {
                let value = bus.read(self.direct(first));
                ((value >> bit & 1 != 0) == on, high_byte(operand))
            }
            Condition::NotEqual => {
                let value = bus.read(self.direct(first));
                (self.a != value, high_byte(operand))
            }
            Condition::NotEqualX => {
                let value = bus.read(self.direct(first.wrapping_add(self.x)));
                (self.a != value, high_byte(operand))
            }
            Condition::Countdown => {
                let address = self.direct(first);
                let value = bus.read(address).wrapping_sub(1);
                bus.write(address, value);
                (value != 0, high_byte(operand))
            }
        };
        if jumps {
            bus.spend(2);
            self.pc = self.pc.wrapping_add(sign_extend(distance));
        }
    }

    fn jump(&mut self, bus: &mut impl Bus, jump: Jump, operand: u16) {
        match jump {
            Jump::Absolute => self.pc = operand,
            Jump::PointerX => {
                self.pc = absolute_word(bus, operand.wrapping_add(u16::from(self.x)));
            }
            Jump::Call => self.call(bus, operand),
            Jump::CallPage => self.call(bus, 0xff00 | operand),
            Jump::CallTable(row) => {
                let target = absolute_word(bus, CALL_TABLE - 2 * u16::from(row));
                self.call(bus, target);
            }
            Jump::Break => {
                let target = absolute_word(bus, CALL_TABLE);
                self.call(bus, target);
                self.push(bus, self.p);
                self.put(flag::I, false);
                self.put(flag::B, true);
            }
            Jump::Return => self.pc = self.pull_word(bus),
            Jump::ReturnInterrupt => {
                self.p = self.pull(bus);
                self.pc = self.pull_word(bus);
            }
        }
    }

    fn call(&mut self, bus: &mut impl Bus, target: u16) {
        self.push(bus, high_byte(self.pc));
        self.push(bus, low_byte(self.pc));
        self.pc = target;
    }

    fn push(&mut self, bus: &mut impl Bus, value: u8) {
        bus.write(word(self.s, 1), value);
        self.s = self.s.wrapping_sub(1);
    }

    fn pull(&mut self, bus: &mut impl Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        bus.read(word(self.s, 1))
    }

    fn pull_word(&mut self, bus: &mut impl Bus) -> u16 {
        let low = self.pull(bus);
        word(low, self.pull(bus))
    }

    fn implied(&mut self, bus: &mut impl Bus, implied: Implied) {
        match implied {
            Implied::Nop => {}
            Implied::Multiply => self.multiply(),
            Implied::Divide => self.divide(),
            Implied::AdjustAdd => self.adjust_after_add(),
            Implied::AdjustSub => self.adjust_after_subtract(),
            Implied::SwapNibbles => {
                self.a = self.a.rotate_left(4);
                self.set_nz(self.a);
            }
            Implied::Flags(flags, on) => self.put(flags, on),
            Implied::NotCarry => self.p ^= flag::C,
            Implied::LoadNext => {
                self.a = bus.read(self.direct(self.x));
                self.x = self.x.wrapping_add(1);
                self.set_nz(self.a);
            }
            Implied::StoreNext => {
                bus.write(self.direct(self.x), self.a);
                self.x = self.x.wrapping_add(1);
            }
            Implied::Halt => self.halted = true,
        }
    }
}

fn absolute_word(bus: &mut impl Bus, address: u16) -> u16 {
    let low = bus.read(address);
    word(low, bus.read(address.wrapping_add(1)))
}

impl Field for Spc {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.pc,
            &mut self.a,
            &mut self.x,
            &mut self.y,
            &mut self.s,
            &mut self.p,
            &mut self.halted,
        ]);
    }
}
