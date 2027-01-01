//! Finds the code of a region: everything reachable from one place through direct branches.

use super::super::decode::{
    Alu, Condition, Implied, Instr, Jump, Mode, Op, Pair, Reg, Word, decode, flag,
};
use super::memory::SAFE;
use crate::bits::{high_byte, low_byte, sign_extend, word};
use crate::recomp::key::Key;
use crate::recomp::program::{self, Ram, Run};
use std::collections::HashMap;

/// A node ends after this many instructions at the latest. Before each node compiled code looks
/// whether there is time for all of it.
const LONGEST_NODE: usize = 16;
/// A region stops growing at this many instructions.
const LARGEST_REGION: usize = 128;
/// Code is not looked for in the direct page and the stack.
const FIRST: u16 = SAFE;
/// The last place where every instruction fits.
const LAST: u16 = 0xfffd;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub pc: u16,
    /// The direct page is at `$0100`.
    pub high_page: bool,
}

impl Place {
    pub const fn key(self) -> Key {
        Key::of_sound(self.pc, self.high_page)
    }

    pub const fn of(key: Key) -> Self {
        Self {
            pc: key.pc(),
            high_page: key.bank() & 1 != 0,
        }
    }

    const fn at(self, pc: u16) -> Self {
        Self { pc, ..self }
    }

    /// An address in the direct page.
    pub const fn direct(self, offset: u8) -> u16 {
        word(offset, self.high_page as u8)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub place: Place,
    pub instr: Instr,
    /// The region writes to the operand, an address. So it has to be read when the instruction runs.
    pub is_loose: bool,
}

impl Step {
    pub const fn next_pc(&self) -> u16 {
        self.place.pc.wrapping_add(self.instr.length as u16)
    }

    /// The place after it, if it does not jump.
    pub fn next(&self) -> Place {
        let mut next = self.place.at(self.next_pc());
        if let Op::Implied(Implied::Flags(flag::P, on)) = self.instr.op {
            next.high_page = on;
        }
        next
    }
}

/// What comes after the steps of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Next(Place),
    /// A jump back that may begin the next pass of a waiting loop.
    Again(Place),
    /// The last step is a branch.
    Branch {
        condition: Condition,
        taken: Place,
        /// As for `Again`.
        again: bool,
        next: Place,
    },
    /// On in another region.
    Call(Place),
    /// The last step works out where to go.
    Dynamic,
    /// The interpreter runs the instruction at this place.
    Leave(Place),
}

#[derive(Debug)]
pub struct Node {
    pub place: Place,
    pub steps: Vec<Step>,
    pub end: End,
}

pub struct Region {
    /// The first one is the entry.
    pub nodes: Vec<Node>,
    pub index: HashMap<Place, usize>,
    /// Every byte that was looked at, but no loose operands. With these alone, the same region is found again.
    pub runs: Vec<Run>,
}

/// The memory that a region is made from.
struct Code<'a> {
    ram: Ram<'a>,
    /// Where instructions are, and their bytes.
    seen: Vec<(u16, (u32, u8))>,
}

impl Region {
    pub fn find(ram: Ram, entry: Key) -> Self {
        let mut region = Self {
            nodes: Vec::new(),
            index: HashMap::new(),
            runs: Vec::new(),
        };
        let mut code = Code {
            ram,
            seen: Vec::new(),
        };
        let mut waiting = vec![Place::of(entry)];
        let mut size = 0;
        while let Some(place) = waiting.pop() {
            if region.index.contains_key(&place) || size >= LARGEST_REGION {
                continue;
            }
            let node = Node::find(&mut code, place);
            size += node.steps.len();
            match node.end {
                End::Next(next) => waiting.push(next),
                End::Branch {
                    taken, again, next, ..
                } => {
                    waiting.extend((!again).then_some(taken));
                    waiting.push(next);
                }
                End::Again(_) | End::Call(_) | End::Dynamic | End::Leave(_) => {}
            }
            region.index.insert(place, region.nodes.len());
            region.nodes.push(node);
        }
        region.loosen(&mut code.seen);
        region.runs = program::join(code.seen.into_iter().map(|(_, byte)| byte).collect());
        region
    }

    /// Sound programs that receive data often write the address where it goes into an instruction, and count its
    /// upper half up there. Without this, each address would make another region.
    fn loosen(&mut self, seen: &mut Vec<(u16, (u32, u8))>) {
        let steps = self.nodes.iter().flat_map(|node| &node.steps);
        let written: Vec<u16> = steps.filter_map(|step| written_at(&step.instr)).collect();
        for step in self.nodes.iter_mut().flat_map(|node| &mut node.steps) {
            let pc = step.place.pc;
            let is_operand = |at: u32| at.wrapping_sub(u32::from(pc) + 1) < 2;
            // In a page of code there is no echo.
            step.is_loose = is_indexed(step.instr.op)
                && high_byte(pc) == high_byte(pc + 2)
                && written.iter().any(|&at| is_operand(at.into()))
                && seen
                    .iter()
                    .all(|&(of, (at, _))| of == pc || !is_operand(at));
            if step.is_loose {
                seen.retain(|&(_, (at, _))| !is_operand(at));
            }
        }
    }

