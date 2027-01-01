//! Compiled code of the SA-1. Section 7.3 of DESIGN.md.
//!
//! Its CPU is that of the console, so the recompiler of that one serves it too, with the addresses and the
//! speed of `recomp::view`.
#![allow(
    unsafe_code,
    reason = "a way into compiled code, section 9.2 of DESIGN.md"
)]

use super::map::Side;
use super::{Parts, Sa1};
use crate::bits::{high_byte, low_byte, low_word, word};
use crate::bus::Bus;
use crate::bus::memory::Ahead;
use crate::chips::Memories;
use crate::chips::compiled::ChipCode;
use crate::decode::flag;
use crate::recomp::key::Key;
use crate::recomp::misses::{Miss, Misses};
use crate::recomp::program::{Program, Ram};
use crate::recomp::stubs::sa1_places;
use crate::recomp::view::View;
use crate::recomp::wait::{Known, Wait};
use crate::recomp::{Piece, Recompiler};
use std::ops::RangeInclusive;

/// All compiled code of the chip. Its keys are those of `Key::inside_sa1`.
pub struct Code {
    regions: Recompiler,
    misses: Misses,
    known_waits: Known,
}

/// A loop that only waits: its bank, and from where to where it goes.
pub type Loop = (u8, RangeInclusive<u16>);

impl ChipCode for Code {
    fn new() -> Result<Self, String> {
        Ok(Self {
            regions: Recompiler::new(sa1_places())?,
            misses: Misses::default(),
            known_waits: Known::default(),
        })
    }

    fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str> {
        for piece in pieces {
            self.misses.know(&Miss {
                key: piece.entry.key.inside_sa1(),
                runs: piece.entry.runs.clone(),
            });
        }
        self.regions.add(pieces)
    }

    fn take_misses(&mut self) -> Vec<Miss> {
        let misses = self.misses.take().into_iter();
        misses
            .map(|miss| Miss {
                key: miss.key.for_sa1(),
                runs: miss.runs,
            })
            .collect()
    }
}

impl Code {
    /// At a boundary without compiled code: the loop there, if it only waits. Otherwise notes the place.
    fn look_at(&mut self, view: View, iram: &[u8], key: Key) -> Option<Loop> {
        let program = Program {
            view,
            ram: Ram::Whole(iram),
        };
        let wait: Option<Wait> = if program.is_in_ram(key) {
            self.known_waits.find(&program, iram, key)
        } else {
            self.regions.wait(key)
        };
        if wait.is_none() {
            self.misses.note(&program, iram, key);
        }
        wait.map(|wait| (key.bank(), key.pc()..=wait.last))
    }
}

impl Sa1 {
    /// At a boundary: runs compiled code until `time`. Gives the instructions since the last boundary if the
    /// interpreter has to go on.
    pub(super) fn run_compiled(&mut self, time: u64, memories: &mut Memories<'_>) -> Option<u32> {
        if !self.parts.is_usual || self.cpu.e || self.is_in_loop() {
            return Some(0);
        }
        // The code is taken out, so that the chip can be changed while it runs.
        let Some(mut code) = self.code.take() else {
            return Some(0);
        };
        let mut count = Some(0);
        if let Some(start) = code.regions.find(Key::of(&self.cpu, false)) {
            count = self.start(&code, start, time, memories);
        }
        if count == Some(0) {
            let view = View::Sa1 {
                rom: memories.rom.bytes(),
                battery: memories.battery.len(),
            };
            let key = Key::of(&self.cpu, false);
            self.waiting_loop = code.look_at(view, self.parts.space.wram(), key);
        }
        self.code = Some(code);
        count
    }

    /// The interpreter finds out whether a pass of such a loop changed anything.
    fn is_in_loop(&self) -> bool {
        let (bank, pc) = (self.cpu.pb, self.cpu.pc);
        let mut waits = self.waiting_loop.iter();
        waits.any(|(there, place)| *there == bank && place.contains(&pc))
    }

