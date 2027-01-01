//! Finds the code of a region: everything reachable from one place through direct branches.
//!
//! A node begins at a boundary and ends at the next one, as the interpreter counts them. So the same
//! instruction can be in two nodes, and both ways of running a game stop at the same places.

use super::key::{Key, Mode};
use super::program::{self, Program, Run};
use super::track::Track;
use super::view::View;
use super::wait::Wait;
use crate::bits::{bank_byte, long, low_byte, low_word, sign_extend};
use crate::bus::map::{Area, FAST};
use crate::decode::{
    Condition, Implied, Instr, Jump, Long, Mode as Operand, Op, Push, Read, decode, flag,
};
use std::collections::HashMap;

/// A boundary comes after this many instructions at the latest. Section 2.3 of DESIGN.md.
pub const LONGEST_BLOCK: u32 = 16;
/// Clocks for a byte of slow memory.
const SLOW: u32 = 8;
/// Two bytes of the slowest registers take this much longer.
const SLOWEST_REGISTER: u32 = 8;
/// A region stops growing at this many instructions.
const LARGEST_REGION: usize = 512;

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub key: Key,
    pub instr: Instr,
}

impl Step {
    /// The address after this instruction, in the same bank.
    #[must_use]
    pub const fn next_pc(&self) -> u16 {
        self.key.pc().wrapping_add(self.instr.length as u16)
    }
}

/// What comes after the steps of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Next(Key),
    Branch {
        condition: Condition,
        taken: Key,
        next: Key,
    },
    /// A move: the same instruction again until A has counted down.
    Repeat {
        again: Key,
        next: Key,
    },
    /// On in another region.
    Call(Key),
    /// The last step works out where to go.
    Dynamic,
    /// The interpreter runs the instruction at this place.
    Leave(Key),
}

impl End {
    /// Where the same region goes on.
    #[must_use]
    pub const fn followers(&self) -> [Option<Key>; 2] {
        match *self {
            Self::Next(next) => [Some(next), None],
            Self::Branch {
                taken: other, next, ..
            }
            | Self::Repeat { again: other, next } => [Some(other), Some(next)],
            Self::Call(_) | Self::Dynamic | Self::Leave(_) => [None, None],
        }
    }
}

#[derive(Debug)]
pub struct Node {
    pub key: Key,
    pub steps: Vec<Step>,
    pub end: End,
}

pub struct Region {
    /// The first one is the entry.
    pub nodes: Vec<Node>,
    pub index: HashMap<Key, usize>,
    /// The loops in it that only wait.
    pub waits: Vec<(Key, Wait)>,
}

impl Region {
    /// All of a region is in the ROM, or all of it is in work RAM.
    #[must_use]
    pub fn find(program: &Program, entry: Key) -> Self {
        let mut region = Self {
            nodes: Vec::new(),
            index: HashMap::new(),
            waits: Vec::new(),
        };
        let mut waiting = vec![entry];
        let mut size = 0;
        let in_ram = program.is_in_ram(entry);
        while let Some(key) = waiting.pop() {
            let elsewhere = program.is_in_ram(key) != in_ram;
            if region.index.contains_key(&key) || size >= LARGEST_REGION || elsewhere {
                continue;
            }
            let node = Node::find(program, key);
            size += node.steps.len();
            waiting.extend(node.end.followers().into_iter().flatten());
            region
                .waits
                .extend(Wait::find(program, key).map(|wait| (key, wait)));
            region.index.insert(key, region.nodes.len());
            region.nodes.push(node);
        }
        region
    }

