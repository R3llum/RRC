//! Bytes of the SPC700 to an `Instr`.
//!
//! Follows ares, `ares/component/processor/spc700/instruction.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use crate::bits::low_byte;

/// Combines two bytes. `Load` ignores the first one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alu {
    Or,
    And,
    Eor,
    Cmp,
    Adc,
    Sbc,
    Load,
}

/// Changes one byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Asl,
    Rol,
    Lsr,
    Ror,
    Dec,
    Inc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reg {
    A,
    X,
    Y,
    Stack,
    Flags,
}

/// Where the byte is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Immediate,
    Direct,
    DirectX,
    DirectY,
    Absolute,
    AbsoluteX,
    AbsoluteY,
    /// `(X)`
    AtX,
    /// `[dp+X]`
    PointerX,
    /// `[dp]+Y`
    PointerY,
}

/// The two places of an instruction from memory to memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pair {
    DirectDirect,
    DirectImmediate,
    /// `(X),(Y)`
    AtXAtY,
}

/// Operations on YA and two bytes of the direct page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Add,
    Sub,
    Cmp,
    Load,
    Store,
    Inc,
    Dec,
}

/// Operations on the carry and one bit of memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bit {
    Or,
    OrNot,
    And,
    AndNot,
    Eor,
    Load,
    Store,
    Not,
}

/// What makes a branch jump. The other operand comes first in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Always,
    /// The flags in the first value are all set, or all clear.
    Flag(u8, bool),
    /// This bit of a byte in the direct page has this value.
    Bit(u8, bool),
    /// A differs from a byte in the direct page.
    NotEqual,
    /// The same, with X added to the address.
    NotEqualX,
    /// A byte in the direct page is not 0 after 1 is taken off.
    Countdown,
    CountdownY,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jump {
    Absolute,
    /// `[!abs+X]`
    PointerX,
    Call,
    CallPage,
    CallTable(u8),
    Break,
    Return,
    ReturnInterrupt,
}

/// Instructions without an operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Implied {
    Nop,
    Multiply,
    Divide,
    AdjustAdd,
    AdjustSub,
    SwapNibbles,
    /// Sets or clears these flags.
    Flags(u8, bool),
    NotCarry,
    /// `mov a,(x)+`
    LoadNext,
    /// `mov (x)+,a`
    StoreNext,
    /// `sleep` and `stop`: nothing ever wakes the SPC700 of a SNES.
    Halt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read(Alu, Reg, Mode),
    Combine(Alu, Pair),
    Store(Reg, Mode),
    Change(Change, Mode),
    ChangeReg(Change, Reg),
    Word(Word),
    Bit(Bit),
    /// Sets or clears one bit in the direct page.
    PutBit(u8, bool),
    /// `tset1` (true) and `tclr1`.
    TestBits(bool),
    Branch(Condition),
    Jump(Jump),
    Move(Reg, Reg),
    Push(Reg),
    Pull(Reg),
    Implied(Implied),
}

