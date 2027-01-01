//! Finds loops that only wait: they read, compare and go back. Section 5.6 of DESIGN.md.
//!
//! The machine runs one pass of such a loop. When that changed nothing, it skips to the moment
//! when something that the loop reads can change.

use super::graph::{Node, Step, fetch, fixed_address, step_on};
use super::key::{FAST_ROM, Key};
use super::program::{Program, Run};
use super::repeat;
use super::view::View;
use crate::bits::{low_byte, sign_extend};
use crate::bus::map::Area;
use crate::bus::quiet::{CHIP_RUNS, Watch};
use crate::cart::Cart;
use crate::chips::{Chip, sa1};
use crate::decode::{
    Condition, Implied, Instr, Jump, Long, Mode as Operand, Op, Read, Write, flag,
};

/// A loop that is longer does more than wait.
const LONGEST_LOOP: usize = 16;

/// Bytes of work RAM that a waiting loop may write.
const MOST_WRITTEN: usize = 4;

/// What decides whether a loop goes on, where the rest of what it reads does not matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// These bits of `$4212`.
    These(u8),
    /// Those of the accumulator, as after `BIT`.
    OfA,
    /// Whether the beam is in a line with this low byte. The loop latches it itself.
    Line(u8),
    /// The same with the byte at this place of work RAM.
    LineAt(u32),
}

/// How often a loop may use ports of the sound unit.
pub const MOST_USES: usize = 3;

/// A pass of a loop that asks ports of the sound unit, and does the same in the next pass if it finds the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pass {
    pub clocks: u16,
    /// How long the parts are after each use of a port, the last use first. No part takes no time: there are fewer.
    pub after: [u16; MOST_USES],
    /// It sends a byte.
    pub sends: bool,
}

/// A loop from the place of its key to `last`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    pub last: u16,
    /// The registers that it reads.
    pub watch: Watch,
    /// Where it writes in work RAM. It only waits if it writes what is there already.
    pub written: [Option<u32>; MOST_WRITTEN],
    /// Where this is known, the rest of what the loop read is forgotten in the next pass.
    pub asked: Option<Asked>,
    /// For a loop that reads a port of the sound unit first. What a pass does then depends on that, and on nothing
    /// that the pass before it did.
    pub port: Option<Pass>,
}

impl Wait {
    /// The waiting loop that begins at `start`, if there is one.
    #[must_use]
    pub fn find(program: &Program, start: Key) -> Option<Self> {
        Self::for_registers(program, start)
            .or_else(|| Self::for_line(program, start))
            .or_else(|| Self::for_sending(program, start))
    }

    /// Whether the code at `place` is a part of such a loop.
    #[must_use]
    pub fn is_around(program: &Program, place: Key) -> bool {
        // A loop goes back after a few nodes.
        const MOST_NODES: usize = 4;
        if Self::find(program, place).is_some() {
            return true;
        }
        let mut nodes = vec![place];
        for index in 0..MOST_NODES {
            let Some(&key) = nodes.get(index) else {
                break;
            };
            let node = Node::find(program, key);
            let last = node.steps.last().map(|step| step.key.pc());
            for next in node.end.followers().into_iter().flatten() {
                if next.pc() > place.pc() {
                    nodes.push(next);
                } else if Self::find(program, next).is_some_and(|wait| Some(wait.last) == last) {
                    return true;
                }
            }
        }
        false
    }

    /// The machine cannot run its passes as it does for other loops: they write to the sound unit.
    #[must_use]
    pub fn sends(&self) -> bool {
        self.port.is_some_and(|pass| pass.sends)
    }

    /// `STA $2140, CMP $2140` and `BNE` to the start, or the like with other registers. With an address of two
    /// bytes, more than a cycle of the SPC700 lies between sending and reading.
    fn for_sending(program: &Program, start: Key) -> Option<Self> {
        let send = fetch(program, start)?;
        let after =
            |at: Key, instr: &Instr| at.at(at.pc().wrapping_add(instr.length.into()), at.mode());
        let asks_at = after(start, &send);
        let ask = fetch(program, asks_at)?;
        let last = after(asks_at, &ask);
        let branch = fetch(program, last)?;
        let is_loop = matches!(send.op, Op::Write(_))
            && are_ports(start, &send)?
            && matches!(ask.op, Op::Read(_))
            && matches!(ask.mode, Operand::Abs | Operand::Long)
            && target(&branch, after(last, &branch).pc()) == Some(start.pc());
        let port = Asking::pass(program.view, start, &[send, ask, branch]);
        port.filter(|_| is_loop).map(|port| Self {
            last: last.pc(),
            watch: Watch::default(),
            written: [None; MOST_WRITTEN],
            asked: None,
            port: Some(port),
        })
    }