    /// The interpreter has to run the very first instruction.
    pub fn is_empty(&self) -> bool {
        self.nodes[0].steps.is_empty()
    }
}

impl Node {
    fn find(code: &mut Code, place: Place) -> Self {
        let mut node = Self {
            place,
            steps: Vec::new(),
            end: End::Leave(place),
        };
        let mut at = place;
        while node.steps.len() < LONGEST_NODE {
            node.end = End::Leave(at);
            let Some(instr) = code.fetch(at.pc).filter(|instr| !must_leave(at, instr)) else {
                return node;
            };
            let step = Step {
                place: at,
                instr,
                is_loose: false,
            };
            node.steps.push(step);
            if let Some(end) = end_of(code, &step) {
                node.end = end;
                return node;
            }
            at = step.next();
            node.end = End::Next(at);
        }
        node
    }

    /// Cycles before the last instruction begins.
    pub fn time_to_last(&self) -> u32 {
        let steps = self.steps.iter().rev().skip(1);
        steps.map(|step| u32::from(step.instr.cycles)).sum()
    }
}

impl Code<'_> {
    fn fetch(&mut self, pc: u16) -> Option<Instr> {
        if !(FIRST..=LAST).contains(&pc) {
            return None;
        }
        let first = u32::from(pc);
        let bytes = [0, 1, 2].map(|index| self.ram.byte(first + index));
        // The bytes after a short instruction may not be known.
        let instr = decode([bytes[0]?, bytes[1].unwrap_or(0), bytes[2].unwrap_or(0)]);
        for (address, byte) in (first..).zip(bytes).take(instr.length.into()) {
            match byte {
                Some(byte) => self.seen.push((pc, (address, byte))),
                // This one is loose.
                None if is_indexed(instr.op) => {}
                None => return None,
            }
        }
        Some(instr)
    }
}

/// How an instruction ends its node, if it does.
fn end_of(code: &mut Code, step: &Step) -> Option<End> {
    let place = step.place;
    let operand = step.instr.operand;
    let next = place.at(step.next_pc());
    let mut jump = |target: u16| {
        let target = place.at(target);
        if may_wait(code, target.pc, place.pc) {
            End::Again(target)
        } else {
            End::Next(target)
        }
    };
    match step.instr.op {
        Op::Branch(condition) => {
            let distance = if step.instr.length == 3 {
                high_byte(operand)
            } else {
                low_byte(operand)
            };
            let target = next.pc.wrapping_add(sign_extend(distance));
            Some(if condition == Condition::Always {
                jump(target)
            } else {
                End::Branch {
                    condition,
                    taken: place.at(target),
                    again: may_wait(code, target, place.pc),
                    next,
                }
            })
        }
        Op::Jump(jump_to) => Some(match jump_to {
            Jump::Absolute => jump(operand),
            Jump::Call => End::Call(place.at(operand)),
            Jump::CallPage => End::Call(place.at(0xff00 | operand)),
            Jump::PointerX
            | Jump::CallTable(_)
            | Jump::Break
            | Jump::Return
            | Jump::ReturnInterrupt => End::Dynamic,
        }),
        Op::Read(..)
        | Op::Combine(..)
        | Op::Store(..)
        | Op::Change(..)
        | Op::ChangeReg(..)
        | Op::Word(_)
        | Op::Bit(_)
        | Op::PutBit(..)
        | Op::TestBits(_)
        | Op::Move(..)
        | Op::Push(_)
        | Op::Pull(_)
        | Op::Implied(_) => None,
    }
}

/// A jump back from `last` to `first` may close a loop that waits: somewhere in between it reads a
/// port or a timer, or calls something that may do so.
fn may_wait(code: &mut Code, first: u16, last: u16) -> bool {
    let mut pc = first;
    while pc <= last {
        let Some(instr) = code.fetch(pc) else {
            return pc != first;
        };
        let is_call = matches!(instr.op, Op::Jump(Jump::Call | Jump::CallPage));
        let place = Place {
            pc,
            high_page: false,
        };
        let mut reads = read(place, &instr).into_iter().flatten();
        if is_call || reads.any(|at| matches!(at, 0xf4..=0xf7 | 0xfd..=0xff)) {
            return true;
        }
        pc = pc.wrapping_add(instr.length.into());
    }
    false
}

/// The operand is an address to which a register is added.
const fn is_indexed(op: Op) -> bool {
    matches!(
        op,
        Op::Read(_, _, Mode::AbsoluteX | Mode::AbsoluteY)
            | Op::Store(_, Mode::AbsoluteX | Mode::AbsoluteY)
    )
}

/// The address that an instruction writes, if it is a whole operand.
fn written_at(instr: &Instr) -> Option<u16> {
    let writes = matches!(
        instr.op,
        Op::Store(_, Mode::Absolute) | Op::Change(_, Mode::Absolute)
    );
    writes.then_some(instr.operand)
}

