//! 65816 instructions: bytes to an [`Instr`]. The only place that knows the instruction format.
//!
//! Operations, modes and cycles follow ares, `ares/component/processor/wdc65816/instruction.hpp`
//! and `instructions-*.cpp` at e4500a5. Copyright (c) 2004-2025 ares team, Near et al (ISC).

use crate::bits::low_word;

/// Bits of the status register.
pub mod flag {
    pub const C: u8 = 0x01;
    pub const Z: u8 = 0x02;
    pub const I: u8 = 0x04;
    pub const D: u8 = 0x08;
    /// Index registers have 8 bits.
    pub const X: u8 = 0x10;
    /// The accumulator has 8 bits.
    pub const M: u8 = 0x20;
    pub const V: u8 = 0x40;
    pub const N: u8 = 0x80;
}

/// Works out a value from memory and a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Ora,
    And,
    Eor,
    Adc,
    Sbc,
    Cmp,
    Bit,
    Lda,
    Ldx,
    Ldy,
    Cpx,
    Cpy,
}

/// Puts a register in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    Sta,
    Stx,
    Sty,
    Stz,
}

/// Changes a value in memory or in the accumulator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modify {
    Asl,
    Rol,
    Lsr,
    Ror,
    Inc,
    Dec,
    Tsb,
    Trb,
}

/// When a branch is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Always,
    Set(u8),
    Clear(u8),
}

/// Works on registers alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Implied {
    Tax,
    Tay,
    Tsx,
    Txy,
    Tyx,
    Txa,
    Tya,
    Txs,
    Tcs,
    Tsc,
    Tcd,
    Tdc,
    Inx,
    Iny,
    Dex,
    Dey,
    Xba,
    Xce,
    Set(u8),
    Clear(u8),
    Rep,
    Sep,
    Nop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Push {
    Pha,
    Phx,
    Phy,
    Php,
    Phb,
    Phk,
    Phd,
    Pea,
    Pei,
    Per,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    Pla,
    Plx,
    Ply,
    Plp,
    Plb,
    Pld,
}

/// Leaves for another address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jump {
    Jmp,
    Jml,
    Jsr,
    Jsl,
    Rts,
    Rtl,
    Rti,
    Brk,
    Cop,
}

/// Runs until something outside the instruction stops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Long {
    Mvn,
    Mvp,
    Wai,
    Stp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read(Read),
    Write(Write),
    Modify(Modify),
    Branch(Condition),
    Implied(Implied),
    Push(Push),
    Pull(Pull),
    Jump(Jump),
    Long(Long),
}

/// Where the operand is. `Dp` is the direct page, `Sr` is relative to the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    None,
    Accumulator,
    Immediate,
    Relative,
    RelativeLong,
    Dp,
    DpX,
    DpY,
    DpInd,
    DpXInd,
    DpIndY,
    DpLong,
    DpLongY,
    Abs,
    AbsX,
    AbsY,
    Long,
    LongX,
    Sr,
    SrIndY,
    AbsInd,
    AbsXInd,
    AbsIndLong,
    Banks,
}

/// How wide the value is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Byte,
    Word,
    M,
    X,
}

#[derive(Clone, Copy)]
struct Row {
    op: Op,
    mode: Mode,
    size: Size,
    /// Internal cycles that are always spent.
    idle: u8,
    /// One more, if the index has 16 bits or takes the address to another page.
    crossing: bool,
}

/// One decoded instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instr {
    pub op: Op,
    pub mode: Mode,
    /// The value has 16 bits.
    pub wide: bool,
    /// Internal cycles that are always spent.
    pub idle: u8,
    /// One more, if the index has 16 bits or takes the address to another page.
    pub crossing: bool,
    /// Bytes, with the opcode.
    pub length: u8,
    pub operand: u32,
}

impl Instr {
    /// Code after this instruction is reached from elsewhere, or not at all, or its mode is unknown.
    #[must_use]
    pub const fn is_boundary(&self) -> bool {
        match self.op {
            Op::Branch(_) | Op::Jump(_) | Op::Long(_) => true,
            Op::Implied(op) => matches!(op, Implied::Tcd | Implied::Xce),
            Op::Pull(op) => matches!(op, Pull::Plb | Pull::Pld | Pull::Plp),
            Op::Read(_) | Op::Write(_) | Op::Modify(_) | Op::Push(_) => false,
        }
    }