    /// `LDA $2137`, twice `LDA $213D, XBA`, then `CMP` and `BNE` to the start. Perhaps with a `SEP #$20` before
    /// them, which changes nothing in the second pass.
    fn for_line(program: &Program, start: Key) -> Option<Self> {
        let mut at = start;
        let mut next = || {
            let (instr, place) = (fetch(program, at)?, at);
            at = start.at(at.pc().wrapping_add(instr.length.into()), start.mode());
            Some((instr, place))
        };
        let first = fetch(program, start)?;
        if first.op == Op::Implied(Implied::Sep) && first.word() == flag::M.into() {
            next()?;
        }
        for register in [0x2137, 0x213d, 0x213d] {
            let (load, at) = next()?;
            let address = fixed(at, &load)?.next()?;
            let is_there = address & 0x40_ffff == register
                && matches!(program.view, View::Main(_))
                && load.op == Op::Read(Read::Lda)
                && !load.wide;
            let has_turned = register == 0x2137 || next()?.0.op == Op::Implied(Implied::Xba);
            if !is_there || !has_turned {
                return None;
            }
        }
        let (compare, place) = next()?;
        let asked = if compare.mode == Operand::Immediate {
            Asked::Line(low_byte(compare.word()))
        } else {
            let address = fixed(place, &compare)?.next()?;
            let Area::Wram(offset) = program.view.area(address) else {
                return None;
            };
            Asked::LineAt(offset)
        };
        let (branch, last) = next()?;
        let goes_back = compare.op == Op::Read(Read::Cmp)
            && !compare.wide
            && branch.op == Op::Branch(Condition::Clear(flag::Z))
            && target(&branch, at.pc()) == Some(start.pc());
        goes_back.then_some(Self {
            last: last.pc(),
            watch: Watch::default(),
            written: [None; MOST_WRITTEN],
            asked: Some(asked),
            port: None,
        })
    }

    fn for_registers(program: &Program, start: Key) -> Option<Self> {
        let mut pass = Harmless::default();
        let mut found = None;
        let mut at = start;
        for _ in 0..LONGEST_LOOP {
            let Some(instr) = fetch(program, at) else {
                break;
            };
            let next = at.pc().wrapping_add(instr.length.into());
            pass.instrs.push(instr);
            if target(&instr, next) == Some(start.pc()) {
                let asked = asked(&pass.instrs).filter(|_| pass.watch.is_blanking());
                let port = Asking::pass(program.view, start, &pass.instrs);
                found = Some(Self {
                    last: at.pc(),
                    watch: pass.watch,
                    written: std::array::from_fn(|index| pass.written.get(index).copied()),
                    asked,
                    port,
                });
                // Otherwise another branch may go back too, further on. Then this one is rarely taken, as where a
                // port is read until it is twice the same.
                let asks_once = port.is_some_and(|pass| pass.after[1] == 0);
                let always = instr.op == Op::Branch(Condition::Always);
                if asked.is_some() || asks_once || always {
                    break;
                }
            }
            if pass.add(program, at, &instr).is_none() {
                break;
            }
            at = start.at(next, start.mode());
        }
        found
    }
}

/// The instructions of a loop so far, which do nothing that a second pass would not do again.
#[derive(Default)]
struct Harmless {
    instrs: Vec<Instr>,
    watch: Watch,
    written: Vec<u32>,
}

impl Harmless {
    /// `None` when the instruction is not like that.
    fn add(&mut self, program: &Program, at: Key, instr: &Instr) -> Option<()> {
        match instr.op {
            Op::Read(op) if asks_chip(program, at, instr, op) => {
                self.watch = self.watch.and(Watch::chip());
            }
            Op::Read(op) => self.watch = self.watch.and(reads(program.view, at, instr, op)?),
            // For an SA-1, any write counts as a change.
            Op::Write(_) if program.view.is_main() => {
                for address in fixed(at, instr)? {
                    let Area::Wram(offset) = program.view.area(address) else {
                        return None;
                    };
                    self.written.push(offset);
                }
                if self.written.len() > MOST_WRITTEN {
                    return None;
                }
            }
            // Widths that the registers have already.
            Op::Implied(Implied::Sep) => {
                let bits = low_byte(instr.word());
                let is_same = at.mode().with_status(bits, true) == at.mode();
                return (bits & !(flag::M | flag::X) == 0 && is_same).then_some(());
            }
            Op::Branch(_) | Op::Implied(Implied::Nop) | Op::Long(Long::Wai) => {}
            Op::Write(_)
            | Op::Modify(_)
            | Op::Implied(_)
            | Op::Push(_)
            | Op::Pull(_)
            | Op::Jump(_)
            | Op::Long(_) => return None,
        }
        Some(())
    }
}

