//! Finds the regions of Super FX code: everything that can be reached from an entry point through
//! branches and jumps to known addresses.
//!
//! The byte after a branch or a jump is fetched before it jumps, and runs in any case. So both belong
//! together here, and a node ends after them.

use super::super::status::{ALT1, ALT2, WITH};
use super::super::{Gsu, LONGEST_BLOCK, STOP, memory::rom_offset};
use super::setup::Setup;
use crate::bits::{low_byte, sign_extend, word};
use crate::cart::mirror;
use crate::recomp::key::Key;
use std::collections::HashMap;

/// A region ends at this many instructions.
const LARGEST_REGION: usize = 512;
/// How far before a `LOOP` its start may be.
const LONGEST_LOOP: u16 = 512;

/// In the set of what a region changes, after the 15 registers.
pub mod changed {
    pub const LAST_RAM: u32 = 15;
    pub const ROM_DATA: u32 = 16;
    pub const COLOR: u32 = 17;
    pub const CACHED: u32 = 18;
}

/// What `FROM`, `TO`, `WITH` and `ALT` said about the next instruction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Prefix {
    pub from: u8,
    pub to: u8,
    /// The bits of the status.
    pub flags: u16,
}

impl Prefix {
    /// What the chip has seen so far.
    pub const fn now(chip: &Gsu) -> Self {
        Self {
            from: chip.from,
            to: chip.to,
            flags: chip.status & (WITH | ALT1 | ALT2),
        }
    }

    pub const fn has(self, flag: u16) -> bool {
        self.flags & flag != 0
    }

    /// The prefixes for the instruction after this one.
    fn after(self, op: u8) -> Self {
        let n = op & 0x0f;
        match op {
            0x05..=0x0f => self,
            0x10..=0x1f if !self.has(WITH) => Self { to: n, ..self },
            0xb0..=0xbf if !self.has(WITH) => Self { from: n, ..self },
            0x20..=0x2f => Self {
                from: n,
                to: n,
                flags: self.flags | WITH,
            },
            0x3d..=0x3f => Self {
                flags: self.flags & !WITH | u16::from(op & 3) << 8,
                ..self
            },
            _ => Self::default(),
        }
    }
}

/// Where the program is: the opcode that runs next, and what decides its meaning and its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub pc: u16,
    /// Where the cache begins.
    pub base: u16,
    pub prefix: Prefix,
}

#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub place: Place,
    pub op: u8,
    pub operand: u16,
    /// Bytes, with the opcode.
    pub length: u16,
}

/// Where an instruction goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    On,
    /// It may jump there, or go on.
    Branch(u16),
    /// `LOOP`: to R13, which is probably this.
    Loop(Option<u16>),
    Jump(u16),
    /// Only known when it runs.
    Dynamic,
    /// On, but the time is looked at after it: it changes where the ROM or the RAM is.
    Change,
    /// The interpreter runs it.
    Leave,
}

impl Step {
    /// R15 while it runs, if no jump came before it.
    pub const fn next_pc(&self) -> u16 {
        self.place.pc.wrapping_add(self.length)
    }

    /// The register that gets the result.
    pub const fn target(&self) -> Option<u8> {
        let prefix = self.place.prefix;
        let (n, to) = (self.op & 0x0f, Some(prefix.to));
        let alt = prefix.flags & (ALT1 | ALT2);
        match self.op {
            0x10..=0x1f if prefix.has(WITH) => Some(n),
            0xb0..=0xbf if prefix.has(WITH) => to,
            0xa0..=0xaf | 0xf0..=0xff if alt != ALT2 => Some(n),
            0x60..=0x6f if alt == ALT1 | ALT2 => None,
            0x4c if alt & ALT1 == 0 => Some(1),
            0x3c => Some(12),
            0x91..=0x94 => Some(11),
            0xd0..=0xde | 0xe0..=0xee => Some(n),
            0x03 | 0x04 | 0x40..=0x4d | 0x4f..=0x8f | 0x95..=0x97 | 0x9e..=0x9f => to,
            0xc0..=0xcf | 0xef => to,
            _ => None,
        }
    }