    /// The CPU looks for interrupts before this instruction has changed the I flag.
    #[must_use]
    pub const fn changes_mask(&self) -> bool {
        match self.op {
            Op::Implied(Implied::Set(bit) | Implied::Clear(bit)) => bit == flag::I,
            Op::Implied(Implied::Rep | Implied::Sep) => self.operand & flag::I as u32 != 0,
            Op::Pull(op) => matches!(op, Pull::Plp),
            Op::Implied(_)
            | Op::Read(_)
            | Op::Write(_)
            | Op::Modify(_)
            | Op::Branch(_)
            | Op::Push(_)
            | Op::Jump(_)
            | Op::Long(_) => false,
        }
    }

    /// The operand as a word.
    #[must_use]
    pub const fn word(&self) -> u16 {
        low_word(self.operand)
    }
}

impl Mode {
    const fn operand_length(self, wide: bool) -> u8 {
        match self {
            Self::None | Self::Accumulator => 0,
            Self::Immediate => 1 + wide as u8,
            Self::Relative
            | Self::Dp
            | Self::DpX
            | Self::DpY
            | Self::DpInd
            | Self::DpXInd
            | Self::DpIndY
            | Self::DpLong
            | Self::DpLongY
            | Self::Sr
            | Self::SrIndY => 1,
            Self::RelativeLong
            | Self::Abs
            | Self::AbsX
            | Self::AbsY
            | Self::AbsInd
            | Self::AbsXInd
            | Self::AbsIndLong
            | Self::Banks => 2,
            Self::Long | Self::LongX => 3,
        }
    }

    /// Internal cycles to work out the address, apart from those that depend on it.
    const fn idle(self) -> u8 {
        match self {
            Self::DpX | Self::DpY | Self::DpXInd | Self::Sr => 1,
            Self::SrIndY => 2,
            Self::None
            | Self::Accumulator
            | Self::Immediate
            | Self::Relative
            | Self::RelativeLong
            | Self::Dp
            | Self::DpInd
            | Self::DpIndY
            | Self::DpLong
            | Self::DpLongY
            | Self::Abs
            | Self::AbsX
            | Self::AbsY
            | Self::Long
            | Self::LongX
            | Self::AbsInd
            | Self::AbsXInd
            | Self::AbsIndLong
            | Self::Banks => 0,
        }
    }

    const fn can_cross(self) -> bool {
        matches!(self, Self::AbsX | Self::AbsY | Self::DpIndY)
    }

    /// The operand is an offset from the direct page register.
    #[must_use]
    pub const fn is_direct(self) -> bool {
        matches!(
            self,
            Self::Dp
                | Self::DpX
                | Self::DpY
                | Self::DpInd
                | Self::DpXInd
                | Self::DpIndY
                | Self::DpLong
                | Self::DpLongY
        )
    }
}

/// Decodes the instruction that starts with `opcode`. `operand` is called for each byte after it.
#[inline]
pub fn decode(opcode: u8, status: u8, mut operand: impl FnMut() -> u8) -> Instr {
    let row = &TABLE[usize::from(opcode)];
    let wide = match row.size {
        Size::Byte => false,
        Size::Word => true,
        Size::M => status & flag::M == 0,
        Size::X => status & flag::X == 0,
    };
    let operands = row.mode.operand_length(wide);
    let mut value = 0;
    for position in 0..operands {
        value |= u32::from(operand()) << (8 * position);
    }
    Instr {
        op: row.op,
        mode: row.mode,
        wide,
        idle: row.idle,
        crossing: row.crossing,
        length: 1 + operands,
        operand: value,
    }
}

const fn read(op: Read, mode: Mode) -> Row {
    let size = if matches!(op, Read::Ldx | Read::Ldy | Read::Cpx | Read::Cpy) {
        Size::X
    } else {
        Size::M
    };
    Row {
        op: Op::Read(op),
        mode,
        size,
        idle: mode.idle(),
        crossing: mode.can_cross(),
    }
}