/// Waiting loops in work RAM that were found before. A loop there has no entry in the tables of compiled
/// code, and looking through it takes longer than running it.
#[derive(Default)]
pub struct Known([Option<(Key, Run, Wait)>; 8]);

impl Known {
    /// As `Wait::find`, for a loop in work RAM. The code is compared with what it was.
    pub fn find(&mut self, program: &Program, wram: &[u8], start: Key) -> Option<Wait> {
        let place = &mut self.0[usize::from(start.pc() >> 1) % 8];
        if let Some((key, code, wait)) = place
            && *key == start
            && code.is_in(wram)
        {
            return Some(*wait);
        }
        let wait = Wait::find(program, start)?;
        *place = code_of(program, wram, start, wait).map(|code| (start, code, wait));
        Some(wait)
    }
}

/// The bytes of a loop. `None` when it goes on at the start of the bank.
fn code_of(program: &Program, wram: &[u8], start: Key, wait: Wait) -> Option<Run> {
    let Area::Wram(offset) = program.view.area(start.address()) else {
        return None;
    };
    // The last instruction has four bytes at most.
    let length = usize::from(wait.last.checked_sub(start.pc())?) + 4;
    let bytes = wram.get(offset as usize..)?.get(..length)?.to_vec();
    Some(Run {
        start: offset,
        bytes,
    })
}

/// Where a branch or a jump goes, in the same bank.
fn target(instr: &Instr, next: u16) -> Option<u16> {
    match (instr.op, instr.mode) {
        (Op::Branch(_), Operand::Relative) => {
            Some(next.wrapping_add(sign_extend(low_byte(instr.word()))))
        }
        (Op::Branch(_), _) => Some(next.wrapping_add(instr.word())),
        (Op::Jump(Jump::Jmp), Operand::Abs) => Some(instr.word()),
        _ => None,
    }
}

/// The bits that decide whether a loop goes on that reads one byte, perhaps masks it, and branches.
fn asked(instrs: &[Instr]) -> Option<Asked> {
    let (first, rest) = instrs.split_first()?;
    let (Op::Read(read), false) = (first.op, first.wide) else {
        return None;
    };
    let tested = |instr: &Instr| {
        let Op::Branch(Condition::Set(flag) | Condition::Clear(flag)) = instr.op else {
            return None;
        };
        Some(flag)
    };
    match (read, rest) {
        (Read::Lda | Read::Bit, [branch]) if tested(branch)? == flag::N => Some(Asked::These(0x80)),
        (Read::Bit, [branch]) if tested(branch)? == flag::Z => Some(Asked::OfA),
        (Read::Lda, [and, branch])
            if and.op == Op::Read(Read::And)
                && and.mode == Operand::Immediate
                && tested(branch)? == flag::Z =>
        {
            Some(Asked::These(low_byte(and.word())))
        }
        _ => None,
    }
}

/// What a pass has done so far that asks ports of the sound unit. All else that it finds must be the same in the next
/// pass.
#[derive(Default)]
struct Asking {
    clocks: u32,
    /// The clocks after each use of a port.
    uses: Vec<u32>,
    sends: bool,
    /// The registers that were loaded, and those that were used without that.
    loaded: Vec<Read>,
    kept: Vec<Read>,
    /// The places in work RAM that were read.
    read: Vec<u32>,
}

