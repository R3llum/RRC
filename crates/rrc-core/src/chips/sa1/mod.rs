//! The SA-1: a second 65816 in the cartridge, three times as fast as the main one, with its own small
//! memory, a multiplier, a timer, and hardware that turns pixels into tiles.
//!
//! It runs in arrears: only when the main CPU looks at something that both use, or when its interrupt
//! may be due, it catches up.
//!
//! Follows ares, `ares/sfc/coprocessor/sa1/` at e4500a5. Unlike there, it never waits while the main CPU
//! uses the same memory. Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod code;
mod dma;
mod map;
mod math;
mod ports;
#[cfg(test)]
mod random;
mod timer;

use super::Memories;
use crate::bus::memory;
use crate::cart::mirror;
use crate::decode::flag;
use crate::interp::{Cpu, interrupt, step};
use crate::recomp::graph::LONGEST_BLOCK;
use crate::state::{Field, State};
pub use code::Code;
use code::Loop;
pub use map::{area, may_wait_for};
use math::Math;
use std::num::NonZeroU64;
use timer::Timer;

/// Bytes of the memory inside the chip.
pub const IRAM: usize = 0x800;
/// Bytes in a page of its page table: that memory is in two places, which are not at a multiple of 8 KB.
pub const PAGE: usize = Space::PAGE;
const PAGES: usize = 0x2000;
/// The page table and the memory inside the chip.
pub type Layout = memory::Layout<PAGES, IRAM>;
type Space = memory::Space<PAGES, IRAM>;
/// Registers `$2200` to `$225F`.
const REGISTERS: usize = 0x60;
/// Registers `$2220` to `$2223` after power on: the first 4 MB of the ROM in their order.
const BANKS: [u8; 4] = [0, 1, 2, 3];
/// Clocks of a cycle of its CPU.
pub const CYCLE: u8 = 2;

/// Sources of interrupts, as the registers `$220A`, `$220B` and `$2301` have them.
const FROM_MAIN: u8 = 0x80;
const FROM_TIMER: u8 = 0x40;
const FROM_DMA: u8 = 0x20;
const NMI: u8 = 0x10;
/// The same for the main CPU in `$2201`, `$2202` and `$2300`.
const FROM_SA1: u8 = 0x80;
const FROM_TILES: u8 = 0x20;
/// Bits of `$2200`.
const RESET: u8 = 0x20;
const WAIT: u8 = 0x40;

pub struct Sa1 {
    cpu: Cpu,
    parts: Parts,
    /// The CPU when a loop began its last pass, and when that was.
    pass: (Cpu, u64),
    /// The last pass changed nothing, and the next ones will not either.
    is_idle: bool,
    /// Boundaries since the last pass ended.
    boundaries: u32,
    /// How long such a pass takes, if it has no boundary but its end.
    idle_time: Option<NonZeroU64>,
    /// Compiled code came to this loop, which only waits.
    waiting_loop: Option<Loop>,
    pub code: Option<Box<Code>>,
    /// Instructions that the interpreter ran.
    pub interpreted: u64,
}

/// Everything but the CPU.
struct Parts {
    /// Clocks since power on, as the sound unit counts them.
    now: u64,
    registers: [u8; REGISTERS],
    space: Space,
    /// The page table fits the registers.
    is_mapped: bool,
    /// Memory is where compiled code expects it.
    is_usual: bool,
    /// What wants to interrupt this CPU, and the main one.
    flags: u8,
    main_flags: u8,
    /// An NMI that was not taken yet.
    nmi: bool,
    timer: Timer,
    math: Math,
    /// Which of 16 lines of pixels the program writes next, to be turned into tiles.
    tile_line: u8,
    /// The main CPU reads pixels from the battery memory as tiles.
    makes_tiles: bool,
    /// The dot and the line of the timer when the program last asked.
    latched: [u16; 2],
    /// The last byte on the bus.
    open_bus: u8,
    /// The main CPU has just let this one start.
    starts: bool,
    /// Something happened since the last pass of a loop that the next pass can see.
    acted: bool,
    /// The ROM is somewhere else for the main CPU.
    moved: bool,
    /// The last instruction used something other than plain memory, so there is a boundary after it.
    special: bool,
    /// When compiled code must stop, and the time that the main CPU wants.
    stop: u64,
    until: u64,
    /// Where compiled code must stop that goes on by itself, and the last boundary after which it did.
    ahead: Option<u64>,
    same_until: u64,
    /// The I flag while compiled code runs, which never changes it.
    is_masked: bool,
}

