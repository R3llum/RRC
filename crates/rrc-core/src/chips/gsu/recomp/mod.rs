//! Compiled code of the Super FX. Section 7.3 of DESIGN.md.
//!
//! Only programs in the ROM are compiled, as no game is known to run others. Regions pass the time on in
//! registers, and leave R0 to R14 in the chip.

mod alu;
mod clear;
mod emit;
mod fill;
mod graph;
mod memory;
mod setup;

use super::memory::{read, rom_offset};
use super::{Frame, Gsu, HAS_RAM, HAS_ROM, calls, status};
use crate::bits::low_word;
use crate::cart::{Cart, mirror};
use crate::chips::Memories;
use crate::chips::compiled::ChipCode;
use crate::recomp::backend::Backend;
use crate::recomp::key::{BySpread, KEY_SHIFT, Key, low_long};
use crate::recomp::misses::Miss;
use crate::recomp::stubs::Places;
use crate::recomp::{self, Piece};
use cranelift_codegen::ir::types;
use graph::{Prefix, Region};
use setup::Setup;
use std::collections::HashSet;
use std::mem::offset_of;
use std::sync::Arc;

/// Where C and V are in the status that regions pass on. The place is above `KEY_SHIFT`.
const CARRY: u32 = 0;
const OVERFLOW: u32 = 1;

/// A bank of the RAM.
const BANK: usize = 0x1_0000;

/// All compiled code of the chip.
pub struct Code {
    regions: recomp::Recompiler,
    /// Places that were reached without code, or that got some.
    known: HashSet<Key, BySpread>,
    /// Those that nobody has taken yet.
    misses: Vec<Miss>,
    /// The address of each bank of the ROM, 0 for what is not there.
    rom_starts: Vec<u64>,
}

/// Compiles the region at an entry point.
#[must_use]
pub fn translate(backend: &Backend, cart: &Cart, entry: Miss) -> Piece {
    let region = Region::find(cart.rom.bytes(), entry.key);
    let ram_mask = u32::try_from(cart.sram.len() - 1).unwrap_or_default();
    let is_possible = !region.is_empty() && fits(cart);
    let code = is_possible
        .then(|| backend.compile(emit::build(&region, ram_mask, backend.config())))
        .flatten();
    let doors = code.as_ref().map(|_| region.doors());
    Piece {
        doors: doors.unwrap_or_default(),
        entry,
        code: code.map(Arc::new),
        waits: Vec::new(),
        leads: region.leads(),
    }
}

/// Where else the program can begin in the region at an entry point.
#[must_use]
pub fn doors(cart: &Cart, entry: &Miss) -> Vec<(Key, u16)> {
    Region::find(cart.rom.bytes(), entry.key).doors()
}

/// Compiled code takes every bank of the ROM as one piece of memory.
fn fits(cart: &Cart) -> bool {
    cart.rom.len().is_multiple_of(BANK) && cart.sram.len().is_power_of_two()
}

/// Where a field of the chip is, from the base register.
const fn in_chip(field: usize) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "the chip is small"
    )]
    let offset = field as i32;
    offset
}

const fn in_frame(field: usize) -> i32 {
    in_chip(offset_of!(Gsu, frame) + field)
}

const fn places() -> Places {
    Places {
        fields: [
            (types::I32, in_frame(offset_of!(Frame, left))),
            (types::I32, in_frame(offset_of!(Frame, rom_left))),
            (types::I32, in_frame(offset_of!(Frame, ram_left))),
            (types::I32, in_frame(offset_of!(Frame, sign))),
            (types::I32, in_frame(offset_of!(Frame, zero))),
            (types::I64, in_frame(offset_of!(Frame, status))),
        ],
        table: in_frame(offset_of!(Frame, table)),
        ahead: None,
    }
}

impl ChipCode for Code {
    fn new() -> Result<Self, String> {
        Ok(Self {
            regions: recomp::Recompiler::new(places())?,
            known: HashSet::default(),
            misses: Vec::new(),
            rom_starts: Vec::new(),
        })
    }

    fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str> {
        self.known
            .extend(pieces.iter().map(|piece| piece.entry.key));
        self.regions.add(pieces)
    }

    fn take_misses(&mut self) -> Vec<Miss> {
        std::mem::take(&mut self.misses)
    }
}

impl Code {
    /// Notes where the banks are, if it is not known yet.
    fn find_banks(&mut self, rom: &[u8]) {
        if self.rom_starts.first() == Some(&address(rom.as_ptr())) {
            return;
        }
        let start = |bank| {
            let offset = rom_offset(bank, 0)?;
            Some(address(rom[mirror(offset, rom.len())..].as_ptr()))
        };
        self.rom_starts = (0..0x80).map(|bank| start(bank).unwrap_or(0)).collect();
    }

    /// The code for a place. Notes it when there is none.
    fn find(&mut self, key: Key) -> Option<u64> {
        let code = self.regions.find(key);
        if code.is_none() && self.known.insert(key) {
            self.misses.push(Miss {
                key,
                runs: Vec::new(),
            });
        }
        code
    }
}

