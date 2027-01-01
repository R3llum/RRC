//! Compiled code of the SPC700. Section 7.2 of DESIGN.md.
//!
//! The code is in RAM, so another program can take its place at any time. A region is compared with
//! memory when the SPC700 gets there for the first time, and after a write to its bytes. In
//! between it only takes a look in a table, with an entry for every address.

mod alu;
mod emit;
mod graph;
mod late;
mod memory;

use super::boot;
use super::memory::{Frame, Memory, Shared};
use crate::bits::low_word;
use crate::cache::exec::Arena;
use crate::recomp::Piece;
use crate::recomp::backend::Backend;
use crate::recomp::key::Key;
use crate::recomp::misses::{MOST_VERSIONS, Miss};
use crate::recomp::program::{Ram, Run};
use crate::recomp::stubs;
use cranelift_codegen::ir::types;
use graph::Region;
use std::collections::HashMap;
use std::mem::offset_of;
use std::sync::Arc;

/// Every address, for both places of the direct page.
const PLACES: usize = 0x2_0000;

/// Why compiled code stopped. It is above the place in the status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stop {
    /// The time is up, or nearly.
    Time,
    /// It jumped back with the same registers as the last time, in what may be a waiting loop.
    Back,
    /// The interpreter has to run the next instruction.
    Cannot,
    /// The next region is not in the table, or a write to a register changed something.
    Missing,
}

/// One program that was seen at a place.
struct Version {
    runs: Vec<Run>,
    /// Where its code is in the arena. `None` when nobody has compiled it.
    code: Option<usize>,
}

pub struct Recompiler {
    arena: Arena,
    enter: usize,
    /// The address of the code for each place, or 0.
    table: Box<[u64]>,
    versions: HashMap<Key, Vec<Version>>,
    /// The entries of the table that are not 0, with the bytes that the code was made from.
    active: Vec<(usize, Vec<Run>)>,
    /// Places without code that nobody has taken yet.
    misses: Vec<Miss>,
    /// The boot program.
    boot: Run,
}

/// Compiles the region at an entry point.
#[must_use]
pub fn translate(backend: &Backend, entry: Miss) -> Piece {
    let region = Region::find(Ram::Runs(&entry.runs), entry.key);
    let code =
        (!region.is_empty()).then(|| backend.compile(emit::build(&region, backend.config())));
    Piece {
        entry,
        code: code.flatten().map(Arc::new),
        doors: Vec::new(),
        waits: Vec::new(),
        leads: Vec::new(),
    }
}

/// The number of a place in the table.
fn number_of(key: Key) -> u32 {
    u32::from(key.pc()) | u32::from(key.bank() & 1) << 16
}

fn index_of(key: Key) -> usize {
    number_of(key) as usize
}

impl Recompiler {
    /// # Errors
    /// When this system cannot run compiled code.
    pub fn new(backend: &Backend) -> Result<Self, String> {
        let enter = stubs::enter(backend.config(), fields(), false);
        let enter = backend.compile(enter).ok_or("the shared code is wrong")?;
        let mut arena = Arena::new()?;
        let mut place = None;
        arena.change(|writer| place = writer.add(&enter.bytes))?;
        Ok(Self {
            arena,
            enter: place.ok_or("no memory for compiled code")?,
            table: vec![0; PLACES].into_boxed_slice(),
            versions: HashMap::new(),
            active: Vec::new(),
            misses: Vec::new(),
            boot: Run {
                start: boot::START.into(),
                bytes: boot::PROGRAM.to_vec(),
            },
        })
    }

    /// Adds compiled regions.
    ///
    /// # Errors
    /// When the system stops allowing executable memory.
    pub fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str> {
        let Self {
            arena, versions, ..
        } = self;
        arena.change(|writer| {
            for piece in pieces {
                let versions = versions.entry(piece.entry.key).or_default();
                let runs = &piece.entry.runs;
                let known = versions.iter().position(|version| version.runs == *runs);
                let code = piece.code.as_ref();
                let code = code.and_then(|code| writer.add(&code.bytes));
                match known {
                    Some(known) => versions[known].code = code,
                    None => versions.push(Version {
                        runs: runs.clone(),
                        code,
                    }),
                }
            }
        })
    }

    pub fn take_misses(&mut self) -> Vec<Miss> {
        std::mem::take(&mut self.misses)
    }

    /// To be called before code runs on a thread that did not add it.
    pub fn look_again(&self) {
        self.arena.look_again();
    }

    /// The code for a place, if it is certain that it fits.
    #[inline]
    pub fn find(&self, key: Key) -> Option<u64> {
        let code = self.table[index_of(key)];
        (code != 0).then_some(code)
    }

    /// The SPC700 got to a place that is not in the table. Looks for the code that fits, or notes
    /// that there is none.
    #[cold]
    pub fn arrive(&mut self, key: Key, memory: &mut Memory) {
        // The boot program reads nothing where it is itself. Other code might, and expects RAM there.
        if memory.boot_visible && key.pc() < boot::START {
            return;
        }
        let ram = if memory.boot_visible {
            Ram::Runs(std::slice::from_ref(&self.boot))
        } else {
            Ram::Whole(&memory.shared.ram)
        };
        let versions = self.versions.entry(key).or_default();
        let is_there = |version: &&Version| version.runs.iter().all(|run| ram.has(run));
        if let Some(version) = versions.iter().find(is_there) {
            let Some(code) = version.code else {
                return;
            };
            let runs = version.runs.clone();
            for run in &runs {
                memory.mark_code(run.start, run.bytes.len());
            }
            self.table[index_of(key)] = self.arena.address(code);
            self.active.push((index_of(key), runs));
            return;
        }
        if versions.len() >= MOST_VERSIONS {
            return;
        }
        let runs = Region::find(ram, key).runs;
        versions.push(Version {
            runs: runs.clone(),
            code: None,
        });
        if !runs.is_empty() {
            self.misses.push(Miss { key, runs });
        }
    }