impl Sa1 {
    #[must_use]
    pub fn new(is_pal: bool) -> Self {
        let mut registers = [0; REGISTERS];
        registers[0x00] = RESET;
        registers[0x20..0x24].copy_from_slice(&BANKS);
        registers[0x28] = 0x0f;
        let mut space = Space::default();
        space.wram_mut().fill(0);
        Self {
            cpu: Cpu::default(),
            parts: Parts {
                now: 0,
                registers,
                space,
                is_mapped: false,
                is_usual: false,
                flags: 0,
                main_flags: 0,
                nmi: false,
                timer: Timer::new(is_pal),
                math: Math::default(),
                tile_line: 0,
                makes_tiles: false,
                latched: [0; 2],
                open_bus: 0,
                starts: false,
                acted: true,
                moved: false,
                special: false,
                stop: 0,
                until: 0,
                ahead: None,
                same_until: 0,
                is_masked: false,
            },
            pass: (Cpu::default(), 0),
            is_idle: false,
            boundaries: 0,
            idle_time: None,
            waiting_loop: None,
            code: None,
            interpreted: 0,
        }
    }

    /// The main CPU reads.
    pub fn read(&mut self, memories: &mut Memories<'_>, address: u32, open_bus: u8) -> u8 {
        self.parts.read_main(memories, address, open_bus)
    }

    /// The main CPU writes.
    pub fn write(&mut self, memories: &mut Memories<'_>, address: u32, value: u8) {
        self.parts.write_main(memories, address, value);
        if std::mem::take(&mut self.parts.starts) {
            self.cpu = Cpu {
                pc: self.parts.word(0x03),
                ..Cpu::default()
            };
        }
    }

    /// Where the main CPU finds the ROM.
    #[must_use]
    pub fn rom_offset(&self, address: u32) -> Option<usize> {
        map::rom_offset(self.parts.banks(), address)
    }

    /// Whether the main CPU finds a ROM of this size where it was after power on.
    #[must_use]
    pub fn has_usual_rom(&self, size: usize) -> bool {
        let starts = [
            0x00_8000, 0x20_8000, 0x80_8000, 0xa0_8000, 0xc0_0000, 0xd0_0000, 0xe0_0000, 0xf0_0000,
        ];
        let place =
            |banks: &[u8], address| map::rom_offset(banks, address).map(|at| mirror(at, size));
        let usual = |address| place(self.parts.banks(), address) == place(&BANKS, address);
        starts.into_iter().all(usual)
    }

    /// Runs until the first boundary that is not before `time`. Interrupts come at boundaries only.
    pub fn catch_up(&mut self, time: u64, memories: &mut Memories<'_>) {
        if !self.parts.is_mapped {
            self.parts.map_pages(memories);
        }
        let is_between_passes = self.pass.1 == self.parts.now && self.pass.0 == self.cpu;
        if self.parts.acted && is_between_passes {
            // The pass that begins here sees all that has happened, so it can already be one that changes nothing.
            self.begin_pass();
        }
        while self.parts.now < time {
            if self.stands_still() {
                self.parts.now = time;
                self.parts.check_timer();
                break;
            }
            self.parts.check_timer();
            if let Some(vector) = self.parts.take_interrupt(&self.cpu) {
                self.cpu.waiting = false;
                interrupt(&mut self.cpu, &mut self.parts.bus(memories), 0);
                self.cpu.pc = vector;
                self.parts.acted = true;
            } else if self.cpu.waiting {
                self.wait(time);
            } else if let Some(length) = self.idle_time.filter(|_| !self.parts.acted) {
                self.repeat_pass(length, time);
            } else if let Some(count) = self.run_compiled(time, memories) {
                self.interpret(count, time, memories);
            }
        }
        self.parts.open_bus = 0;
    }

