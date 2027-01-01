//! When a node may run although the time is nearly up.
//!
//! Only what the SPC700 does with the ports has to happen in time: the main CPU sees nothing else of it. So
//! a node may end late if its last use of a port comes early enough. Without this, the interpreter has to
//! run the instructions that still begin in time, each time when the main CPU looks at a port.

use super::super::decode::{Condition, Implied, Jump, Mode, Op, Pair};
use super::graph::{Node, Step, addresses};
use super::memory::SAFE;
use crate::bits::{high_byte, low_byte, word};

/// What must be so before a node may end late.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Late {
    /// Cycles before the last instruction begins that may use a port.
    pub time: u32,
    /// Bytes that are the upper half of an address to which a register is added. From `FIRST_PAGE` to
    /// `LAST_PAGE` there is no port.
    pub pages: Vec<u16>,
}

/// Neither the first two pages nor, with a register added, what comes after the end of memory: page 0 again.
pub const FIRST_PAGE: u8 = 2;
pub const LAST_PAGE: u8 = 0xfe;
const _: () = assert!(word(0, FIRST_PAGE) >= SAFE && word(0xff, LAST_PAGE) <= 0xffff - 0xff);

/// What an instruction may use besides the addresses that are certain.
#[derive(Clone, Copy)]
enum Use {
    Nothing,
    /// Something in pages without a port. Code may be there.
    Far,
    /// Something in the pages from this byte on, the upper half of an address.
    Behind(u16),
    /// Perhaps a port.
    Anything,
}

impl Late {
    /// `None` if the node has to come to its last instruction in time.
    pub fn of(node: &Node) -> Option<Self> {
        let mut late = Self::default();
        let mut time = 0;
        // What the steps before may have changed.
        let mut used: Vec<u16> = Vec::new();
        let (mut is_wild, mut goes_far) = (false, false);
        for step in &node.steps {
            let certain = addresses(step.place, &step.instr).into_iter().flatten();
            let is_port = match use_of(step) {
                Use::Nothing => certain.clone().any(is_port),
                Use::Far => {
                    goes_far = true;
                    false
                }
                Use::Behind(at) if !is_wild && !(goes_far && at >= SAFE) && !used.contains(&at) => {
                    late.pages.push(at);
                    goes_far = true;
                    false
                }
                Use::Behind(_) | Use::Anything => {
                    is_wild = true;
                    true
                }
            };
            if is_port {
                late.time = time;
                late.pages.clear();
            }
            used.extend(certain);
            time += u32::from(step.instr.cycles);
        }
        (late.time < node.time_to_last()).then_some(late)
    }
}

/// The ports, and the register that clears them.
const fn is_port(address: u16) -> bool {
    matches!(address, 0xf0 | 0xf1 | 0xf4..=0xf7)
}