    fn start(
        &mut self,
        code: &Code,
        start: u64,
        time: u64,
        memories: &mut Memories<'_>,
    ) -> Option<u32> {
        let parts = &mut self.parts;
        parts.until = time;
        parts.is_masked = self.cpu.has(flag::I);
        let left = parts.plan_stop();
        // It may write anything.
        parts.acted = true;
        let base = parts.space.base();
        let frame = parts.space.frame();
        self.cpu.enter(frame, Key::of(&self.cpu, false), left);
        frame.slack = 0;
        frame.table = code.regions.table();
        frame.read = read as *const () as u64;
        frame.write = write as *const () as u64;
        let mut side = parts.bus(memories);
        let pointer = &raw mut side;
        side.frame().bus = pointer.expose_provenance() as u64;
        // SAFETY: the page tables of a `Space` are always filled, and nothing here uses the chip until the
        // call returns.
        unsafe { code.regions.start(base, start) };
        let (left, count) = self.cpu.leave(self.parts.space.frame());
        self.parts.end_ahead();
        self.parts.go_to(left);
        (left > 0 || count > 0).then_some(count)
    }
}

impl Sa1 {
    /// Runs on while the bytes at two addresses in its memory are what the main CPU found there, but not longer
    /// than `catch_up` would. Gives the last boundary at which that is certain, and that nothing else has come
    /// that the main CPU can see. `None` if they are different already.
    pub fn run_ahead(
        &mut self,
        time: u64,
        watched: [(u32, u8); 2],
        memories: &mut Memories<'_>,
    ) -> Option<u64> {
        let parts = &mut self.parts;
        let places = watched.map(|(address, _)| address & 0x7ff);
        let values = watched.map(|(_, value)| value);
        if places.map(|place| parts.space.wram()[place as usize]) != values {
            return None;
        }
        let (now, end) = (parts.now, time.min(parts.timer.next()));
        let is_ready = parts.is_mapped && parts.interrupts() == 0 && !self.cpu.waiting;
        let Ok(rest @ 1..) = i32::try_from(end.wrapping_sub(now).cast_signed()) else {
            return Some(now);
        };
        if !is_ready || self.stands_still() {
            return Some(now);
        }
        let parts = &mut self.parts;
        parts.space.frame().ahead = Ahead {
            // The first stop is right after this boundary.
            rest: rest - 1,
            places,
            values,
        };
        parts.ahead = Some(end);
        let count = self.run_compiled(now + 1, memories);
        self.parts.end_ahead();
        if let Some(count @ 1..) = count {
            self.interpret(count, self.parts.now, memories);
        }
        self.parts.open_bus = 0;
        Some(self.parts.same_until)
    }
}

impl Parts {
    /// From now on compiled code stops where Rust said, if it went on by itself until now.
    #[inline]
    fn end_ahead(&mut self) {
        if let Some(end) = self.ahead.take() {
            let rest = std::mem::take(&mut self.space.frame().ahead.rest);
            self.stop = end.saturating_add_signed(-i64::from(rest));
            self.same_until = self.stop - 1;
        }
    }

    /// Decides when compiled code must stop, and gives the clocks until then.
    fn plan_stop(&mut self) -> i32 {
        let is_interrupted =
            self.interrupts() & if self.is_masked { super::NMI } else { 0xff } != 0;
        self.stop = if is_interrupted || !self.is_usual {
            self.now
        } else {
            self.until.min(self.timer.next())
        };
        i32::try_from(self.stop.wrapping_sub(self.now).cast_signed()).unwrap_or(i32::MAX)
    }

    /// Compiled code has come to the moment `left` clocks before it must stop.
    const fn go_to(&mut self, left: i32) {
        self.now = self.stop.saturating_add_signed(-(left as i64));
    }
}

/// As `bus::calls::read`.
///
/// # Safety
/// `side` is valid, and nothing else uses it during the call.
unsafe extern "C" fn read(side: *mut Side, place: u32, wide: u32, left: i32) -> u64 {
    // SAFETY: the caller promises it.
    let side = unsafe { &mut *side };
    let [address @ .., last] = place.to_le_bytes();
    let address = u32::from_le_bytes([address[0], address[1], address[2], 0]);
    side.parts.end_ahead();
    side.parts.go_to(left);
    side.parts.open_bus = last;
    let low = side.read(address);
    let high = if wide == 0 { 0 } else { side.read(address + 1) };
    let left = side.parts.plan_stop();
    u64::from(word(low, high)) | u64::from(left.cast_unsigned()) << 32
}

/// As `bus::calls::write`.
///
/// # Safety
/// As for `read`.
unsafe extern "C" fn write(side: *mut Side, address: u32, wide: u32, left: i32, value: u32) -> i32 {
    // SAFETY: the caller promises it.
    let side = unsafe { &mut *side };
    let value = low_word(value);
    side.parts.end_ahead();
    side.parts.go_to(left);
    side.write(address, low_byte(value));
    if wide != 0 {
        side.write(address + 1, high_byte(value));
    }
    side.parts.plan_stop()
}