    /// A byte of memory changed. Code that was made from it is not certain any more.
    pub fn change(&mut self, address: u16, memory: &mut Memory) {
        let Self { active, table, .. } = self;
        let before = active.len();
        active.retain(|(index, runs)| {
            let is_hit = runs.iter().any(|run| run.get(address.into()).is_some());
            if is_hit {
                table[*index] = 0;
            }
            !is_hit
        });
        if active.len() == before {
            // The code is gone since an earlier write. Without this, each further write would search.
            memory.unmark_code(address);
        }
    }

    /// All of memory changed.
    pub fn forget(&mut self, memory: &mut Memory) {
        for (index, _) in self.active.drain(..) {
            self.table[index] = 0;
        }
        memory.forget_code();
    }

    /// Runs compiled code until `memory.stop`, or until it stops by itself. The registers go in and
    /// out through the frame.
    #[allow(unsafe_code, reason = "the only way into compiled code")]
    pub fn run(&self, memory: &mut Memory, code: u64) {
        let pointer = &raw mut *memory;
        let frame = &mut memory.shared.frame;
        frame.table = self.table.as_ptr().expose_provenance() as u64;
        frame.memory = pointer.expose_provenance() as u64;
        let shared = (&raw mut *memory.shared).cast::<u8>();
        // SAFETY: `code` comes from `find`, `enter` was set when `self` was made, and the base is
        // inside a whole `Shared`. Nothing here uses the memory until the call returns.
        unsafe {
            let base = shared.add(offset_of!(Shared, ram));
            self.arena.run(self.enter, base, code);
        };
    }
}

/// Where a field of `Shared` is, from the base register.
const fn in_shared(field: usize) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "the block is small"
    )]
    let offset = field as i32 - offset_of!(Shared, ram) as i32;
    offset
}

/// Where a field of the frame is, from the base register.
pub(super) const fn in_frame(field: usize) -> i32 {
    in_shared(offset_of!(Shared, frame) + field)
}

/// The registers in the order in which regions pass them on.
const fn fields() -> [(types::Type, i32); 6] {
    [
        (types::I32, in_frame(offset_of!(Frame, left))),
        (types::I32, in_frame(offset_of!(Frame, a))),
        (types::I32, in_frame(offset_of!(Frame, x))),
        (types::I32, in_frame(offset_of!(Frame, y))),
        (types::I32, in_frame(offset_of!(Frame, s))),
        (types::I64, in_frame(offset_of!(Frame, status))),
    ]
}

/// The status that regions pass on. The last result is in bits 0 to 15: Z is set when its lower
/// byte is 0, N when bit 7 or 15 is 1. The flags C, V and H follow, and the place is in the upper half.
pub mod status {
    use super::super::decode::flag;
    use super::super::spc::Spc;
    use super::{Frame, Key, Stop, low_word};
    use crate::bits::low_byte;

    pub const CARRY: u32 = 16;
    pub const OVERFLOW: u32 = 17;
    pub const HALF: u32 = 18;
    /// Where the place is in the status: the address, the direct page, and why the code stopped.
    pub const PLACE: u32 = 32;
    pub const STOP: u32 = 24;
    /// The flags that the frame keeps.
    pub const KEPT: u8 = flag::I | flag::B;

    impl Spc {
        /// Hands the registers to compiled code.
        pub fn enter(&self, frame: &mut Frame) {
            let bit = |flag: u8, place: u32| u64::from(self.p & flag != 0) << place;
            frame.a = self.a.into();
            frame.x = self.x.into();
            frame.y = self.y.into();
            frame.s = self.s.into();
            frame.kept = (self.p & KEPT).into();
            frame.status = u64::from(self.p & flag::Z == 0)
                | bit(flag::N, 15)
                | bit(flag::C, CARRY)
                | bit(flag::V, OVERFLOW)
                | bit(flag::H, HALF);
        }

        /// Takes the registers back.
        pub fn leave(&mut self, frame: &Frame) {
            let status = frame.status;
            let [.., low, high, page, _] = status.to_le_bytes();
            let bit = |flag: u8, on: bool| if on { flag } else { 0 };
            let has = |place: u32| status >> place & 1 != 0;
            self.a = low_byte(low_word(frame.a));
            self.x = low_byte(low_word(frame.x));
            self.y = low_byte(low_word(frame.y));
            self.s = low_byte(low_word(frame.s));
            self.pc = u16::from_le_bytes([low, high]);
            self.p = self.p & KEPT
                | bit(flag::Z, status & 0xff == 0)
                | bit(flag::N, has(7) || has(15))
                | bit(flag::C, has(CARRY))
                | bit(flag::V, has(OVERFLOW))
                | bit(flag::H, has(HALF))
                | bit(flag::P, page != 0);
        }
    }

    impl Frame {
        /// Where compiled code stopped, and why.
        #[inline]
        pub const fn stopped(&self) -> (Key, Stop) {
            let [.., low, high, page, stop] = self.status.to_le_bytes();
            let key = Key::of_sound(u16::from_le_bytes([low, high]), page != 0);
            let stop = match stop {
                0 => Stop::Time,
                1 => Stop::Back,
                3 => Stop::Missing,
                _ => Stop::Cannot,
            };
            (key, stop)
        }
    }
}