    /// The interpreter has to run the very first instruction.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes[0].steps.is_empty()
    }

    /// Its nodes but the first, with their numbers. A program can also come from elsewhere and begin there.
    #[must_use]
    pub fn doors(&self) -> Vec<(Key, u16)> {
        let nodes = (0..).zip(&self.nodes).skip(1);
        // Where the interpreter has to begin, there is no code.
        let nodes = nodes.filter(|(_, node)| !node.steps.is_empty());
        nodes.map(|(number, node)| (node.key, number)).collect()
    }

    /// A jump from `from` to `to` begins another pass of a loop that only waits. The machine runs
    /// that pass, and skips those that would do the same.
    #[must_use]
    pub fn waits_again(&self, from: Key, to: Key) -> bool {
        let mut waits = self.waits.iter();
        waits.any(|(start, wait)| *start == to && wait.last == from.pc())
    }

    /// The bytes of a region in work RAM, and those of the loops that only wait: without them nobody could tell
    /// later that they do.
    #[must_use]
    pub fn runs(&self, program: &Program) -> Vec<Run> {
        let steps = self.nodes.iter().flat_map(|node| &node.steps);
        let steps = steps.map(|step| (step.key, step.instr.length.into()));
        let loops = self.waits.iter().filter_map(|(start, wait)| {
            let last = fetch(program, start.at(wait.last, start.mode()))?;
            let length = wait.last.wrapping_sub(start.pc()) + u16::from(last.length);
            Some((*start, length))
        });
        let mut bytes = Vec::new();
        for (start, length) in steps.chain(loops) {
            for index in 0..length {
                let address = long(start.bank(), start.pc().wrapping_add(index));
                if let Area::Wram(offset) = program.view.area(address)
                    && let Some(byte) = program.byte(address)
                {
                    bytes.push((offset, byte));
                }
            }
        }
        program::join(bytes)
    }
}

impl Step {
    /// The most clocks that the instruction can take.
    fn longest_time(&self) -> u32 {
        let instr = &self.instr;
        let pointer = if matches!(instr.mode, Operand::DpLong | Operand::DpLongY) {
            3
        } else if is_pointer(instr.mode) || matches!(instr.mode, Operand::DpXInd | Operand::SrIndY)
        {
            2
        } else {
            0
        };
        let value = 1 + u32::from(instr.wide);
        let data = match instr.op {
            Op::Read(_) | Op::Write(_) | Op::Pull(_) | Op::Long(_) => value.max(2),
            Op::Modify(_) | Op::Push(_) | Op::Jump(_) => 4,
            Op::Implied(_) | Op::Branch(_) => 0,
        };
        let cycles = u32::from(instr.idle)
            + u32::from(instr.mode.is_direct())
            + u32::from(instr.crossing)
            + u32::from(matches!(instr.op, Op::Branch(_)));
        SLOW * (u32::from(instr.length) + pointer + data) + u32::from(FAST) * cycles
    }
}

impl Node {
    /// The most clocks that it can take.
    #[must_use]
    pub fn longest_time(&self) -> u32 {
        let steps: u32 = self.steps.iter().map(Step::longest_time).sum();
        steps + SLOWEST_REGISTER
    }

    pub fn find(program: &Program, key: Key) -> Self {
        let mut node = Self {
            key,
            steps: Vec::new(),
            end: End::Leave(key),
        };
        let mut track = Track::default();
        let mut at = key;
        let mut count = 0;
        loop {
            node.end = End::Leave(at);
            let Some(instr) = fetch(program, at) else {
                return node;
            };
            if must_leave(program.view, at.mode(), &instr) {
                return node;
            }
            let step = Step { key: at, instr };
            node.steps.push(step);
            let after = track.run(&step);
            if instr.is_boundary() {
                node.end = end_of(&step, after);
                return node;
            }
            // Only the instructions that end a node can leave the mode unknown.
            at = at.at(step.next_pc(), after.unwrap_or_else(|| at.mode()));
            count += 1;
            if asks_bus(program.view, step.key.mode(), &instr) {
                // A transfer may have changed code in work RAM: its bytes have to be compared again.
                node.end = if program.is_in_ram(at) {
                    End::Call(at)
                } else {
                    End::Next(at)
                };
                return node;
            }
            if count == LONGEST_BLOCK {
                node.end = End::Next(at);
                return node;
            }
        }
    }
}