const fn write(op: Write, mode: Mode) -> Row {
    let size = if matches!(op, Write::Stx | Write::Sty) {
        Size::X
    } else {
        Size::M
    };
    let idle = mode.idle() + mode.can_cross() as u8;
    Row {
        op: Op::Write(op),
        mode,
        size,
        idle,
        crossing: false,
    }
}

const fn modify(op: Modify, mode: Mode) -> Row {
    let idle = mode.idle() + mode.can_cross() as u8 + 1;
    Row {
        op: Op::Modify(op),
        mode,
        size: Size::M,
        idle,
        crossing: false,
    }
}

const fn branch(condition: Condition) -> Row {
    Row {
        op: Op::Branch(condition),
        mode: Mode::Relative,
        size: Size::Byte,
        idle: 0,
        crossing: false,
    }
}

const fn implied(op: Implied, size: Size) -> Row {
    let idle = if matches!(op, Implied::Xba) { 2 } else { 1 };
    Row {
        op: Op::Implied(op),
        mode: Mode::None,
        size,
        idle,
        crossing: false,
    }
}

const fn status(op: Implied) -> Row {
    Row {
        op: Op::Implied(op),
        mode: Mode::Immediate,
        size: Size::Byte,
        idle: 1,
        crossing: false,
    }
}

const fn push(op: Push, mode: Mode, size: Size, idle: u8) -> Row {
    Row {
        op: Op::Push(op),
        mode,
        size,
        idle,
        crossing: false,
    }
}

const fn pull(op: Pull, size: Size) -> Row {
    Row {
        op: Op::Pull(op),
        mode: Mode::None,
        size,
        idle: 2,
        crossing: false,
    }
}

const fn jump(op: Jump, mode: Mode, idle: u8) -> Row {
    Row {
        op: Op::Jump(op),
        mode,
        size: Size::Byte,
        idle,
        crossing: false,
    }
}

const fn long(op: Long, mode: Mode, size: Size) -> Row {
    Row {
        op: Op::Long(op),
        mode,
        size,
        idle: 2,
        crossing: false,
    }
}

use Condition::{Always, Clear, Set};
use Implied as I;
use Mode as A;
use Modify::{Asl, Dec, Inc, Lsr, Rol, Ror, Trb, Tsb};
use Read::{Adc, And, Bit, Cmp, Cpx, Cpy, Eor, Lda, Ldx, Ldy, Ora, Sbc};
use Size::{Byte, M, Word, X};
use Write::{Sta, Stx, Sty, Stz};