    /// The place after it, if it does not jump.
    pub fn after(&self) -> Place {
        Place {
            pc: self.next_pc(),
            base: self.base_after(self.next_pc()),
            prefix: self.place.prefix.after(self.op),
        }
    }

    fn flow(&self, code: &Code) -> Flow {
        let prefix = self.place.prefix;
        let short = sign_extend(low_byte(self.operand));
        match self.op {
            0x05 => Flow::Jump(self.next_pc().wrapping_add(short)),
            0x06..=0x0f => Flow::Branch(self.next_pc().wrapping_add(short)),
            0x3c => Flow::Loop(code.loop_start(self.place.pc)),
            STOP => Flow::Leave,
            0x98..=0x9d if prefix.has(ALT1) => Flow::Leave,
            0x98..=0x9d => Flow::Dynamic,
            0x4e if prefix.has(ALT1) => Flow::Leave,
            0xdf if prefix.has(ALT2) => Flow::Change,
            _ if self.target() != Some(15) => Flow::On,
            0xaf if prefix.flags & ALT1 == 0 => Flow::Jump(short),
            0xff if prefix.flags & ALT1 == 0 => Flow::Jump(self.operand),
            _ => Flow::Dynamic,
        }
    }

    /// What it changes outside of the flags, as bits.
    fn changes(&self) -> u32 {
        let prefix = self.place.prefix;
        let mut set = self.target().map_or(0, |n| 1 << n & 0x7fff);
        match self.op {
            // `LMULT`
            0x9f if prefix.has(ALT1) => set |= 1 << 4,
            0x4e | 0xdf => set |= 1 << changed::COLOR,
            0x30..=0x3b | 0x40..=0x4b => set |= 1 << changed::LAST_RAM,
            0xa0..=0xaf | 0xf0..=0xff if prefix.has(ALT1 | ALT2) => {
                set |= 1 << changed::LAST_RAM;
            }
            _ => {}
        }
        if set >> 14 & 1 != 0 {
            set |= 1 << changed::ROM_DATA;
        }
        set
    }

