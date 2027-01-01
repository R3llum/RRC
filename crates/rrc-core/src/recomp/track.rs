//! Follows the values that can become part of the mode, inside one node.
//!
//! `PHK`, `PLB` and `LDA #n`, `TCD` are how most routines choose their banks and direct page.

use super::graph::Step;
use super::key::Mode;
use crate::bits::{high_byte, low_byte, word};
use crate::decode::{Implied, Mode as Operand, Op, Pull, Push, Read};

/// What is known. A value that is not known is `None`.
#[derive(Default)]
pub struct Track {
    /// Both halves of A, the lower one first.
    a: [Option<u8>; 2],
    /// The bytes pushed in this node.
    stack: Vec<Option<u8>>,
}

impl Track {
    /// Follows one instruction and gives the mode after it.
    pub fn run(&mut self, step: &Step) -> Option<Mode> {
        let mode = step.key.mode();
        let instr = &step.instr;
        match instr.op {
            Op::Read(read) => {
                if !leaves_a(read) {
                    let known = read == Read::Lda && instr.mode == Operand::Immediate;
                    self.set_a(known.then_some(instr.word()), instr.wide);
                }
            }
            Op::Write(_) => self.stack.clear(),
            Op::Modify(_) => {
                if instr.mode == Operand::Accumulator {
                    self.set_a(None, instr.wide);
                } else {
                    self.stack.clear();
                }
            }
            Op::Implied(op) => return self.implied(op, instr.word(), mode),
            Op::Push(op) => self.push(op, step),
            Op::Pull(op) => return self.pull(op, instr.wide, mode),
            // `MVN` and `MVP` leave the bank they write to.
            Op::Long(_) => return Some(mode.with_db(low_byte(instr.word()))),
            Op::Branch(_) | Op::Jump(_) => {}
        }
        Some(mode)
    }

    fn set_a(&mut self, value: Option<u16>, wide: bool) {
        self.a[0] = value.map(low_byte);
        if wide {
            self.a[1] = value.map(high_byte);
        }
    }

    fn implied(&mut self, op: Implied, operand: u16, mode: Mode) -> Option<Mode> {
        match op {
            Implied::Set(bit) => return Some(mode.with_status(bit, true)),
            Implied::Clear(bit) => return Some(mode.with_status(bit, false)),
            Implied::Sep => return Some(mode.with_status(low_byte(operand), true)),
            Implied::Rep => return Some(mode.with_status(low_byte(operand), false)),
            Implied::Tcd => return Some(mode.with_d(word(self.a[0]?, self.a[1]?))),
            Implied::Tdc => self.set_a(Some(mode.d()), true),
            Implied::Txa | Implied::Tya | Implied::Tsc => self.set_a(None, true),
            Implied::Xba => self.a.swap(0, 1),
            Implied::Txs | Implied::Tcs => self.stack.clear(),
            Implied::Tax
            | Implied::Tay
            | Implied::Tsx
            | Implied::Txy
            | Implied::Tyx
            | Implied::Inx
            | Implied::Iny
            | Implied::Dex
            | Implied::Dey
            | Implied::Xce
            | Implied::Nop => {}
        }
        Some(mode)
    }

    fn push(&mut self, op: Push, step: &Step) {
        let mode = step.key.mode();
        let wide = step.instr.wide;
        let known = match op {
            Push::Pha => {
                if wide {
                    self.stack.push(self.a[1]);
                }
                return self.stack.push(self.a[0]);
            }
            Push::Phd => Some(mode.d()),
            Push::Pea => Some(step.instr.word()),
            Push::Phb => Some(word(mode.db(), 0)),
            Push::Phk => Some(word(step.key.bank(), 0)),
            Push::Phx | Push::Phy | Push::Php | Push::Pei | Push::Per => None,
        };
        if wide {
            self.stack.push(known.map(high_byte));
        }
        self.stack.push(known.map(low_byte));
    }

    fn pull_byte(&mut self) -> Option<u8> {
        self.stack.pop().flatten()
    }

    fn pull(&mut self, op: Pull, wide: bool, mode: Mode) -> Option<Mode> {
        let low = self.pull_byte();
        let high = if wide { self.pull_byte() } else { None };
        match op {
            Pull::Plb => return low.map(|value| mode.with_db(value)),
            Pull::Pld => return Some(mode.with_d(word(low?, high?))),
            Pull::Plp => return None,
            Pull::Pla => self.set_a(None, wide),
            Pull::Plx | Pull::Ply => {}
        }
        Some(mode)
    }
}

const fn leaves_a(read: Read) -> bool {
    match read {
        Read::Cmp | Read::Bit | Read::Ldx | Read::Ldy | Read::Cpx | Read::Cpy => true,
        Read::Ora | Read::And | Read::Eor | Read::Adc | Read::Sbc | Read::Lda => false,
    }
}