    /// Runs to the next boundary, `count` instructions after the last one.
    fn interpret(&mut self, count: u32, time: u64, memories: &mut Memories<'_>) {
        self.boundaries += 1;
        // An interrupt and compiled code have boundaries of their own.
        self.parts.special = false;
        for _ in count..LONGEST_BLOCK {
            let before = (self.cpu.pb, self.cpu.pc);
            // Nothing stays on the bus after an instruction, or compiled code would have to say what it was.
            self.parts.open_bus = 0;
            let instr = step(&mut self.cpu, &mut self.parts.bus(memories));
            self.interpreted += 1;
            if std::mem::take(&mut self.parts.special) || instr.is_boundary() {
                if self.cpu.pb == before.0 && self.cpu.pc < before.1 {
                    self.end_pass(time);
                }
                return;
            }
        }
    }

    /// Lets time pass until something can wake the CPU. An interrupt that is masked wakes it too.
    fn wait(&mut self, time: u64) {
        if self.parts.interrupts() != 0 {
            self.cpu.waiting = false;
        } else {
            let next = self.parts.timer.next().min(time);
            self.parts.now = next.max(self.parts.now + u64::from(CYCLE));
        }
    }

    /// A jump back: a loop, perhaps. If its last pass changed nothing, so will the next ones until
    /// something comes from outside.
    fn end_pass(&mut self, time: u64) {
        let parts = &mut self.parts;
        let (cpu, start) = &mut self.pass;
        self.is_idle = !parts.acted && *cpu == self.cpu;
        self.idle_time = None;
        if self.is_idle {
            let length = parts.now - *start;
            if self.boundaries == 1 {
                self.idle_time = NonZeroU64::new(length);
            }
            let end = time.min(parts.timer.next());
            parts.now += end.saturating_sub(parts.now) / length * length;
        } else {
            cpu.clone_from(&self.cpu);
        }
        *start = parts.now;
        parts.acted = false;
        self.boundaries = 0;
    }

    /// The last pass has just ended, and tells nothing about the next one.
    const fn begin_pass(&mut self) {
        self.parts.acted = false;
        self.is_idle = false;
        self.idle_time = None;
        self.boundaries = 0;
    }

    /// Repeats a pass that changes nothing until it ends at `time` or later, or until the timer matches. It has no
    /// other boundary, so there is nothing to run.
    fn repeat_pass(&mut self, length: NonZeroU64, time: u64) {
        let parts = &mut self.parts;
        let end = time.min(parts.timer.next());
        let passes = (end - parts.now).div_ceil(length.get());
        parts.now += passes * length.get();
        self.pass.1 = parts.now;
    }

    /// Nothing changes any more, not even its memory, until the main CPU writes something. With tiles,
    /// reading does that too.
    #[must_use]
    pub const fn rests(&self) -> bool {
        let parts = &self.parts;
        let waits = self.cpu.waiting && parts.interrupts() == 0;
        let is_idle = self.is_idle && !parts.acted || waits || self.stands_still();
        is_idle && !parts.makes_tiles && parts.timer.next() == u64::MAX
    }

    /// Neither runs nor waits for an interrupt.
    const fn stands_still(&self) -> bool {
        self.parts.registers[0] & (RESET | WAIT) != 0 || self.cpu.stopped
    }

    /// The main CPU's interrupt line.
    #[must_use]
    pub const fn interrupts_main(&self) -> bool {
        self.parts.main_flags & self.parts.registers[1] & (FROM_SA1 | FROM_TILES) != 0
    }

    /// It may interrupt the main CPU at any time.
    #[must_use]
    pub const fn may_interrupt(&self) -> bool {
        self.parts.registers[1] & (FROM_SA1 | FROM_TILES) != 0
    }

    /// Where the main CPU goes for an NMI or an IRQ, if not where the ROM says.
    #[must_use]
    pub const fn main_vector(&self, vector: u16) -> Option<u16> {
        let parts = &self.parts;
        let control = parts.registers[0x09];
        match vector {
            0xffea if control & 0x10 != 0 => Some(parts.word(0x0c)),
            0xffee if control & 0x40 != 0 => Some(parts.word(0x0e)),
            _ => None,
        }
    }