impl Asking {
    fn pass(view: View, start: Key, instrs: &[Instr]) -> Option<Pass> {
        if !view.is_main() {
            return None;
        }
        let mut pass = Self::default();
        let mut at = start;
        for instr in instrs {
            pass.clocks += clocks_of(view, at, instr)?;
            let next = at.pc().wrapping_add(instr.length.into());
            match instr.op {
                Op::Read(op) => pass.read(view, at, instr, op)?,
                Op::Write(op) => pass.write(view, at, instr, op)?,
                Op::Branch(_) if target(instr, next) == Some(start.pc()) => {}
                Op::Implied(Implied::Nop | Implied::Sep) => {}
                Op::Branch(_)
                | Op::Modify(_)
                | Op::Implied(_)
                | Op::Push(_)
                | Op::Pull(_)
                | Op::Jump(_)
                | Op::Long(_) => return None,
            }
            at = at.at(next, at.mode());
        }
        // The jump back.
        let clocks = pass.clocks + view.idle();
        if pass.uses.is_empty() || pass.uses.len() > MOST_USES {
            return None;
        }
        let mut after = [0; MOST_USES];
        for (after, used) in after.iter_mut().zip(pass.uses.iter().rev()) {
            *after = u16::try_from(clocks - used).ok()?;
        }
        Some(Pass {
            clocks: u16::try_from(clocks).ok()?,
            after,
            sends: pass.sends,
        })
    }

    fn read(&mut self, view: View, at: Key, instr: &Instr, op: Read) -> Option<()> {
        let register = match op {
            Read::Ldx | Read::Cpx => Read::Ldx,
            Read::Ldy | Read::Cpy => Read::Ldy,
            Read::Lda | Read::Cmp | Read::Bit | Read::And | Read::Ora | Read::Eor => Read::Lda,
            Read::Adc | Read::Sbc => return None,
        };
        if op == register {
            // The next pass would use what was loaded here.
            if self.kept.contains(&register) {
                return None;
            }
            self.loaded.push(register);
        }
        let changes = matches!(op, Read::And | Read::Ora | Read::Eor);
        self.uses_register(register, changes)?;
        if instr.mode == Operand::Immediate {
            return Some(());
        }
        if are_ports(at, instr)? {
            self.uses.push(self.clocks);
            return Some(());
        }
        for address in fixed(at, instr)? {
            match view.area(address) {
                Area::Wram(offset) => self.read.push(offset),
                Area::Rom(_) | Area::Sram(_) => {}
                Area::Special => return None,
            }
        }
        Some(())
    }

    fn write(&mut self, view: View, at: Key, instr: &Instr, op: Write) -> Option<()> {
        match op {
            Write::Sta => self.uses_register(Read::Lda, false)?,
            Write::Stx => self.uses_register(Read::Ldx, false)?,
            Write::Sty => self.uses_register(Read::Ldy, false)?,
            Write::Stz => {}
        }
        if are_ports(at, instr)? {
            self.sends = true;
            if instr.wide {
                let byte = view.cost(0x2140, false);
                self.uses.push(self.clocks - byte);
            }
            self.uses.push(self.clocks);
            return Some(());
        }
        for address in fixed(at, instr)? {
            match view.area(address) {
                // The next pass would read what was written here.
                Area::Wram(offset) if !self.read.contains(&offset) => {}
                Area::Wram(_) | Area::Rom(_) | Area::Sram(_) | Area::Special => return None,
            }
        }
        Some(())
    }

    /// Only a register that the pass has loaded may be changed.
    fn uses_register(&mut self, register: Read, changes: bool) -> Option<()> {
        if !self.loaded.contains(&register) {
            self.kept.push(register);
            return (!changes).then_some(());
        }
        Some(())
    }
}

/// Whether an instruction only reads or writes ports of the sound unit, always the same.
fn are_ports(at: Key, instr: &Instr) -> Option<bool> {
    Some(fixed(at, instr)?.all(|address| matches!(address & 0x40_ffff, 0x2140..=0x217f)))
}

/// How long an instruction takes. `None` when its address is not always the same.
fn clocks_of(view: View, at: Key, instr: &Instr) -> Option<u32> {
    let mode = at.mode();
    let mut clocks = repeat::clocks(
        view,
        &Step {
            key: at,
            instr: *instr,
        },
    );
    if instr.mode.is_direct() && mode.d() & 0xff != 0 {
        clocks += view.idle();
    }
    if !matches!(
        instr.mode,
        Operand::None | Operand::Immediate | Operand::Relative
    ) {
        for address in fixed(at, instr)? {
            clocks += view.cost(address, mode.has(FAST_ROM));
        }
    }
    Some(clocks)
}