pub mod flag {
    pub const C: u8 = 0x01;
    pub const Z: u8 = 0x02;
    pub const I: u8 = 0x04;
    pub const H: u8 = 0x08;
    pub const B: u8 = 0x10;
    /// The direct page is at `$0100`.
    pub const P: u8 = 0x20;
    pub const V: u8 = 0x40;
    pub const N: u8 = 0x80;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instr {
    pub op: Op,
    /// Without the 2 that a branch takes when it jumps.
    pub cycles: u8,
    /// In bytes, from 1 to 3.
    pub length: u8,
    /// The bytes after the first, low byte first.
    pub operand: u16,
}

#[rustfmt::skip]
const CYCLES: [u8; 256] = [
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4,  6, 8,
    2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2,  4, 6,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4,  5, 2,
    2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2,  3, 8,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4,  6, 6,
    2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 4, 5, 2, 2,  4, 3,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4,  5, 5,
    2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2,  3, 6,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 2,  4, 5,
    2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 12, 5,
    3, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 2,  4, 4,
    2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2,  3, 4,
    3, 8, 4, 5, 4, 5, 4, 7, 2, 5, 6, 4, 5, 2,  4, 9,
    2, 8, 4, 5, 5, 6, 6, 7, 4, 5, 5, 5, 2, 2,  6, 3,
    2, 8, 4, 5, 3, 4, 3, 6, 2, 4, 5, 3, 4, 3,  4, 3,
    2, 8, 4, 5, 4, 5, 5, 6, 3, 4, 5, 4, 2, 2,  4, 3,
];

/// Operation, cycles and length.
static TABLE: [(Op, u8, u8); 256] = {
    let mut table = [(Op::Implied(Implied::Nop), 0, 0); 256];
    let mut opcode: u16 = 0;
    while opcode < 256 {
        let index = opcode as usize;
        let op = operation(low_byte(opcode));
        table[index] = (op, CYCLES[index], length(op));
        opcode += 1;
    }
    table
};

/// The columns that hold the same instruction in every row.
const fn operation(opcode: u8) -> Op {
    let (row, column) = (opcode >> 4, opcode & 0x0f);
    let (group, odd) = (opcode >> 5, row & 1 != 0);
    match (column, group) {
        (0x1, _) => Op::Jump(Jump::CallTable(row)),
        (0x2, _) => Op::PutBit(group, !odd),
        (0x3, _) => Op::Branch(Condition::Bit(group, !odd)),
        (0x4..=0x8, 0..=5) | (0x4..=0x7, 7) => read(opcode),
        (0x9, 0..=5) => {
            let pair = if odd {
                Pair::AtXAtY
            } else {
                Pair::DirectDirect
            };
            Op::Combine(ALU[group as usize], pair)
        }
        (0x4..=0x7, 6) => Op::Store(Reg::A, address_mode(opcode)),
        (0xa, _) if !odd => Op::Bit(BIT[group as usize]),
        (0xb | 0xc, 0..=5) => change(opcode),
        _ => irregular(opcode),
    }
}

const ALU: [Alu; 8] = [
    Alu::Or,
    Alu::And,
    Alu::Eor,
    Alu::Cmp,
    Alu::Adc,
    Alu::Sbc,
    Alu::Load,
    Alu::Load,
];

const BIT: [Bit; 8] = [
    Bit::Or,
    Bit::OrNot,
    Bit::And,
    Bit::AndNot,
    Bit::Eor,
    Bit::Load,
    Bit::Store,
    Bit::Not,
];

const CHANGE: [Change; 6] = [
    Change::Asl,
    Change::Rol,
    Change::Lsr,
    Change::Ror,
    Change::Dec,
    Change::Inc,
];

/// The place that columns 4 to 7 use.
const fn address_mode(opcode: u8) -> Mode {
    match opcode & 0x13 {
        0x00 => Mode::Direct,
        0x01 => Mode::Absolute,
        0x02 => Mode::AtX,
        0x03 => Mode::PointerX,
        0x10 => Mode::DirectX,
        0x11 => Mode::AbsoluteX,
        0x12 => Mode::AbsoluteY,
        _ => Mode::PointerY,
    }
}

const fn read(opcode: u8) -> Op {
    let alu = ALU[(opcode >> 5) as usize];
    match opcode & 0x1f {
        0x08 => Op::Read(alu, Reg::A, Mode::Immediate),
        0x18 => Op::Combine(alu, Pair::DirectImmediate),
        _ => Op::Read(alu, Reg::A, address_mode(opcode)),
    }
}

const fn change(opcode: u8) -> Op {
    let change = CHANGE[(opcode >> 5) as usize];
    match opcode & 0x1f {
        0x0b => Op::Change(change, Mode::Direct),
        0x0c => Op::Change(change, Mode::Absolute),
        0x1b => Op::Change(change, Mode::DirectX),
        _ => Op::ChangeReg(change, Reg::A),
    }
}

#[allow(clippy::too_many_lines, reason = "a flat table")]
const fn irregular(opcode: u8) -> Op {
    use flag::{C, H, I, N, P, V, Z};
    match opcode {
        0x10 => Op::Branch(Condition::Flag(N, false)),
        0x30 => Op::Branch(Condition::Flag(N, true)),
        0x50 => Op::Branch(Condition::Flag(V, false)),
        0x70 => Op::Branch(Condition::Flag(V, true)),
        0x90 => Op::Branch(Condition::Flag(C, false)),
        0xb0 => Op::Branch(Condition::Flag(C, true)),
        0xd0 => Op::Branch(Condition::Flag(Z, false)),
        0xf0 => Op::Branch(Condition::Flag(Z, true)),
        0x2f => Op::Branch(Condition::Always),
        0x2e => Op::Branch(Condition::NotEqual),
        0xde => Op::Branch(Condition::NotEqualX),
        0x6e => Op::Branch(Condition::Countdown),
        0xfe => Op::Branch(Condition::CountdownY),
        0x20 => Op::Implied(Implied::Flags(P, false)),
        0x40 => Op::Implied(Implied::Flags(P, true)),
        0x60 => Op::Implied(Implied::Flags(C, false)),
        0x80 => Op::Implied(Implied::Flags(C, true)),
        0xa0 => Op::Implied(Implied::Flags(I, true)),
        0xc0 => Op::Implied(Implied::Flags(I, false)),
        0xe0 => Op::Implied(Implied::Flags(V | H, false)),
        0xed => Op::Implied(Implied::NotCarry),
        0xc8 => Op::Read(Alu::Cmp, Reg::X, Mode::Immediate),
        0x3e => Op::Read(Alu::Cmp, Reg::X, Mode::Direct),
        0x1e => Op::Read(Alu::Cmp, Reg::X, Mode::Absolute),
        0xad => Op::Read(Alu::Cmp, Reg::Y, Mode::Immediate),
        0x7e => Op::Read(Alu::Cmp, Reg::Y, Mode::Direct),
        0x5e => Op::Read(Alu::Cmp, Reg::Y, Mode::Absolute),
        0xe8 => Op::Read(Alu::Load, Reg::A, Mode::Immediate),
        0xcd => Op::Read(Alu::Load, Reg::X, Mode::Immediate),
        0xf8 => Op::Read(Alu::Load, Reg::X, Mode::Direct),
        0xf9 => Op::Read(Alu::Load, Reg::X, Mode::DirectY),
        0xe9 => Op::Read(Alu::Load, Reg::X, Mode::Absolute),
        0x8d => Op::Read(Alu::Load, Reg::Y, Mode::Immediate),
        0xeb => Op::Read(Alu::Load, Reg::Y, Mode::Direct),
        0xfb => Op::Read(Alu::Load, Reg::Y, Mode::DirectX),
        0xec => Op::Read(Alu::Load, Reg::Y, Mode::Absolute),
        0xd8 => Op::Store(Reg::X, Mode::Direct),
        0xd9 => Op::Store(Reg::X, Mode::DirectY),
        0xc9 => Op::Store(Reg::X, Mode::Absolute),
        0xcb => Op::Store(Reg::Y, Mode::Direct),
        0xdb => Op::Store(Reg::Y, Mode::DirectX),
        0xcc => Op::Store(Reg::Y, Mode::Absolute),
        0x8f => Op::Combine(Alu::Load, Pair::DirectImmediate),
        0xfa => Op::Combine(Alu::Load, Pair::DirectDirect),
        0x1d => Op::ChangeReg(Change::Dec, Reg::X),
        0x3d => Op::ChangeReg(Change::Inc, Reg::X),
        0xdc => Op::ChangeReg(Change::Dec, Reg::Y),
        0xfc => Op::ChangeReg(Change::Inc, Reg::Y),
        0x1a => Op::Word(Word::Dec),
        0x3a => Op::Word(Word::Inc),
        0x5a => Op::Word(Word::Cmp),
        0x7a => Op::Word(Word::Add),
        0x9a => Op::Word(Word::Sub),
        0xba => Op::Word(Word::Load),
        0xda => Op::Word(Word::Store),
        0x0e => Op::TestBits(true),
        0x4e => Op::TestBits(false),
        0x5f => Op::Jump(Jump::Absolute),
        0x1f => Op::Jump(Jump::PointerX),
        0x3f => Op::Jump(Jump::Call),
        0x4f => Op::Jump(Jump::CallPage),
        0x0f => Op::Jump(Jump::Break),
        0x6f => Op::Jump(Jump::Return),
        0x7f => Op::Jump(Jump::ReturnInterrupt),
        0x5d => Op::Move(Reg::A, Reg::X),
        0x7d => Op::Move(Reg::X, Reg::A),
        0xdd => Op::Move(Reg::Y, Reg::A),
        0xfd => Op::Move(Reg::A, Reg::Y),
        0x9d => Op::Move(Reg::Stack, Reg::X),
        0xbd => Op::Move(Reg::X, Reg::Stack),
        0x0d => Op::Push(Reg::Flags),
        0x2d => Op::Push(Reg::A),
        0x4d => Op::Push(Reg::X),
        0x6d => Op::Push(Reg::Y),
        0x8e => Op::Pull(Reg::Flags),
        0xae => Op::Pull(Reg::A),
        0xce => Op::Pull(Reg::X),
        0xee => Op::Pull(Reg::Y),
        0xcf => Op::Implied(Implied::Multiply),
        0x9e => Op::Implied(Implied::Divide),
        0xdf => Op::Implied(Implied::AdjustAdd),
        0xbe => Op::Implied(Implied::AdjustSub),
        0x9f => Op::Implied(Implied::SwapNibbles),
        0xbf => Op::Implied(Implied::LoadNext),
        0xaf => Op::Implied(Implied::StoreNext),
        0xef | 0xff => Op::Implied(Implied::Halt),
        _ => Op::Implied(Implied::Nop),
    }
}

const fn mode_length(mode: Mode) -> u8 {
    match mode {
        Mode::AtX => 1,
        Mode::Absolute | Mode::AbsoluteX | Mode::AbsoluteY => 3,
        Mode::Immediate
        | Mode::Direct
        | Mode::DirectX
        | Mode::DirectY
        | Mode::PointerX
        | Mode::PointerY => 2,
    }
}

const fn length(op: Op) -> u8 {
    match op {
        Op::Read(_, _, mode) | Op::Store(_, mode) | Op::Change(_, mode) => mode_length(mode),
        Op::Combine(_, Pair::AtXAtY)
        | Op::ChangeReg(..)
        | Op::Move(..)
        | Op::Push(_)
        | Op::Pull(_)
        | Op::Implied(_)
        | Op::Jump(Jump::CallTable(_) | Jump::Break | Jump::Return | Jump::ReturnInterrupt) => 1,
        Op::Word(_)
        | Op::PutBit(..)
        | Op::Jump(Jump::CallPage)
        | Op::Branch(Condition::Always | Condition::Flag(..) | Condition::CountdownY) => 2,
        Op::Combine(..) | Op::Bit(_) | Op::TestBits(_) | Op::Jump(_) | Op::Branch(_) => 3,
    }
}

/// Decodes three bytes. Those after the end of the instruction are ignored.
#[must_use]
pub fn decode(bytes: [u8; 3]) -> Instr {
    let (op, cycles, length) = TABLE[usize::from(bytes[0])];
    let operand = u16::from_le_bytes([bytes[1], bytes[2]]);
    let operand = match length {
        1 => 0,
        2 => operand & 0x00ff,
        _ => operand,
    };
    Instr {
        op,
        cycles,
        length,
        operand,
    }
}