    /// Whether the ROM is somewhere else for the main CPU since the last call.
    pub const fn take_moved(&mut self) -> bool {
        std::mem::replace(&mut self.parts.moved, false)
    }
}

impl Parts {
    const fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.registers[at], self.registers[at + 1]])
    }

    fn long(&self, at: usize) -> u32 {
        u32::from(self.word(at)) | u32::from(self.registers[at + 2]) << 16
    }

    /// The interrupts that are enabled and wanted. The main CPU can take back its own.
    const fn interrupts(&self) -> u8 {
        let mut wanted = self.flags & (FROM_TIMER | FROM_DMA);
        wanted |= self.flags & self.registers[0x00] & FROM_MAIN;
        if self.nmi {
            wanted |= self.registers[0x00] & NMI;
        }
        wanted & self.registers[0x0a]
    }

    /// The program that an interrupt starts now.
    fn take_interrupt(&mut self, cpu: &Cpu) -> Option<u16> {
        let wanted = self.interrupts();
        if wanted & NMI != 0 {
            self.nmi = false;
            Some(self.word(0x05))
        } else if wanted != 0 && !cpu.has(flag::I) {
            Some(self.word(0x07))
        } else {
            None
        }
    }

    fn check_timer(&mut self) {
        let settings = self.timer_settings();
        if self.timer.has_matched(self.now, settings) {
            self.flags |= FROM_TIMER;
            self.acted = true;
        }
    }
}