/// A write to this register needs a call. The others are bytes in memory.
pub const fn is_active(address: u16) -> bool {
    matches!(address, 0xf1 | 0xf3..=0xf7 | 0xfa..=0xfc)
}

/// The addresses that an instruction certainly uses, if no register decides them.
pub fn addresses(place: Place, instr: &Instr) -> [Option<u16>; 2] {
    let operand = instr.operand;
    let (first, second) = (low_byte(operand), high_byte(operand));
    let direct = |offset| Some(place.direct(offset));
    let of_mode = |mode: Mode| match mode {
        Mode::Direct => direct(first),
        Mode::Absolute => Some(operand),
        Mode::Immediate
        | Mode::DirectX
        | Mode::DirectY
        | Mode::AbsoluteX
        | Mode::AbsoluteY
        | Mode::AtX
        | Mode::PointerX
        | Mode::PointerY => None,
    };
    match instr.op {
        Op::Read(_, _, mode) | Op::Store(_, mode) | Op::Change(_, mode) => [of_mode(mode), None],
        Op::Combine(_, Pair::DirectDirect) => [direct(first), direct(second)],
        Op::Combine(_, Pair::DirectImmediate) => [direct(second), None],
        Op::Word(_) => [direct(first), direct(first.wrapping_add(1))],
        Op::Bit(_) => [Some(operand & 0x1fff), None],
        Op::PutBit(..)
        | Op::Branch(Condition::Bit(..) | Condition::NotEqual | Condition::Countdown) => {
            [direct(first), None]
        }
        Op::TestBits(_) => [Some(operand), None],
        Op::Combine(_, Pair::AtXAtY)
        | Op::ChangeReg(..)
        | Op::Branch(_)
        | Op::Jump(_)
        | Op::Move(..)
        | Op::Push(_)
        | Op::Pull(_)
        | Op::Implied(_) => [None, None],
    }
}

/// Where an instruction certainly reads.
fn read(place: Place, instr: &Instr) -> [Option<u16>; 2] {
    let both = addresses(place, instr);
    let op = instr.op;
    if op == Op::Combine(Alu::Load, Pair::DirectDirect) {
        [both[0], None]
    } else if op == Op::Combine(Alu::Load, Pair::DirectImmediate)
        || matches!(op, Op::Store(..) | Op::Word(Word::Store))
    {
        [None; 2]
    } else {
        both
    }
}

/// Compiled code cannot do this instruction.
fn must_leave(place: Place, instr: &Instr) -> bool {
    // It could not stop after the write, as it goes on in two places.
    let counts_in_register = instr.op == Op::Branch(Condition::Countdown)
        && matches!(place.direct(low_byte(instr.operand)), 0xf0..=0xff);
    counts_in_register || is_rare(instr.op)
}

/// Not worth the trouble.
fn is_rare(op: Op) -> bool {
    match op {
        Op::Implied(implied) => match implied {
            Implied::Divide | Implied::AdjustAdd | Implied::AdjustSub | Implied::Halt => true,
            Implied::Flags(flags, _) => flags == flag::I,
            Implied::Nop
            | Implied::Multiply
            | Implied::SwapNibbles
            | Implied::NotCarry
            | Implied::LoadNext
            | Implied::StoreNext => false,
        },
        Op::Jump(jump) => matches!(jump, Jump::Break | Jump::ReturnInterrupt),
        Op::Pull(reg) => reg == Reg::Flags,
        Op::Read(..)
        | Op::Combine(..)
        | Op::Store(..)
        | Op::Change(..)
        | Op::ChangeReg(..)
        | Op::Word(_)
        | Op::Bit(_)
        | Op::PutBit(..)
        | Op::TestBits(_)
        | Op::Branch(_)
        | Op::Move(..)
        | Op::Push(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It writes to the operand of an instruction. With a branch into it, that is an instruction as well.
    #[test]
    fn an_operand_is_loose_unless_it_also_runs() {
        const START: u32 = 0x400;
        for (branch, loose) in [(0x00, vec![0x404]), (0xfc, vec![])] {
            let code = vec![0xc5, 0x05, 0x04, 0x00, 0xd6, 0x2f, 0x02, 0xd0, branch, 0x6f];
            let whole = Run {
                start: START,
                bytes: code,
            };
            let entry = Key::of_sound(0x400, false);
            let first = Region::find(Ram::Runs(&[whole]), entry);
            // The compiler only gets the bytes that were noted.
            let second = Region::find(Ram::Runs(&first.runs), entry);
            assert_eq!(first.runs, second.runs);
            for region in [&first, &second] {
                let steps = region.nodes.iter().flat_map(|node| &node.steps);
                let found = steps.filter(|step| step.is_loose);
                assert_eq!(found.map(|step| step.place.pc).collect::<Vec<_>>(), loose);
            }
            let noted: usize = first.runs.iter().map(|run| run.bytes.len()).sum();
            assert_eq!(noted, 10 - 2 * loose.len());
        }
    }
}