/// The clocks from `from` to `to`, or the most that fits.
fn between(from: u64, to: u64) -> i32 {
    let clocks = to.cast_signed().wrapping_sub(from.cast_signed());
    i32::try_from(clocks).unwrap_or(if clocks < 0 { i32::MIN } else { i32::MAX })
}

impl Gsu {
    /// At a boundary: runs compiled code until `time`, or until the interpreter has to go on. False
    /// when there is none.
    pub(super) fn run_compiled(&mut self, time: u64, memories: &mut Memories<'_>) -> bool {
        // The code is taken out, so that the chip can be changed while it runs.
        let Some(mut code) = self.code.take() else {
            return false;
        };
        let start = self
            .place_of_code(memories)
            .and_then(|place| code.find(place));
        if let Some(start) = start {
            code.find_banks(memories.rom.bytes());
            self.enter(time, &code, memories);
            self.start(&code, start);
            self.leave(time, memories);
        }
        self.code = Some(code);
        start.is_some()
    }

    /// Where the program is, if it can be compiled.
    fn place_of_code(&self, memories: &Memories<'_>) -> Option<Key> {
        const BOTH: u8 = HAS_ROM | HAS_RAM;
        let has_place = rom_offset(self.program_bank.into(), 0).is_some()
            && rom_offset(self.rom_bank.into(), 0).is_some();
        let has_memories = self.screen_mode & BOTH == BOTH && has_place;
        let is_in_rom =
            !self.injected && !self.jumped && self.is_where_code_begins(memories.rom.bytes());
        let before = self.r[15].wrapping_sub(1);
        (has_memories && is_in_rom)
            .then(|| Setup::now(self).key(self.program_bank, before, Prefix::now(self)))
            .flatten()
    }

    #[allow(unsafe_code, reason = "a way into compiled code")]
    fn start(&mut self, code: &Code, start: u64) {
        let base = (&raw mut *self).cast::<u8>();
        // SAFETY: `start` comes from `find`, and `enter` has filled the frame. The regions were made for
        // offsets from the chip, which nothing else uses until the call returns.
        unsafe { code.regions.start(base, start) };
    }

    /// Hands the registers to compiled code.
    fn enter(&mut self, time: u64, code: &Code, memories: &mut Memories<'_>) {
        let ram_start = self.ram_start(memories);
        let bit = |on: bool, place: u32| u64::from(on) << place;
        // The place of the code says it.
        self.set_prefix(Prefix::default());
        self.frame = Frame {
            left: between(self.now, time),
            rom_left: between(self.rom_ready, time),
            ram_left: between(self.ram_ready, time),
            sign: if self.has(status::S) { 0x8000 } else { 0 },
            zero: (!self.has(status::Z)).into(),
            prefix: 0,
            status: bit(self.has(status::CARRY), CARRY) | bit(self.has(status::OVERFLOW), OVERFLOW),
            table: code.regions.table(),
            rom_start: code.rom_starts[usize::from(self.rom_bank)],
            rom_mask: if self.rom_bank < 0x40 { 0x7fff } else { 0xffff },
            ram_start: address(memories.battery.bytes_mut()[ram_start..].as_mut_ptr()),
            memories: (&raw mut *memories).expose_provenance() as u64,
            copy_line: calls::copy_line as *const () as u64,
            start_row: calls::start_row as *const () as u64,
            read_pixel: calls::read_pixel as *const () as u64,
            fill_words: calls::fill_words as *const () as u64,
            rom_starts: code.rom_starts.as_ptr().expose_provenance() as u64,
            all_ram: address(memories.battery.bytes_mut().as_mut_ptr()),
        };
    }

    /// Where the bank of the RAM that is in use begins.
    pub(super) fn ram_start(&self, memories: &Memories<'_>) -> usize {
        usize::from(self.ram_bank) * BANK % memories.battery.len()
    }

    /// Takes the registers back.
    fn leave(&mut self, time: u64, memories: &Memories<'_>) {
        let frame = &self.frame;
        let back = |left: i32| time.wrapping_add_signed(-i64::from(left));
        let key = Key(frame.status >> KEY_SHIFT);
        let flags = low_long(frame.status);
        let (sign, zero) = (frame.sign & 0x8000 != 0, frame.zero == 0);
        self.now = back(frame.left);
        // What was too long ago to count was not changed either.
        if frame.rom_left != i32::MAX {
            self.rom_ready = back(frame.rom_left);
        }
        if frame.ram_left != i32::MAX {
            self.ram_ready = back(frame.ram_left);
        }
        // Compiled code puts it in the chip where it knows it. At a place that has no code it is in the key.
        let prefix = Setup::prefix(key);
        if prefix != Prefix::default() {
            self.set_prefix(prefix);
        }
        self.status |= self.frame.prefix;
        self.put(status::S, sign);
        self.put(status::Z, zero);
        self.put(status::CARRY, flags >> CARRY & 1 != 0);
        self.put(status::OVERFLOW, flags >> OVERFLOW & 1 != 0);
        self.next_op = read(memories, self.program_bank, key.pc());
        self.r[15] = low_word(u32::from(key.pc()) + 1);
    }
}

fn address(place: *const u8) -> u64 {
    place.expose_provenance() as u64
}