fn use_of(step: &Step) -> Use {
    let operand = step.instr.operand;
    let direct = |offset| step.place.direct(offset);
    let in_direct_page = if direct(0) == 0 {
        Use::Anything
    } else {
        Use::Nothing
    };
    let of_mode = |mode: Mode| match mode {
        Mode::Immediate | Mode::Direct | Mode::Absolute => Use::Nothing,
        Mode::AbsoluteX | Mode::AbsoluteY if step.is_loose => Use::Behind(step.place.pc + 2),
        Mode::AbsoluteX | Mode::AbsoluteY
            if (FIRST_PAGE..=LAST_PAGE).contains(&high_byte(operand)) =>
        {
            Use::Far
        }
        Mode::AbsoluteX | Mode::AbsoluteY | Mode::PointerX => Use::Anything,
        // The address itself may come from a port. In page 1, the stack and other writes may change it.
        Mode::PointerY if direct(low_byte(operand)) >= 0xef => Use::Anything,
        Mode::PointerY => Use::Behind(direct(low_byte(operand).wrapping_add(1))),
        Mode::DirectX | Mode::DirectY | Mode::AtX => in_direct_page,
    };
    match step.instr.op {
        Op::Read(_, _, mode) | Op::Store(_, mode) | Op::Change(_, mode) => of_mode(mode),
        Op::Combine(_, Pair::AtXAtY)
        | Op::Branch(Condition::NotEqualX)
        | Op::Implied(Implied::LoadNext | Implied::StoreNext) => in_direct_page,
        Op::Jump(Jump::PointerX) => of_mode(Mode::AbsoluteX),
        Op::Combine(..)
        | Op::ChangeReg(..)
        | Op::Word(_)
        | Op::Bit(_)
        | Op::PutBit(..)
        | Op::TestBits(_)
        | Op::Branch(_)
        | Op::Jump(_)
        | Op::Move(..)
        | Op::Push(_)
        | Op::Pull(_)
        | Op::Implied(_) => Use::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph::Region;
    use super::*;
    use crate::recomp::key::Key;
    use crate::recomp::program::{Ram, Run};

    /// The answer for the first node of this program, which begins at `$0400`.
    fn late(program: &[u8]) -> Option<(u32, Vec<u16>)> {
        let run = Run {
            start: 0x400,
            bytes: program.to_vec(),
        };
        let region = Region::find(Ram::Runs(&[run]), Key::of_sound(0x400, false));
        Late::of(&region.nodes[0]).map(|late| (late.time, late.pages))
    }

    #[test]
    fn a_node_may_end_late_after_its_last_use_of_a_port() {
        // INC Y, MOV A,$F5, INC Y twice.
        assert_eq!(late(&[0xfc, 0xe4, 0xf5, 0xfc, 0xfc]), Some((2, vec![])));
        // The port is the last.
        assert_eq!(late(&[0xfc, 0xfc, 0xe4, 0xf5]), None);
        // MOV A,(X) may be one, but not in page 1, after SETP.
        assert_eq!(late(&[0xfc, 0xe6, 0xfc]), Some((2, vec![])));
        assert_eq!(late(&[0x40, 0xe6, 0xfc]), Some((0, vec![])));
    }

    #[test]
    fn a_pointer_is_looked_at_unless_the_node_may_change_it() {
        // MOV [$20]+Y,A and INC Y.
        assert_eq!(late(&[0xd7, 0x20, 0xfc]), Some((0, vec![0x21])));
        // After INC $21, and after MOV (X),A.
        assert_eq!(late(&[0xab, 0x21, 0xd7, 0x20, 0xfc]), Some((4, vec![])));
        assert_eq!(late(&[0xc6, 0xd7, 0x20, 0xfc]), Some((4, vec![])));
        // A write through one pointer does not change another one, which is in the first two pages.
        let both = [0xd7, 0x20, 0xd7, 0x22, 0xfc];
        assert_eq!(late(&both), Some((0, vec![0x21, 0x23])));
        // The address of a pointer at $F3 comes from a port, and one in page 1 is in the stack.
        assert_eq!(late(&[0xfc, 0xf7, 0xf3, 0xfc]), Some((2, vec![])));
        assert_eq!(late(&[0x40, 0xf7, 0x20, 0xfc]), Some((2, vec![])));
    }

    #[test]
    fn an_address_that_the_region_writes_is_looked_at_too() {
        // MOV !$0900+Y,A, INC Y and INC !$0402, which writes the upper half of that address.
        let store = [0xd6, 0x00, 0x09, 0xfc, 0xac, 0x02, 0x04];
        assert_eq!(late(&store), Some((0, vec![0x402])));
        // A write through a pointer may come there first.
        let program = [0xd7, 0x20, 0xd6, 0x00, 0x09, 0xfc, 0xac, 0x04, 0x04];
        assert_eq!(late(&program), Some((7, vec![])));
        // So may MOV !$0400+X,A.
        let program = [0xd5, 0x00, 0x04, 0xd6, 0x00, 0x09, 0xfc, 0xac, 0x05, 0x04];
        assert_eq!(late(&program), Some((6, vec![])));
    }
}