/// The instruction at a place, if its bytes are known.
pub fn fetch(program: &Program, at: Key) -> Option<Instr> {
    let mut pc = at.pc();
    let mut known = true;
    let mut byte = || {
        let value = program.byte(long(at.bank(), pc));
        pc = pc.wrapping_add(1);
        known &= value.is_some();
        value.unwrap_or_default()
    };
    let instr = decode(byte(), at.mode().status(), byte);
    known.then_some(instr)
}

/// Where a boundary leads. `after` is the mode after it, if that is known.
pub fn end_of(step: &Step, after: Option<Mode>) -> End {
    let Some(mode) = after else {
        return End::Dynamic;
    };
    let instr = &step.instr;
    let next = step.key.at(step.next_pc(), mode);
    match instr.op {
        Op::Branch(condition) => {
            let offset = if instr.mode == Operand::RelativeLong {
                instr.word()
            } else {
                sign_extend(low_byte(instr.word()))
            };
            let taken = step.key.at(step.next_pc().wrapping_add(offset), mode);
            if condition == Condition::Always {
                End::Next(taken)
            } else {
                End::Branch {
                    condition,
                    taken,
                    next,
                }
            }
        }
        Op::Jump(jump) => match (jump, instr.mode) {
            (Jump::Jmp, Operand::Abs) => End::Next(step.key.at(instr.word(), mode)),
            (Jump::Jml, Operand::Long) => End::Next(far(instr.operand, mode)),
            (Jump::Jsr, Operand::Abs) => End::Call(step.key.at(instr.word(), mode)),
            (Jump::Jsl, _) => End::Call(far(instr.operand, mode)),
            _ => End::Dynamic,
        },
        Op::Read(_) | Op::Write(_) | Op::Modify(_) | Op::Implied(_) | Op::Push(_) | Op::Pull(_) => {
            End::Next(next)
        }
        Op::Long(_) => End::Repeat {
            again: step.key.at(step.key.pc(), mode),
            next,
        },
    }
}

const fn far(address: u32, mode: Mode) -> Key {
    Key::new(bank_byte(address), low_word(address), mode)
}

/// Compiled code cannot do this instruction at all.
fn must_leave(view: View, mode: Mode, instr: &Instr) -> bool {
    let decided = match instr.op {
        Op::Read(Read::Adc | Read::Sbc) => mode.status() & flag::D != 0,
        Op::Implied(op) => op == Implied::Xce || instr.changes_mask(),
        Op::Long(op) => matches!(op, Long::Wai | Long::Stp),
        Op::Jump(jump) => matches!(jump, Jump::Rti | Jump::Brk | Jump::Cop),
        // `PLP` looks at the mask itself.
        Op::Read(_) | Op::Write(_) | Op::Modify(_) | Op::Branch(_) | Op::Push(_) | Op::Pull(_) => {
            false
        }
    };
    decided || is_special(view, mode, instr) && !asks_bus(view, mode, instr)
}

/// Compiled code calls the bus for this instruction. See `bus::calls`.
fn asks_bus(view: View, mode: Mode, instr: &Instr) -> bool {
    let is_simple = matches!(instr.op, Op::Read(_) | Op::Write(_)) && !is_pointer(instr.mode);
    let Some(address) = fixed_address(mode, instr).filter(|_| is_simple) else {
        return false;
    };
    // `$420D` sets the speed of the ROM, which is a part of the mode.
    let place = low_word(address);
    let changes_mode = view.is_main() && (place == 0x420d || instr.wide && place == 0x420c);
    // At the end of a bank the second byte may be in bank 0.
    !changes_mode && place != 0xffff && is_special(view, mode, instr)
}

