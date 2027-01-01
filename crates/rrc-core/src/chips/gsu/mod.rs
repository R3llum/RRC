//! The Super FX, a fast processor made for drawing: 16 registers of 16 bits, a cache for its program,
//! and an instruction that sets a pixel. It is also called GSU.
//!
//! It runs in arrears, as the SA-1 does, and stops only at a boundary: after the instruction that follows
//! a branch or a jump, after one that changes what later ones mean, before `STOP`, and after 32 without any.
//! Compiled code has the same boundaries. What it loads and stores through its buffers happens at once
//! here, and only the time is kept when that would be done.
//!
//! Follows ares, `ares/component/processor/gsu/` and `ares/sfc/coprocessor/superfx/` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod calls;
mod memory;
mod pace;
mod pixels;
mod ports;
pub mod recomp;
mod run;
#[cfg(test)]
mod tests;

pub use memory::rom_offset;

use super::Memories;
use crate::state::{Field, State};
use pace::Pace;
use pixels::Row;

/// Bytes of the cache, and of one of its lines.
const CACHE: usize = 0x200;
const LINE: u16 = 16;

/// A boundary comes at the latest after this many instructions, or after a jump that follows them.
/// Only jumps in a row can make it more.
const LONGEST_BLOCK: u8 = 32;
const MOST_JUMPS: u8 = 64;
const STOP: u8 = 0x00;
/// In `written`: the instruction changed something that decides what later ones do.
const CHANGES: u32 = 1 << 16;

/// Bits of the status.
mod status {
    pub const Z: u16 = 1 << 1;
    pub const CARRY: u16 = 1 << 2;
    pub const S: u16 = 1 << 3;
    pub const OVERFLOW: u16 = 1 << 4;
    /// It runs.
    pub const GO: u16 = 1 << 5;
    /// A byte is on its way from the ROM. Only worked out when the main CPU asks.
    pub const LOADS: u16 = 1 << 6;
    pub const ALT1: u16 = 1 << 8;
    pub const ALT2: u16 = 1 << 9;
    /// `WITH` came before.
    pub const WITH: u16 = 1 << 12;
    pub const IRQ: u16 = 1 << 15;
    /// The bits that are kept.
    pub const ALL: u16 = 0x9f3e;
}

/// Bits of `$303A`: it may use the ROM and the RAM.
const HAS_ROM: u8 = 0x10;
const HAS_RAM: u8 = 0x08;
/// Bits of `$3037`: no interrupt at the end, and a fast multiplier.
const NO_IRQ: u8 = 0x80;
const FAST_MULTIPLY: u8 = 0x20;

/// What passes between Rust and compiled code.
#[derive(Default)]
struct Frame {
    /// Clocks until the chip must stop, and what is left of them when the ROM and the RAM are ready.
    left: i32,
    rom_left: i32,
    ram_left: i32,
    /// S is bit 15 of the first, and Z is set when the second is 0.
    sign: u32,
    zero: u32,
    /// The bits of the status that prefixes have set.
    prefix: u16,
    /// C, V and the place.
    status: u64,
    /// Addresses: of the table with all regions, the banks that are in use, and `calls`.
    table: u64,
    rom_start: u64,
    rom_mask: u32,
    ram_start: u64,
    memories: u64,
    copy_line: u64,
    start_row: u64,
    read_pixel: u64,
    fill_words: u64,
    /// Addresses: where each bank of the ROM is, and the RAM.
    rom_starts: u64,
    all_ram: u64,
}

pub struct Gsu {
    /// Clocks since power on. At another speed, `pace` leads here from the time of the console.
    now: u64,
    pace: Pace,
    r: [u16; 16],
    status: u16,
    /// The registers that the next instruction reads and writes, after `FROM` and `TO`.
    from: u8,
    to: u8,
    /// The opcode that was fetched while the last instruction ran. It runs even after a jump.
    next_op: u8,
    /// A bit for each register that this instruction has set, and `CHANGES`.
    written: u32,
    /// Instructions since the last boundary.
    since_boundary: u8,
    /// The last instruction was a branch or a jump, or the chip stood still: a boundary follows the
    /// next one.
    jumped: bool,
    program_bank: u8,
    rom_bank: u8,
    ram_bank: u8,
    cache_base: u16,
    screen_base: u8,
    screen_mode: u8,
    color: u8,
    plot_options: u8,
    config: u8,
    /// It runs at 21 MHz, not at 10.
    is_fast: bool,
    /// The last address in the RAM, for `SBK`.
    last_ram: u16,
    /// The byte at R14, and when it is there.
    rom_data: u8,
    rom_ready: u64,
    /// When the last store is done.
    ram_ready: u64,
    cache: [u8; CACHE],
    /// A bit for each line of the cache.
    cached: u32,
    /// The main CPU wrote into the cache, so it may differ from the ROM.
    injected: bool,
    /// The pixels that are not in the RAM yet: those of this row, and of the one before.
    rows: [Row; 2],
    frame: Frame,
    /// `None`: the interpreter runs everything.
    pub code: Option<Box<recomp::Code>>,
    /// Instructions that the interpreter ran.
    pub interpreted: u64,
}