#[rustfmt::skip]
static TABLE: [Row; 256] = [
    // 00
    jump(Jump::Brk, A::Immediate, 0), read(Ora, A::DpXInd), jump(Jump::Cop, A::Immediate, 0), read(Ora, A::Sr),
    modify(Tsb, A::Dp), read(Ora, A::Dp), modify(Asl, A::Dp), read(Ora, A::DpLong),
    push(Push::Php, A::None, Byte, 1), read(Ora, A::Immediate), modify(Asl, A::Accumulator), push(Push::Phd, A::None, Word, 1),
    modify(Tsb, A::Abs), read(Ora, A::Abs), modify(Asl, A::Abs), read(Ora, A::Long),
    // 10
    branch(Clear(flag::N)), read(Ora, A::DpIndY), read(Ora, A::DpInd), read(Ora, A::SrIndY),
    modify(Trb, A::Dp), read(Ora, A::DpX), modify(Asl, A::DpX), read(Ora, A::DpLongY),
    implied(I::Clear(flag::C), Byte), read(Ora, A::AbsY), modify(Inc, A::Accumulator), implied(I::Tcs, Word),
    modify(Trb, A::Abs), read(Ora, A::AbsX), modify(Asl, A::AbsX), read(Ora, A::LongX),
    // 20
    jump(Jump::Jsr, A::Abs, 1), read(And, A::DpXInd), jump(Jump::Jsl, A::Long, 1), read(And, A::Sr),
    read(Bit, A::Dp), read(And, A::Dp), modify(Rol, A::Dp), read(And, A::DpLong),
    pull(Pull::Plp, Byte), read(And, A::Immediate), modify(Rol, A::Accumulator), pull(Pull::Pld, Word),
    read(Bit, A::Abs), read(And, A::Abs), modify(Rol, A::Abs), read(And, A::Long),
    // 30
    branch(Set(flag::N)), read(And, A::DpIndY), read(And, A::DpInd), read(And, A::SrIndY),
    read(Bit, A::DpX), read(And, A::DpX), modify(Rol, A::DpX), read(And, A::DpLongY),
    implied(I::Set(flag::C), Byte), read(And, A::AbsY), modify(Dec, A::Accumulator), implied(I::Tsc, Word),
    read(Bit, A::AbsX), read(And, A::AbsX), modify(Rol, A::AbsX), read(And, A::LongX),
    // 40. 42 is WDM, which only skips its operand.
    jump(Jump::Rti, A::None, 2), read(Eor, A::DpXInd), Row { idle: 0, ..status(I::Nop) }, read(Eor, A::Sr),
    long(Long::Mvp, A::Banks, X), read(Eor, A::Dp), modify(Lsr, A::Dp), read(Eor, A::DpLong),
    push(Push::Pha, A::None, M, 1), read(Eor, A::Immediate), modify(Lsr, A::Accumulator), push(Push::Phk, A::None, Byte, 1),
    jump(Jump::Jmp, A::Abs, 0), read(Eor, A::Abs), modify(Lsr, A::Abs), read(Eor, A::Long),
    // 50
    branch(Clear(flag::V)), read(Eor, A::DpIndY), read(Eor, A::DpInd), read(Eor, A::SrIndY),
    long(Long::Mvn, A::Banks, X), read(Eor, A::DpX), modify(Lsr, A::DpX), read(Eor, A::DpLongY),
    implied(I::Clear(flag::I), Byte), read(Eor, A::AbsY), push(Push::Phy, A::None, X, 1), implied(I::Tcd, Word),
    jump(Jump::Jml, A::Long, 0), read(Eor, A::AbsX), modify(Lsr, A::AbsX), read(Eor, A::LongX),
    // 60
    jump(Jump::Rts, A::None, 3), read(Adc, A::DpXInd), push(Push::Per, A::RelativeLong, Word, 1), read(Adc, A::Sr),
    write(Stz, A::Dp), read(Adc, A::Dp), modify(Ror, A::Dp), read(Adc, A::DpLong),
    pull(Pull::Pla, M), read(Adc, A::Immediate), modify(Ror, A::Accumulator), jump(Jump::Rtl, A::None, 2),
    jump(Jump::Jmp, A::AbsInd, 0), read(Adc, A::Abs), modify(Ror, A::Abs), read(Adc, A::Long),
    // 70
    branch(Set(flag::V)), read(Adc, A::DpIndY), read(Adc, A::DpInd), read(Adc, A::SrIndY),
    write(Stz, A::DpX), read(Adc, A::DpX), modify(Ror, A::DpX), read(Adc, A::DpLongY),
    implied(I::Set(flag::I), Byte), read(Adc, A::AbsY), pull(Pull::Ply, X), implied(I::Tdc, Word),
    jump(Jump::Jmp, A::AbsXInd, 1), read(Adc, A::AbsX), modify(Ror, A::AbsX), read(Adc, A::LongX),
    // 80. 82 is BRL, a branch with a long operand. Taking a branch costs its one internal cycle.
    branch(Always), write(Sta, A::DpXInd), Row { mode: A::RelativeLong, ..branch(Always) }, write(Sta, A::Sr),
    write(Sty, A::Dp), write(Sta, A::Dp), write(Stx, A::Dp), write(Sta, A::DpLong),
    implied(I::Dey, X), read(Bit, A::Immediate), implied(I::Txa, M), push(Push::Phb, A::None, Byte, 1),
    write(Sty, A::Abs), write(Sta, A::Abs), write(Stx, A::Abs), write(Sta, A::Long),
    // 90
    branch(Clear(flag::C)), write(Sta, A::DpIndY), write(Sta, A::DpInd), write(Sta, A::SrIndY),
    write(Sty, A::DpX), write(Sta, A::DpX), write(Stx, A::DpY), write(Sta, A::DpLongY),
    implied(I::Tya, M), write(Sta, A::AbsY), implied(I::Txs, Word), implied(I::Txy, X),
    write(Stz, A::Abs), write(Sta, A::AbsX), write(Stz, A::AbsX), write(Sta, A::LongX),
    // A0
    read(Ldy, A::Immediate), read(Lda, A::DpXInd), read(Ldx, A::Immediate), read(Lda, A::Sr),
    read(Ldy, A::Dp), read(Lda, A::Dp), read(Ldx, A::Dp), read(Lda, A::DpLong),
    implied(I::Tay, X), read(Lda, A::Immediate), implied(I::Tax, X), pull(Pull::Plb, Byte),
    read(Ldy, A::Abs), read(Lda, A::Abs), read(Ldx, A::Abs), read(Lda, A::Long),
    // B0
    branch(Set(flag::C)), read(Lda, A::DpIndY), read(Lda, A::DpInd), read(Lda, A::SrIndY),
    read(Ldy, A::DpX), read(Lda, A::DpX), read(Ldx, A::DpY), read(Lda, A::DpLongY),
    implied(I::Clear(flag::V), Byte), read(Lda, A::AbsY), implied(I::Tsx, X), implied(I::Tyx, X),
    read(Ldy, A::AbsX), read(Lda, A::AbsX), read(Ldx, A::AbsY), read(Lda, A::LongX),
    // C0
    read(Cpy, A::Immediate), read(Cmp, A::DpXInd), status(I::Rep), read(Cmp, A::Sr),
    read(Cpy, A::Dp), read(Cmp, A::Dp), modify(Dec, A::Dp), read(Cmp, A::DpLong),
    implied(I::Iny, X), read(Cmp, A::Immediate), implied(I::Dex, X), long(Long::Wai, A::None, Byte),
    read(Cpy, A::Abs), read(Cmp, A::Abs), modify(Dec, A::Abs), read(Cmp, A::Long),
    // D0
    branch(Clear(flag::Z)), read(Cmp, A::DpIndY), read(Cmp, A::DpInd), read(Cmp, A::SrIndY),
    push(Push::Pei, A::Dp, Word, 0), read(Cmp, A::DpX), modify(Dec, A::DpX), read(Cmp, A::DpLongY),
    implied(I::Clear(flag::D), Byte), read(Cmp, A::AbsY), push(Push::Phx, A::None, X, 1), long(Long::Stp, A::None, Byte),
    jump(Jump::Jml, A::AbsIndLong, 0), read(Cmp, A::AbsX), modify(Dec, A::AbsX), read(Cmp, A::LongX),
    // E0
    read(Cpx, A::Immediate), read(Sbc, A::DpXInd), status(I::Sep), read(Sbc, A::Sr),
    read(Cpx, A::Dp), read(Sbc, A::Dp), modify(Inc, A::Dp), read(Sbc, A::DpLong),
    implied(I::Inx, X), read(Sbc, A::Immediate), implied(I::Nop, Byte), implied(I::Xba, Word),
    read(Cpx, A::Abs), read(Sbc, A::Abs), modify(Inc, A::Abs), read(Sbc, A::Long),
    // F0
    branch(Set(flag::Z)), read(Sbc, A::DpIndY), read(Sbc, A::DpInd), read(Sbc, A::SrIndY),
    push(Push::Pea, A::Abs, Word, 0), read(Sbc, A::DpX), modify(Inc, A::DpX), read(Sbc, A::DpLongY),
    implied(I::Set(flag::D), Byte), read(Sbc, A::AbsY), pull(Pull::Plx, X), implied(I::Xce, Byte),
    jump(Jump::Jsr, A::AbsXInd, 1), read(Sbc, A::AbsX), modify(Inc, A::AbsX), read(Sbc, A::LongX),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_length_of_an_immediate_depends_on_the_flags() {
        let length = |opcode, status| decode(opcode, status, || 0x12).length;
        assert_eq!((length(0xa9, 0), length(0xa9, flag::M)), (3, 2));
        assert_eq!((length(0xa2, flag::M), length(0xa2, flag::X)), (3, 2));
        assert_eq!(length(0xc2, 0), 2, "REP is never wide");
    }

    #[test]
    fn operand_bytes_come_low_first() {
        let mut bytes = [0x56, 0x34, 0x12].into_iter();
        let instr = decode(0xaf, 0, || bytes.next().unwrap());
        assert_eq!((instr.operand, instr.length), (0x12_3456, 4));
        assert_eq!((instr.op, instr.mode), (Op::Read(Read::Lda), Mode::Long));
    }
}