/// Whether an instruction reads the status of a Super FX, and nothing but the bit that tells whether it
/// runs can matter after the next one. The machine also checks the accumulator.
fn asks_chip(program: &Program, at: Key, instr: &Instr, op: Read) -> bool {
    const STATUS: u16 = 0x3030;
    let is_status = instr.mode == Operand::Abs
        && instr.word() == STATUS
        && at.mode().db() & 0x40 == 0
        && matches!(program.view, View::Main(cart) if matches!(cart.chip, Chip::SuperFx(_)));
    // `BIT` also copies the two highest bits, which stay as they are in the upper byte only.
    let is_masked = || {
        let next = fetch(
            program,
            at.at(at.pc().wrapping_add(instr.length.into()), at.mode()),
        );
        next.is_some_and(|next| {
            matches!(next.op, Op::Read(Read::And))
                && next.mode == Operand::Immediate
                && next.word() & !CHIP_RUNS == 0
        })
    };
    is_status && (matches!(op, Read::Bit) && instr.wide || matches!(op, Read::Lda) && is_masked())
}

/// The registers that an instruction reads. `None` when a second pass could do something else.
fn reads(view: View, at: Key, instr: &Instr, op: Read) -> Option<Watch> {
    let none = Watch::default();
    if matches!(op, Read::Adc | Read::Sbc) {
        return None;
    }
    if instr.mode == Operand::Immediate {
        return Some(none);
    }
    fixed(at, instr)?.try_fold(none, |watch, address| match (view.area(address), view) {
        (Area::Wram(_) | Area::Rom(_) | Area::Sram(_), _) => Some(watch),
        // The chip itself runs the passes, and sees when reading changes something.
        (Area::Special, View::Sa1 { .. }) => sa1::may_wait_for(address).then_some(watch),
        (Area::Special, View::Main(cart)) if is_iram(cart, address) => {
            Some(watch.and(Watch::iram()))
        }
        (Area::Special, View::Main(_)) => Some(watch.and(Watch::register(address)?)),
    })
}

/// Whether an address is in the memory inside an SA-1.
const fn is_iram(cart: &Cart, address: u32) -> bool {
    let is_there = address & 0x40_0000 == 0 && matches!(address & 0xffff, 0x3000..=0x37ff);
    is_there && matches!(cart.chip, Chip::Sa1(_))
}