impl Field for Sa1 {
    fn transfer(&mut self, state: &mut State) {
        let parts = &mut self.parts;
        state.all(&mut [
            &mut self.cpu,
            &mut parts.now,
            &mut parts.registers,
            &mut parts.flags,
            &mut parts.main_flags,
            &mut parts.nmi,
            &mut parts.timer,
            &mut parts.math,
            &mut parts.tile_line,
            &mut parts.makes_tiles,
            &mut parts.latched,
            &mut parts.open_bus,
        ]);
        state.bytes(parts.space.wram_mut());
        if state.is_loading() {
            (parts.acted, parts.moved, parts.is_mapped) = (true, true, false);
            self.waiting_loop = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::memory::Block;

    /// A chip that runs a program in the ROM, at `$00:8000`.
    fn start(program: &[u8]) -> (Sa1, Block, Block) {
        let mut rom = vec![0; 0x8000];
        rom[..program.len()].copy_from_slice(program);
        let (rom, mut battery) = (Block::new(rom), Block::new(vec![7; 0x2000]));
        let mut memories = Memories {
            rom: &rom,
            battery: &mut battery,
        };
        let mut chip = Sa1::new(false);
        // The main CPU may write to the memory of the chip, and says where to begin.
        for (register, value) in [(0x2229, 0xff), (0x2203, 0x00), (0x2204, 0x80), (0x2200, 0)] {
            chip.write(&mut memories, register, value);
        }
        (chip, rom, battery)
    }

    #[test]
    fn it_rests_in_a_loop_until_the_main_cpu_writes() {
        // LDA $10, BEQ to the start, STA $2209, which interrupts the main CPU, STP
        let program = [0xa5, 0x10, 0xf0, 0xfc, 0x8d, 0x09, 0x22, 0xdb];
        let (mut chip, rom, mut battery) = start(&program);
        let mut memories = Memories {
            rom: &rom,
            battery: &mut battery,
        };
        chip.write(&mut memories, 0x2201, FROM_SA1);
        assert!(!chip.rests(), "it has not run yet");
        chip.catch_up(1000, &mut memories);
        assert!(chip.rests());
        chip.write(&mut memories, 0x3010, 0);
        assert!(!chip.rests(), "it may see that");
        chip.catch_up(2000, &mut memories);
        assert!(chip.rests());
        chip.write(&mut memories, 0x3010, 0x80);
        chip.catch_up(3000, &mut memories);
        assert!(chip.interrupts_main());
        assert!(chip.rests(), "it has stopped");
    }

    #[test]
    fn a_loop_that_is_repeated_ends_when_it_would_have() {
        let loops: [&[u8]; 4] = [
            // LDA $10, BEQ
            &[0xa5, 0x10, 0xf0, 0xfc],
            // The same after a jump to the next instruction: two boundaries in a pass
            &[0x80, 0x00, 0xa5, 0x10, 0xf0, 0xfa],
            // LDA $2301, which shows a match of the timer, BRA
            &[0xad, 0x01, 0x23, 0x80, 0xfb],
            // More instructions than there can be without a boundary
            &[&[0xea; 20][..], &[0x80, 0xea]].concat(),
        ];
        for (number, program) in loops.into_iter().enumerate() {
            // STA $2210, which starts the timer or not
            for control in [0, 1] {
                let program = [&[0xa9, control, 0x8d, 0x10, 0x22][..], program].concat();
                let [mut all, mut each] = [start(&program), start(&program)];
                for round in 1..3000 {
                    let time = round * 997 / 3;
                    for ((chip, rom, battery), is_all) in [(&mut all, true), (&mut each, false)] {
                        let mut memories = Memories { rom, battery };
                        if round % 10 == 0 {
                            // The value stays, but the chip cannot know that.
                            chip.write(&mut memories, 0x3010, 0);
                        }
                        if is_all {
                            chip.catch_up(time, &mut memories);
                        }
                        while chip.parts.now < time {
                            chip.parts.acted = true;
                            chip.catch_up(chip.parts.now + 1, &mut memories);
                        }
                    }
                    let [all, each] = [&all.0, &each.0].map(|chip| {
                        let parts = &chip.parts;
                        (&chip.cpu, parts.now, parts.flags, parts.timer.next())
                    });
                    assert!(
                        all == each,
                        "loop {number}, control {control}, round {round}"
                    );
                }
                let is_short = all.0.interpreted < each.0.interpreted / 20;
                assert!(is_short || number > 0, "the first one has one boundary");
            }
        }
    }

    #[test]
    fn it_does_not_rest_while_its_timer_runs() {
        // LDA $10, STA $2210, which starts the timer or not. Then a loop that does nothing.
        let program = [0xa5, 0x10, 0x8d, 0x10, 0x22, 0xea, 0x80, 0xfd];
        let (mut chip, rom, mut battery) = start(&program);
        let mut memories = Memories {
            rom: &rom,
            battery: &mut battery,
        };
        chip.catch_up(1000, &mut memories);
        assert!(chip.rests());
        chip.parts.makes_tiles = true;
        assert!(!chip.rests(), "reading makes tiles");
        // A match in every frame.
        let (mut chip, ..) = start(&program);
        chip.write(&mut memories, 0x3010, 0x02);
        chip.catch_up(1000, &mut memories);
        assert!(!chip.rests());
    }

    #[test]
    fn it_rests_until_an_interrupt() {
        // LDA #$80, STA $220A, which lets the main CPU interrupt it, WAI, NOP, a loop
        let program = [0xa9, 0x80, 0x8d, 0x0a, 0x22, 0xcb, 0xea, 0x80, 0xfd];
        let (mut chip, rom, mut battery) = start(&program);
        let mut memories = Memories {
            rom: &rom,
            battery: &mut battery,
        };
        chip.catch_up(1000, &mut memories);
        assert!(chip.cpu.waiting && chip.rests());
        chip.write(&mut memories, 0x2200, 0x80);
        assert!(chip.cpu.waiting && !chip.rests());
    }

    #[test]
    fn the_battery_memory_goes_on_to_its_end_or_that_of_the_bank() {
        let (mut chip, ..) = start(&[0xdb]);
        let small: Vec<u8> = (0..0x2000).map(|at: u32| at.to_le_bytes()[0]).collect();
        assert_eq!(chip.battery_from(&small, 0x40_2005), Some(&small[5..]));
        let large = vec![0; 0x2_0000];
        let from = |chip: &Sa1, address| chip.battery_from(&large, address).map(<[u8]>::len);
        assert_eq!(from(&chip, 0x40_ff00), Some(0x100));
        assert_eq!(from(&chip, 0x00_6000), None, "the window");
        chip.parts.makes_tiles = true;
        assert_eq!(from(&chip, 0x40_0000), None, "pixels become tiles");
    }
}