    /// The cache begins here once it has run. `pc` is R15 at that time.
    pub const fn base_after(&self, pc: u16) -> u16 {
        if self.op == 0x02 {
            pc & 0xfff0
        } else {
            self.place.base
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum End {
    Next(Place),
    /// The interpreter goes on after so many instructions.
    Leave(Place, u8),
    /// A branch or a jump, and the instruction behind it, first as it is without a jump. The other is the same
    /// at the place where the jump probably goes: its operand comes from there.
    Jump(Step, Flow, [Step; 2]),
}

#[derive(Debug)]
pub struct Node {
    pub place: Place,
    pub steps: Vec<Step>,
    pub end: End,
}

impl End {
    /// The places in the ROM where it goes on, as far as they are known.
    pub fn followers(&self) -> impl Iterator<Item = Place> {
        let places = match self {
            Self::Next(place) => [Some(*place), None],
            Self::Leave(..) => [None, None],
            Self::Jump(_, flow, [on, there]) => {
                let (on, there) = (on.after(), there.after());
                match flow {
                    Flow::Branch(_) | Flow::Loop(Some(_)) => [Some(there), Some(on)],
                    Flow::Loop(None) => [Some(on), None],
                    Flow::Jump(_) => [Some(there), None],
                    Flow::Dynamic | Flow::On | Flow::Change | Flow::Leave => [None, None],
                }
            }
        };
        places.into_iter().flatten()
    }
}

/// A bank of the ROM with a program in it.
pub struct Code<'a> {
    rom: &'a [u8],
    bank: u8,
}

impl<'a> Code<'a> {
    pub const fn new(rom: &'a [u8], bank: u8) -> Self {
        Self { rom, bank }
    }

    fn byte(&self, pc: u16) -> u8 {
        let offset = rom_offset(self.bank.into(), pc.into());
        offset.map_or(0, |offset| self.rom[mirror(offset, self.rom.len())])
    }

    fn step(&self, place: Place) -> Step {
        self.step_of(self.byte(place.pc), place)
    }

    /// The step for an opcode, with what stands behind `place`.
    fn step_of(&self, op: u8, place: Place) -> Step {
        let bytes = [1, 2].map(|more| self.byte(place.pc.wrapping_add(more)));
        let (length, operand) = match op {
            0x05..=0x0f | 0xa0..=0xaf => (2, bytes[0].into()),
            0xf0..=0xff => (3, word(bytes[0], bytes[1])),
            _ => (1, 0),
        };
        Step {
            place,
            op,
            operand,
            length,
        }
    }

    /// Where the loop that ends at `end` probably begins: after the nearest `MOVE R13,R15` before
    /// it, or where `IWT R13` says. Compiled code checks that R13 is this.
    fn loop_start(&self, end: u16) -> Option<u16> {
        (2..LONGEST_LOOP).find_map(|distance| {
            let at = end.wrapping_sub(distance);
            let [op, low, high] = [0, 1, 2].map(|more| self.byte(at.wrapping_add(more)));
            let target = match (op, low) {
                (0x2f, 0x1d) => at.wrapping_add(2),
                (0xfd, _) => word(low, high),
                _ => return None,
            };
            (end.wrapping_sub(target) < LONGEST_LOOP).then_some(target)
        })
    }

    /// The instruction behind a jump, if it can be compiled with it. See `End::Jump`.
    fn delay(&self, jump: &Step, flow: Flow) -> Option<[Step; 2]> {
        let on = self.step(Place {
            pc: jump.next_pc(),
            base: jump.place.base,
            prefix: jump.place.prefix.after(jump.op),
        });
        let (target, is_certain) = match flow {
            Flow::Branch(target) | Flow::Jump(target) => (Some(target), true),
            Flow::Loop(target) => (target, false),
            Flow::Dynamic | Flow::On | Flow::Change | Flow::Leave => (None, false),
        };
        let there = target.map_or(on, |target| {
            let pc = target.wrapping_sub(1);
            self.step_of(on.op, Place { pc, ..on.place })
        });
        // Its operand must be known, and where the cache begins after it.
        let is_simple = on.length == 1 && on.op != 0x02 && on.flow(self) == Flow::On;
        let is_possible =
            is_simple || is_certain && matches!(on.flow(self), Flow::On | Flow::Change);
        is_possible.then_some([on, there])
    }

    fn node(&self, start: Place) -> Node {
        let (mut place, mut steps) = (start, Vec::new());
        let end = loop {
            let step = self.step(place);
            let count = low_byte(u16::try_from(steps.len()).unwrap_or(u16::MAX));
            match step.flow(self) {
                Flow::On if count == LONGEST_BLOCK => break End::Next(place),
                Flow::On => {
                    steps.push(step);
                    place = step.after();
                }
                _ if count == LONGEST_BLOCK => break End::Next(place),
                Flow::Change => {
                    steps.push(step);
                    break End::Next(step.after());
                }
                // The boundary before it.
                Flow::Leave if step.op == STOP => break End::Leave(place, 0),
                Flow::Leave => break End::Leave(place, count),
                flow @ (Flow::Branch(_) | Flow::Loop(_) | Flow::Jump(_) | Flow::Dynamic) => {
                    break match self.delay(&step, flow) {
                        Some(delay) => End::Jump(step, flow, delay),
                        None => End::Leave(place, count),
                    };
                }
            }
        };
        Node {
            place: start,
            steps,
            end,
        }
    }
}

impl Node {
    /// The interpreter has to run the first instruction.
    fn is_empty(&self) -> bool {
        self.steps.is_empty() && matches!(self.end, End::Leave(..))
    }

    /// Where the routines return to that it calls: `LINK` puts that in R11.
    fn returns(&self) -> impl Iterator<Item = Place> {
        let links = self
            .all_steps()
            .filter(|step| matches!(step.op, 0x91..=0x94));
        links.map(|step| Place {
            pc: step.next_pc().wrapping_add(u16::from(step.op & 0x0f)),
            prefix: Prefix::default(),
            ..step.place
        })
    }

    /// All instructions, with those of the end.
    fn all_steps(&self) -> impl Iterator<Item = &Step> {
        let last = match &self.end {
            End::Jump(jump, _, [delay, _]) => [Some(jump), Some(delay)],
            End::Next(_) | End::Leave(..) => [None, None],
        };
        self.steps.iter().chain(last.into_iter().flatten())
    }
}

pub struct Region {
    pub setup: Setup,
    pub bank: u8,
    pub nodes: Vec<Node>,
    pub index: HashMap<Place, usize>,
    /// What any of it changes, see `changed`.
    pub changes: u32,
}

impl Region {
    pub fn find(rom: &[u8], key: Key) -> Self {
        let setup = Setup::of(key);
        let code = Code::new(rom, key.bank());
        let mut region = Self {
            setup,
            bank: key.bank(),
            nodes: Vec::new(),
            index: HashMap::new(),
            changes: 1 << changed::CACHED,
        };
        let mut work = vec![Place {
            pc: key.pc(),
            base: setup.base(),
            prefix: Setup::prefix(key),
        }];
        let mut length = 0;
        while let Some(place) = work.pop() {
            if length >= LARGEST_REGION || region.index.contains_key(&place) {
                continue;
            }
            let node = code.node(place);
            length += node.all_steps().count();
            region.changes |= node.all_steps().fold(0, |set, step| set | step.changes());
            work.extend(node.returns());
            work.extend(node.end.followers());
            region.index.insert(place, region.nodes.len());
            region.nodes.push(node);
        }
        region
    }

    /// The interpreter has to run the first instruction.
    pub fn is_empty(&self) -> bool {
        self.nodes[0].is_empty()
    }

    /// Its nodes but the first, with their numbers. A program can also begin there.
    pub fn doors(&self) -> Vec<(Key, u16)> {
        let nodes = (0..).zip(&self.nodes).skip(1);
        let nodes = nodes.filter(|(_, node)| !node.is_empty());
        nodes
            .filter_map(|(number, node)| Some((self.key(node.place)?, number)))
            .collect()
    }

    /// The key for a place, unless keys have no room for its prefix.
    pub fn key(&self, place: Place) -> Option<Key> {
        let setup = self.setup.with_base(place.base);
        setup.key(self.bank, place.pc, place.prefix)
    }

    /// The nodes where a routine that ends like this may return to, with their numbers.
    pub fn returns_like(&self, end: Place) -> Vec<(u16, usize)> {
        let places = self.nodes.iter().flat_map(Node::returns);
        let places = places.filter(|&place| {
            Place {
                pc: end.pc,
                ..place
            } == end
        });
        let mut nodes: Vec<_> = places
            .filter_map(|place| Some((place.pc, *self.index.get(&place)?)))
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }

    /// Where the program may go from here, and where the routines that it calls return to.
    pub fn leads(&self) -> Vec<Key> {
        let mut places: Vec<Place> = Vec::new();
        for node in &self.nodes {
            places.extend(node.end.followers());
            places.extend(node.returns());
        }
        places.retain(|place| !self.index.contains_key(place));
        let mut leads: Vec<Key> = places.iter().filter_map(|&at| self.key(at)).collect();
        leads.sort_unstable_by_key(|key| key.0);
        leads.dedup();
        leads
    }
}

impl Gsu {
    pub(super) const fn set_prefix(&mut self, prefix: Prefix) {
        (self.from, self.to) = (prefix.from, prefix.to);
        self.status = self.status & !(WITH | ALT1 | ALT2) | prefix.flags;
    }

    /// The code in the ROM is what runs next.
    pub(super) fn is_where_code_begins(&self, rom: &[u8]) -> bool {
        let before = self.r[15].wrapping_sub(1);
        Code::new(rom, self.program_bank).byte(before) == self.next_op
    }
}