impl Default for Gsu {
    fn default() -> Self {
        Self {
            now: 0,
            pace: Pace::default(),
            r: [0; 16],
            status: 0,
            from: 0,
            to: 0,
            next_op: 1,
            written: 0,
            since_boundary: 0,
            jumped: true,
            program_bank: 0,
            rom_bank: 0,
            ram_bank: 0,
            cache_base: 0,
            screen_base: 0,
            screen_mode: 0,
            color: 0,
            plot_options: 0,
            config: 0,
            is_fast: false,
            last_ram: 0,
            rom_data: 0,
            rom_ready: 0,
            ram_ready: 0,
            cache: [0; CACHE],
            cached: 0,
            injected: false,
            rows: [Row::default(); 2],
            frame: Frame::default(),
            code: None,
            interpreted: 0,
        }
    }
}

impl Gsu {
    /// Runs until the first boundary that is not before `time`, which is that of the console.
    pub fn catch_up(&mut self, time: u64, memories: &mut Memories<'_>) {
        let time = self.pace.to_chip(time);
        while self.now < time || !self.is_at_boundary() {
            if !self.is_running() || self.is_kept_waiting() {
                self.now = self.now.max(time);
                return;
            }
            self.advance(time, memories);
        }
    }

    /// Runs a piece of compiled code, or one instruction.
    fn advance(&mut self, time: u64, memories: &mut Memories<'_>) {
        if !(self.is_at_boundary() && self.run_compiled(time, memories)) {
            self.interpreted += 1;
            self.run_instruction(memories);
        }
    }

    /// Runs as `catch_up` does, but not the instruction that ends the program. Gives the last moment at
    /// which the main CPU still finds the chip running, or `time` if that is later.
    pub fn run_ahead(&mut self, time: u64, memories: &mut Memories<'_>) -> u64 {
        let end = self.pace.to_chip(time);
        while self.now < end || !self.is_at_boundary() {
            let is_at_end = self.is_at_boundary() && self.next_op == STOP;
            if is_at_end || !self.is_running() || self.is_kept_waiting() {
                return self.pace.to_console(self.now);
            }
            self.advance(end, memories);
        }
        time
    }

    const fn is_at_boundary(&self) -> bool {
        self.since_boundary == 0
    }

    /// Notes how far the next boundary is. `jumps`: the instruction was a branch or a jump.
    const fn count_instruction(&mut self, jumps: bool) {
        self.since_boundary += 1;
        let most = if jumps { MOST_JUMPS } else { LONGEST_BLOCK };
        let ends = !jumps && (self.jumped || self.written & CHANGES != 0) || self.next_op == STOP;
        if ends || self.since_boundary >= most {
            self.since_boundary = 0;
        }
        self.jumped = jumps;
    }

    /// Everything in the cache is out of date.
    const fn empty_cache(&mut self) {
        self.cached = 0;
        self.injected = false;
    }

    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.status & status::GO != 0
    }

    /// It interrupts the main CPU, until that reads the status.
    #[must_use]
    pub const fn interrupts_main(&self) -> bool {
        self.status & status::IRQ != 0
    }

    #[must_use]
    pub const fn may_interrupt(&self) -> bool {
        self.is_running() && self.config & NO_IRQ == 0
    }

    /// While it uses the ROM, the main CPU reads numbers there that lead its interrupts to work RAM.
    #[must_use]
    pub const fn main_vector(&self, vector: u16) -> Option<u16> {
        if !self.is_running() || self.screen_mode & HAS_ROM == 0 {
            return None;
        }
        Some(match vector & 0x0f {
            0x04 => 0x0104,
            0x0a => 0x0108,
            0x0e => 0x010c,
            _ => 0x0100,
        })
    }

    const fn has(&self, flag: u16) -> bool {
        self.status & flag != 0
    }

    const fn put(&mut self, flag: u16, on: bool) {
        self.status = if on {
            self.status | flag
        } else {
            self.status & !flag
        };
    }

    /// Clocks to reach the ROM, the RAM or the cache.
    const fn memory_time(&self) -> u64 {
        if self.is_fast { 5 } else { 6 }
    }

    const fn cache_time(&self) -> u64 {
        if self.is_fast { 1 } else { 2 }
    }
}

impl Field for Gsu {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.now,
            &mut self.r,
            &mut self.status,
            &mut self.from,
            &mut self.to,
            &mut self.next_op,
            &mut self.since_boundary,
            &mut self.jumped,
            &mut self.program_bank,
            &mut self.rom_bank,
            &mut self.ram_bank,
            &mut self.cache_base,
            &mut self.screen_base,
            &mut self.screen_mode,
            &mut self.color,
            &mut self.plot_options,
            &mut self.config,
            &mut self.is_fast,
            &mut self.last_ram,
            &mut self.rom_data,
            &mut self.rom_ready,
            &mut self.ram_ready,
            &mut self.cached,
            &mut self.injected,
            &mut self.rows,
        ]);
        state.bytes(&mut self.cache);
    }
}