/// The addresses of all bytes that an instruction reads or writes, if they are always the same.
fn fixed(at: Key, instr: &Instr) -> Option<impl Iterator<Item = u32>> {
    if !matches!(instr.mode, Operand::Dp | Operand::Abs | Operand::Long) {
        return None;
    }
    let first = fixed_address(at.mode(), instr)?;
    let stays = instr.mode.is_direct();
    Some((0..=u32::from(instr.wide)).map(move |offset| step_on(first, offset, stays)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recomp::key::Mode;
    use crate::recomp::program::Ram;

    /// What the program at `$8000` is taken for.
    fn wait(program: &[u8]) -> Option<Wait> {
        wait_with(program, flag::M | flag::X)
    }

    /// The same with these registers of 8 bits.
    fn wait_with(program: &[u8], narrow: u8) -> Option<Wait> {
        let mut rom = vec![0; 0x8000];
        rom[..program.len()].copy_from_slice(program);
        let cart = Cart::new(&rom).ok()?;
        let mode = Mode(0).with_status(narrow, true);
        let program = Program {
            view: View::Main(&cart),
            ram: Ram::Runs(&[]),
        };
        Wait::find(&program, Key::new(0, 0x8000, mode))
    }

    #[test]
    fn a_loop_that_reads_and_goes_back_waits() {
        let wait = |program: &[u8]| wait(program).map(|found| (found.last, found.watch));
        let (none, blanking) = (Watch::default(), Watch::register(0x4212).unwrap());
        // LDA $4212, BPL to the start
        let program = [0xad, 0x12, 0x42, 0x10, 0xfb];
        assert_eq!(wait(&program), Some((0x8003, blanking)));
        // LDA $10, BEQ to the start
        assert_eq!(wait(&[0xa5, 0x10, 0xf0, 0xfc]), Some((0x8002, none)));
        // WAI, BRA to the start
        assert_eq!(wait(&[0xcb, 0x80, 0xfd]), Some((0x8001, none)));
        // SEP #$20, LDA $2143, STA $10, LDA $2143, CMP $10, BNE to the start, LDA #0, CMP $2143, BNE to the start
        let mut twice = [
            0xe2, 0x20, 0xad, 0x43, 0x21, 0x85, 0x10, 0xad, 0x43, 0x21, 0xc5, 0x10, 0xd0, 0xf2,
            0xa9, 0, 0xcd, 0x43, 0x21, 0xd0, 0xeb,
        ];
        let port = Watch::register(0x2143).unwrap();
        assert_eq!(wait(&twice), Some((0x8013, port)));
        // With 16 bits at first, the next pass is not the same.
        assert_eq!(wait_with(&twice, 0), None);
        // REP #$20, and SEP #$24: the next pass is not the same.
        twice[0] = 0xc2;
        assert_eq!(wait(&twice), None);
        twice[..2].copy_from_slice(&[0xe2, 0x24]);
        assert_eq!(wait(&twice), None);
    }

    #[test]
    fn it_is_known_which_bits_of_the_blanks_a_loop_asks_for() {
        let asked = |program: &[u8]| wait(program).unwrap().asked;
        let blank = Some(Asked::These(0x80));
        // LDA $4212 and BPL, BMI, BNE to the start
        assert_eq!(asked(&[0xad, 0x12, 0x42, 0x10, 0xfb]), blank);
        assert_eq!(asked(&[0xad, 0x12, 0x42, 0x30, 0xfb]), blank);
        assert_eq!(asked(&[0xad, 0x12, 0x42, 0xd0, 0xfb]), None);
        // BIT $4212 and BPL, BEQ, BVC to the start
        assert_eq!(asked(&[0x2c, 0x12, 0x42, 0x10, 0xfb]), blank);
        assert_eq!(asked(&[0x2c, 0x12, 0x42, 0xf0, 0xfb]), Some(Asked::OfA));
        assert_eq!(asked(&[0x2c, 0x12, 0x42, 0x50, 0xfb]), None);
        // LDA $4212, AND #$40 or ORA #$40, BEQ to the start
        let masked = asked(&[0xad, 0x12, 0x42, 0x29, 0x40, 0xf0, 0xf9]);
        assert_eq!(masked, Some(Asked::These(0x40)));
        assert_eq!(asked(&[0xad, 0x12, 0x42, 0x09, 0x40, 0xf0, 0xf9]), None);
        // LDA $4212, LDA $10, BPL to the start
        assert_eq!(asked(&[0xad, 0x12, 0x42, 0xa5, 0x10, 0x10, 0xf9]), None);
        // LDA $2140, BPL to the start
        assert_eq!(asked(&[0xad, 0x40, 0x21, 0x10, 0xfb]), None);
    }

    #[test]
    fn a_loop_may_ask_for_a_port_of_the_sound_unit() {
        let times = |program: &[u8]| wait(program)?.port.map(|pass| (pass.clocks, pass.after[0]));
        // CMP $2140, BNE to the start: 3 bytes and the port, 2 bytes and a cycle for the jump
        assert_eq!(times(&[0xcd, 0x40, 0x21, 0xd0, 0xfb]), Some((52, 22)));
        // LDA $2140, CMP #$CC, BNE
        let compared = [0xad, 0x40, 0x21, 0xc9, 0xcc, 0xd0, 0xf9];
        assert_eq!(times(&compared), Some((68, 38)));
        // LDA $2140, CMP $10, BNE
        let compared = [0xad, 0x40, 0x21, 0xc5, 0x10, 0xd0, 0xf9];
        assert_eq!(times(&compared), Some((76, 46)));
        // CMP $2140, AND #1, BNE: the next pass compares something else.
        assert_eq!(times(&[0xcd, 0x40, 0x21, 0x29, 1, 0xd0, 0xf9]), None);
        // STA $2141, CMP $2141, BNE
        let sent = [0x8d, 0x41, 0x21, 0xcd, 0x41, 0x21, 0xd0, 0xf8];
        assert_eq!(times(&sent), Some((82, 22)));
        assert_eq!(wait(&sent).unwrap().port.unwrap().after, [22, 52, 0]);
        // STA $2141, LDA $2141, BNE: the next pass sends something else.
        assert_eq!(
            times(&[0x8d, 0x41, 0x21, 0xad, 0x41, 0x21, 0xd0, 0xf8]),
            None
        );
        // STA $2181, CMP $2141, BNE
        assert_eq!(
            times(&[0x8d, 0x81, 0x21, 0xcd, 0x41, 0x21, 0xd0, 0xf8]),
            None
        );
        // STX $2140, CPX $2140, BNE, with 16 bits
        let wide = wait_with(&[0x8e, 0x40, 0x21, 0xec, 0x40, 0x21, 0xd0, 0xf8], flag::M);
        assert_eq!(wide.unwrap().port.unwrap().after, [22, 58, 64]);
    }

    #[test]
    fn a_loop_may_ask_for_ports_more_than_once() {
        let port = |program: &[u8]| wait(program)?.port.map(|pass| (pass.clocks, pass.after));
        // LDA $2140, CMP $2141, BNE
        let two = [0xad, 0x40, 0x21, 0xcd, 0x41, 0x21, 0xd0, 0xf8];
        assert_eq!(port(&two), Some((82, [22, 52, 0])));
        // LDA $2140, BNE, LDA $2141, BNE: it most often waits at the first of them.
        let in_turn = [0xad, 0x40, 0x21, 0xd0, 0xfb, 0xad, 0x41, 0x21, 0xd0, 0xf6];
        assert_eq!(wait(&in_turn).unwrap().last, 0x8003);
        // CMP $2140, LDA $2141, BNE: the next pass compares something else.
        assert_eq!(
            port(&[0xcd, 0x40, 0x21, 0xad, 0x41, 0x21, 0xd0, 0xf8]),
            None
        );
        // LDA $2140, STA $10, CMP $10, BNE: it reads what it has just written.
        let kept = [0xad, 0x40, 0x21, 0x85, 0x10, 0xc5, 0x10, 0xd0, 0xf7];
        assert!(port(&kept).is_some());
        // LDA $2140, CMP $10, STA $10, BNE: the next pass compares with what this one wrote.
        assert_eq!(
            port(&[0xad, 0x40, 0x21, 0xc5, 0x10, 0x85, 0x10, 0xd0, 0xf7]),
            None
        );
        // LDA $2140, BNE over the next one, LDA $2141, BNE
        assert_eq!(
            port(&[0xad, 0x40, 0x21, 0xd0, 3, 0xad, 0x41, 0x21, 0xd0, 0xf6]),
            None
        );
        // LDA $2140, CMP $2141, CMP $2142, CMP $2143, BNE
        let four = [
            0xad, 0x40, 0x21, 0xcd, 0x41, 0x21, 0xcd, 0x42, 0x21, 0xcd, 0x43, 0x21, 0xd0, 0xf2,
        ];
        assert_eq!(port(&four), None);
    }

    #[test]
    fn a_loop_may_ask_for_a_line_of_the_picture() {
        // LDA $2137, LDA $213D, XBA, LDA $213D, XBA, CMP $1234, BNE to the start
        let program = [
            0xad, 0x37, 0x21, 0xad, 0x3d, 0x21, 0xeb, 0xad, 0x3d, 0x21, 0xeb, 0xcd, 0x34, 0x12,
            0xd0, 0xf0,
        ];
        let found = wait(&program).unwrap();
        assert_eq!(
            (found.last, found.asked),
            (0x800e, Some(Asked::LineAt(0x1234)))
        );
        // CMP #$34
        let mut other = program[..11].to_vec();
        other.extend([0xc9, 0x34, 0xd0, 0xf1]);
        assert_eq!(wait(&other).unwrap().asked, Some(Asked::Line(0x34)));
        let mut longer = vec![0xe2, 0x20];
        longer.extend(program);
        longer[17] = 0xee;
        assert_eq!(wait(&longer).unwrap().last, 0x8010);
        longer[1] = 0x28;
        assert_eq!(wait(&longer), None, "it also sets D");
        // The dot instead of the line, no XBA, BEQ, a register to compare with, and to somewhere else.
        for (place, byte) in [
            (4, 0x3c),
            (6, 0xea),
            (10, 0xea),
            (14, 0xf0),
            (13, 0x21),
            (15, 0xef),
        ] {
            let mut other = program;
            other[place] = byte;
            assert_eq!(wait(&other), None, "{byte:x} at {place}");
        }
    }

    #[test]
    fn a_loop_may_ask_whether_the_super_fx_runs() {
        let mut rom = vec![0xff; 0x8000];
        rom[0x7fc0..0x7fe0].fill(b' ');
        rom[0x7fd5..0x7fe0].copy_from_slice(&[0x20, 0x15, 5, 0, 1, 0x33, 0, 0xff, 0xff, 0, 0]);
        // LDA $3030, AND #$20, BNE to the start
        rom[..7].copy_from_slice(&[0xad, 0x30, 0x30, 0x29, 0x20, 0xd0, 0xf9]);
        // The same with AND #$21, and with BIT and a wide A.
        rom[0x10..0x17].copy_from_slice(&[0xad, 0x30, 0x30, 0x29, 0x21, 0xd0, 0xf9]);
        rom[0x20..0x25].copy_from_slice(&[0x2c, 0x30, 0x30, 0xd0, 0xfb]);
        let cart = Cart::new(&rom).unwrap();
        let program = Program {
            view: View::Main(&cart),
            ram: Ram::Runs(&[]),
        };
        let watch = |pc, narrow| {
            let mode = Mode(0).with_status(flag::M, narrow);
            Wait::find(&program, Key::new(0, pc, mode)).map(|wait| wait.watch)
        };
        assert_eq!(watch(0x8000, true), Some(Watch::chip()));
        assert_eq!(watch(0x8010, true), None);
        assert_eq!(watch(0x8020, false), Some(Watch::chip()));
        assert_eq!(watch(0x8020, true), None, "V shows another bit");
    }

    #[test]
    fn a_loop_may_read_the_memory_of_an_sa1() {
        let mut rom = vec![0xff; 0x8000];
        rom[0x7fc0..0x7fe0].fill(b' ');
        rom[0x7fd5..0x7fe0].copy_from_slice(&[0x23, 0x35, 5, 0, 1, 0x33, 0, 0xff, 0xff, 0, 0]);
        // LDA $3010, BEQ to the start. The same with a register of the chip.
        rom[..5].copy_from_slice(&[0xad, 0x10, 0x30, 0xf0, 0xfb]);
        rom[0x10..0x15].copy_from_slice(&[0xad, 0x00, 0x23, 0xf0, 0xfb]);
        let cart = Cart::new(&rom).unwrap();
        assert!(matches!(cart.chip, Chip::Sa1(_)));
        let program = Program {
            view: View::Main(&cart),
            ram: Ram::Runs(&[]),
        };
        let watch = |pc| {
            let mode = Mode(0).with_status(flag::M, true);
            Wait::find(&program, Key::new(0, pc, mode)).map(|wait| wait.watch)
        };
        assert_eq!(watch(0x8000), Some(Watch::iram()));
        assert_eq!(watch(0x8010), None);
    }

    #[test]
    fn a_loop_in_work_ram_is_found_again_only_if_it_is_the_same() {
        let cart = Cart::new(&vec![0; 0x8000]).unwrap();
        let mut wram = vec![0; 0x2_0000];
        // LDA $4212, BPL to the start
        wram[0x1000..0x1005].copy_from_slice(&[0xad, 0x12, 0x42, 0x10, 0xfb]);
        let mode = Mode(0).with_status(flag::M, true);
        let key = Key::new(0x7e, 0x1000, mode);
        let mut known = Known::default();
        let mut find_at = |wram: &[u8], key| {
            let ram = Ram::Whole(wram);
            let program = Program {
                view: View::Main(&cart),
                ram,
            };
            known.find(&program, wram, key).map(|wait| wait.watch)
        };
        let wide = Key::new(0x7e, 0x1000, Mode(0));
        assert!(find_at(&wram, key).is_some());
        assert_eq!(find_at(&wram, wide), None, "it reads $4213 too");
        let mut find = |wram: &[u8]| find_at(wram, key);
        let [blanking, port] = [0x4212, 0x2140].map(Watch::register);
        assert_eq!([find(&wram), find(&wram)], [blanking; 2]);
        wram[0x1001..0x1003].copy_from_slice(&[0x40, 0x21]);
        assert_eq!(find(&wram), port);
        // It jumps to somewhere else.
        wram[0x1004] = 0xfa;
        assert_eq!(find(&wram), None);
    }

    #[test]
    fn a_loop_may_write_if_the_machine_knows_where() {
        // LDA $2140, STA $1234, BNE to the start
        let program = [0xad, 0x40, 0x21, 0x8d, 0x34, 0x12, 0xd0, 0xf8];
        let written = wait(&program).map(|found| found.written);
        assert_eq!(written, Some([Some(0x1234), None, None, None]));
    }

    #[test]
    fn a_loop_that_counts_or_uses_other_registers_does_not_wait() {
        // DEX, BNE to the start
        assert_eq!(wait(&[0xca, 0xd0, 0xfd]), None);
        // LDA $2137, BPL to the start
        assert_eq!(wait(&[0xad, 0x37, 0x21, 0x10, 0xfb]), None);
        // STA $2118, BRA to the start
        assert_eq!(wait(&[0x8d, 0x18, 0x21, 0x80, 0xfb]), None);
    }
}