/// The instruction certainly uses something that is not plain memory.
#[must_use]
pub fn is_special(view: View, mode: Mode, instr: &Instr) -> bool {
    match instr.op {
        Op::Read(_) | Op::Push(Push::Pei) => is_special_at(view, mode, instr, false),
        Op::Write(_) => is_special_at(view, mode, instr, !is_pointer(instr.mode)),
        Op::Modify(_) => {
            instr.mode != Operand::Accumulator && is_special_at(view, mode, instr, true)
        }
        Op::Jump(_) => is_special_jump(view, instr),
        Op::Implied(_) | Op::Push(_) | Op::Pull(_) | Op::Branch(_) | Op::Long(_) => false,
    }
}

const fn is_pointer(mode: Operand) -> bool {
    matches!(
        mode,
        Operand::DpInd | Operand::DpIndY | Operand::DpLong | Operand::DpLongY
    )
}

/// The first thing the instruction uses in memory is at a known address that is not plain memory.
fn is_special_at(view: View, mode: Mode, instr: &Instr, writes: bool) -> bool {
    let Some(first) = fixed_address(mode, instr) else {
        return false;
    };
    let length = if matches!(instr.mode, Operand::DpLong | Operand::DpLongY) {
        3
    } else {
        1 + u32::from(instr.wide || is_pointer(instr.mode))
    };
    (0..length).any(|offset| {
        let place = view.area(step_on(first, offset, instr.mode.is_direct()));
        place == Area::Special || writes && matches!(place, Area::Rom(_))
    })
}

/// Addresses in the direct page stay in bank 0. All others go on into the next bank.
#[must_use]
pub const fn step_on(address: u32, offset: u32, stays: bool) -> u32 {
    (address + offset) & if stays { 0xffff } else { 0xff_ffff }
}

/// The address of an operand or its pointer, if no register but D and DB decides it.
#[must_use]
pub const fn fixed_address(mode: Mode, instr: &Instr) -> Option<u32> {
    let operand = instr.word();
    if matches!(instr.mode, Operand::Dp) || is_pointer(instr.mode) {
        return Some(mode.d().wrapping_add(operand) as u32);
    }
    if matches!(instr.mode, Operand::Abs) {
        return Some(long(mode.db(), operand));
    }
    if matches!(instr.mode, Operand::Long) {
        return Some(instr.operand);
    }
    None
}

/// Indirect jumps read their pointer from bank 0.
fn is_special_jump(view: View, instr: &Instr) -> bool {
    let first = u32::from(instr.word());
    matches!(instr.mode, Operand::AbsInd | Operand::AbsIndLong)
        && (0..3).any(|offset| view.area(step_on(first, offset, true)) == Area::Special)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cart::Cart;
    use crate::interp::Cpu;
    use crate::recomp::program::Ram;

    /// Code in work RAM is known only as far as somebody has noted it.
    #[test]
    fn a_region_in_work_ram_notes_the_whole_loop_that_waits() {
        let cart = Cart::new(&vec![0; 0x8000]).unwrap();
        let view = View::Main(&cart);
        let mut wram = vec![0xea; 0x2_0000];
        // LDA $4212, BMI to the end, LDA $2140, BNE to the start, STP
        let program = [
            0xad, 0x12, 0x42, 0x30, 0x05, 0xad, 0x40, 0x21, 0xd0, 0xf6, 0xdb,
        ];
        wram[0x100..][..program.len()].copy_from_slice(&program);
        let whole = Program {
            view,
            ram: Ram::Whole(&wram),
        };
        let [start, last] =
            [0x100, 0x108].map(|pc| Key::new(0, pc, Mode::of(&Cpu::default(), false)));
        let runs = Region::find(&whole, last).runs(&whole);
        let noted = Program {
            view,
            ram: Ram::Runs(&runs),
        };
        assert!(Region::find(&noted, last).waits_again(last, start));
        assert!(runs.iter().all(|run| run.is_in(&wram)));
    }
}
