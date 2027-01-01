//! Finds loops of one node that only copy or fill memory. `bus::repeat` runs most of their passes at once.

use super::graph::{End, Node, Step};
use super::key::{FAST_ROM, X};
use super::view::View;
use crate::bits::long;
use crate::decode::{Condition, Implied, Instr, Long, Mode as Operand, Op, Read, Write, flag};

/// X or Y.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Index {
    X,
    Y,
}

/// An address that moves with an index register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moving {
    pub base: u32,
    pub index: Index,
}

/// Until when a loop goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// This register is 0.
    Zero(Index),
    /// It is negative.
    Negative(Index),
    /// It has this value.
    Is(Index, u16),
    /// A, which counts the bytes of a move, was 0.
    Moved,
}

impl Until {
    /// The register that decides it.
    #[must_use]
    pub const fn index(self) -> Option<Index> {
        match self {
            Self::Zero(index) | Self::Negative(index) | Self::Is(index, _) => Some(index),
            Self::Moved => None,
        }
    }
}

/// What a loop stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    From(Moving),
    A,
    Zero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Repeat {
    pub value: Value,
    pub to: Moving,
    pub wide: bool,
    /// What a pass adds to X and Y.
    pub moves: [i32; 2],
    pub until: Until,
    /// Clocks of a pass without those for the memory that it moves.
    pub clocks: u32,
}

impl Repeat {
    /// The loop that this node is, if it is one.
    #[must_use]
    pub fn find(view: View, node: &Node) -> Option<Self> {
        let repeat = match node.end {
            End::Branch {
                condition, taken, ..
            } if taken == node.key => Self::for_branch(view, node, condition)?,
            End::Repeat { again, .. } if again == node.key => Self::for_move(view, node)?,
            End::Branch { .. }
            | End::Repeat { .. }
            | End::Next(_)
            | End::Call(_)
            | End::Dynamic
            | End::Leave(_) => return None,
        };
        repeat.fits().then_some(repeat)
    }

    /// `MVN` and `MVP`.
    fn for_move(view: View, node: &Node) -> Option<Self> {
        let [step] = node.steps[..] else {
            return None;
        };
        let [to, from] = step.instr.word().to_le_bytes();
        let place = |bank, index| Moving {
            base: long(bank, 0),
            index,
        };
        let by = if step.instr.op == Op::Long(Long::Mvn) {
            1
        } else {
            -1
        };
        (!step.key.mode().has(X)).then(|| Self {
            value: Value::From(place(from, Index::X)),
            to: place(to, Index::Y),
            wide: false,
            moves: [by; 2],
            until: Until::Moved,
            clocks: clocks(view, &step),
        })
    }

    /// Perhaps `LDA`, then `STA` or `STZ`, then all that moves X and Y, perhaps a comparison, and the branch.
    fn for_branch(view: View, node: &Node, condition: Condition) -> Option<Self> {
        let (_, mut steps) = node.steps.split_last()?;
        let mut loaded = None;
        if let [first, rest @ ..] = steps
            && first.instr.op == Op::Read(Read::Lda)
        {
            loaded = Some(Value::From(moving(first)?));
            steps = rest;
        }
        let [store, steps @ ..] = steps else {
            return None;
        };
        let value = match (store.instr.op, loaded) {
            (Op::Write(Write::Sta), _) => loaded.unwrap_or(Value::A),
            (Op::Write(Write::Stz), None) => Value::Zero,
            (_, _) => return None,
        };
        let (moves, until) = count(steps, condition)?;
        let idle = view.idle();
        Some(Self {
            value,
            to: moving(store)?,
            wide: store.instr.wide,
            moves,
            until,
            clocks: node
                .steps
                .iter()
                .map(|step| clocks(view, step))
                .sum::<u32>()
                + idle,
        })
    }

    /// What a pass adds to a register.
    #[must_use]
    pub const fn step(&self, index: Index) -> i32 {
        self.moves[index as usize]
    }

    /// Every pass goes on where the one before it stopped.
    fn fits(&self) -> bool {
        let size = if self.wide { 2 } else { 1 };
        let step = self.step(self.to.index);
        let is_same = match self.value {
            Value::From(from) => self.step(from.index) == step,
            Value::A | Value::Zero => true,
        };
        let can_count = self.moves.iter().all(|step| step.abs() <= 2)
            && self.until.index().is_none_or(|index| self.step(index) != 0);
        step.abs() == size && is_same && can_count
    }
}

/// Clocks for an instruction without those for its data.
pub fn clocks(view: View, step: &Step) -> u32 {
    let instr = &step.instr;
    let fetch = view.cost(step.key.address(), step.key.mode().has(FAST_ROM));
    let idle = u32::from(instr.idle) + u32::from(instr.crossing);
    fetch * u32::from(instr.length) + view.idle() * idle
}

/// The address of an instruction with an index, if its time does not depend on that.
fn moving(step: &Step) -> Option<Moving> {
    let Instr { mode, operand, .. } = step.instr;
    let index = if matches!(mode, Operand::AbsX | Operand::LongX) {
        Index::X
    } else if mode == Operand::AbsY {
        Index::Y
    } else {
        return None;
    };
    let base = if mode == Operand::LongX {
        operand
    } else {
        long(step.key.mode().db(), step.instr.word())
    };
    let depends = step.instr.crossing && step.key.mode().has(X);
    (!depends).then_some(Moving { base, index })
}

/// The instructions that move an index register.
const STEPS: [(Implied, Index, i32); 4] = [
    (Implied::Inx, Index::X, 1),
    (Implied::Iny, Index::Y, 1),
    (Implied::Dex, Index::X, -1),
    (Implied::Dey, Index::Y, -1),
];

/// What these instructions add to X and Y, and until when the branch after them is taken.
fn count(steps: &[Step], condition: Condition) -> Option<([i32; 2], Until)> {
    let mut moves = [0; 2];
    let mut until = None;
    for step in steps {
        if let Op::Read(op @ (Read::Cpx | Read::Cpy)) = step.instr.op
            && step.instr.mode == Operand::Immediate
        {
            let index = if op == Read::Cpx { Index::X } else { Index::Y };
            until = Some(Until::Is(index, step.instr.word()));
        } else {
            let mut steps = STEPS.iter();
            let &(_, index, by) = steps.find(|(op, ..)| Op::Implied(*op) == step.instr.op)?;
            moves[index as usize] += by;
            until = Some(Until::Zero(index));
        }
    }
    let until = match (until?, condition) {
        (until, Condition::Clear(flag::Z)) => until,
        (Until::Zero(index), Condition::Clear(flag::N)) if moves[index as usize] < 0 => {
            Until::Negative(index)
        }
        (until @ Until::Is(index, _), Condition::Clear(flag::C)) if moves[index as usize] > 0 => {
            until
        }
        _ => return None,
    };
    Some((moves, until))
}
