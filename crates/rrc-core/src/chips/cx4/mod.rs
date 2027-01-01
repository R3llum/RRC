//! The CX4, a Hitachi HG51B169 that turns sprites and wire frames in Mega Man X2 and X3. It runs a
//! program from the ROM of the game, in pieces of 256 instructions that it copies inside.
//!
//! Follows ares, `ares/component/processor/hg51b/` and `ares/sfc/coprocessor/hitachidsp/` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod ports;
mod run;
pub mod tables;

use super::Memories;
use crate::cart::mirror;
use crate::state::{Field, State};
use tables::{WORDS, tables};

/// Cycles of the chip for clocks of the console: 20 MHz, and 21.477 or 21.281 MHz.
const CYCLES: u64 = 2_000_000;
const CLOCKS: [u64; 2] = [2_147_727, 2_128_137];
/// Bytes of memory inside.
const RAM: usize = 0xc00;
const PAGE: usize = 256;
/// The lower 24 bits, which is what a register holds.
const WORD: u32 = 0xff_ffff;

/// Places of the flags, in the order in which `SKIP` numbers them.
const V: usize = 0;
const C: usize = 1;
const Z: usize = 2;
const N: usize = 3;

#[derive(Default)]
struct Registers {
    /// Which 256 instructions, and which of them.
    page: u16,
    pc: u8,
    flags: [bool; 4],
    a: u32,
    /// The page of the next far jump.
    next_page: u16,
    product: u64,
    bus_data: u32,
    bus_address: u32,
    table_data: u32,
    ram_data: u32,
    ram_address: u32,
    general: [u32; 16],
    stack: [u32; 8],
}

/// The two pages of instructions inside.
struct Cache {
    page: usize,
    words: [[u16; PAGE]; 2],
    /// Where in the ROM each is from.
    places: [u32; 2],
    locked: [bool; 2],
    base: u32,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            page: 0,
            words: [[0; PAGE]; 2],
            places: [0; 2],
            locked: [false; 2],
            base: 0,
        }
    }
}

/// A slow access to the ROM, which the program does not wait for.
#[derive(Default)]
struct Access {
    reads: bool,
    writes: bool,
    left: u32,
    address: u32,
}

#[derive(Default)]
struct Dma {
    source: u32,
    target: u32,
    length: u16,
}

pub struct Cx4 {
    clocks: u64,
    /// Cycles since power on.
    now: u64,
    registers: Registers,
    cache: Cache,
    access: Access,
    dma: Dma,
    ram: [u8; RAM],
    tables: [u32; WORDS],
    halted: bool,
    /// Something impossible was asked. Only a register brings it back.
    stuck: bool,
    /// Copies that the main CPU has asked for: a page of the program, and bytes.
    loads_page: bool,
    copies: bool,
    /// Cycles until it goes on. 0 when nothing holds it, and `FOREVER` until the main CPU says so.
    pause: u32,
    /// Where a program begins.
    start_page: u16,
    start: u8,
    /// Cycles that the ROM and a RAM need longer, in the bits of `$7F50`.
    waits: u8,
    /// The registers `$7F51` and `$7F52`.
    no_irq: bool,
    one_rom: bool,
    /// The program has ended, and that still interrupts the main CPU.
    ended: bool,
    interrupts: bool,
    vectors: [u8; 32],
}

const FOREVER: u32 = u32::MAX;

impl Cx4 {
    #[must_use]
    pub fn new(is_pal: bool) -> Self {
        Self {
            clocks: CLOCKS[usize::from(is_pal)],
            now: 0,
            registers: Registers::default(),
            cache: Cache::default(),
            access: Access::default(),
            dma: Dma::default(),
            ram: [0; RAM],
            tables: tables(),
            halted: true,
            stuck: false,
            loads_page: false,
            copies: false,
            pause: 0,
            start_page: 0,
            start: 0,
            waits: 0x33,
            no_irq: false,
            one_rom: true,
            ended: false,
            interrupts: false,
            vectors: [0; 32],
        }
    }

    /// Runs until `time`, in clocks of the console.
    pub fn catch_up(&mut self, time: u64, memories: &mut Memories<'_>) {
        let until = time * CYCLES / self.clocks;
        while self.now < until {
            if self.stuck || self.pause == FOREVER {
                self.step(until - self.now, memories);
            } else if self.pause > 0 {
                let pause = std::mem::take(&mut self.pause);
                self.step(pause.into(), memories);
            } else if self.loads_page {
                self.find_page(memories);
                self.loads_page = false;
            } else if self.copies {
                self.copy(memories);
            } else if self.halted {
                self.step(until - self.now, memories);
            } else {
                self.run_one(memories);
            }
        }
    }

    /// Lets cycles pass. An access that was begun ends in them.
    fn step(&mut self, cycles: u64, memories: &Memories<'_>) {
        self.now += cycles;
        let access = &mut self.access;
        if !(access.reads || access.writes) {
            return;
        }
        if u64::from(access.left) > cycles {
            access.left -= u32::try_from(cycles).unwrap_or_default();
            return;
        }
        access.left = 0;
        let (reads, writes) = (access.reads, access.writes);
        (access.reads, access.writes) = (false, false);
        let address = access.address;
        if reads {
            self.registers.bus_data = self.read_bus(memories, address).into();
        }
        if writes {
            let [value, ..] = self.registers.bus_data.to_le_bytes();
            self.write_bus(address, value);
        }
    }

    /// How long an access takes, or 0 inside the chip.
    fn wait(&self, address: u32) -> u64 {
        if rom_offset(address).is_some() {
            1 + u64::from(self.waits >> 4)
        } else if is_battery(address) {
            1 + u64::from(self.waits & 7)
        } else {
            0
        }
    }

    fn read_bus(&self, memories: &Memories<'_>, address: u32) -> u8 {
        if let Some(offset) = rom_offset(address) {
            let rom = memories.rom.bytes();
            return rom[mirror(offset, rom.len())];
        }
        match address & 0x40_e000 {
            0x6000 => self.read(address, 0),
            _ => 0,
        }
    }

    fn write_bus(&mut self, address: u32, value: u8) {
        if address & 0x40_e000 == 0x6000 {
            self.write(address, value);
        }
    }

    /// Makes the page of the program ready, and says whether that was possible.
    fn find_page(&mut self, memories: &Memories<'_>) -> bool {
        let place = (self.cache.base + u32::from(self.registers.page) * 512) & WORD;
        if !std::mem::take(&mut self.loads_page) {
            for _ in 0..2 {
                if self.cache.places[self.cache.page] == place {
                    return true;
                }
                self.cache.page ^= 1;
            }
            // The other page is replaced, unless it is locked.
            self.cache.page ^= 1;
            if self.cache.locked[self.cache.page] {
                self.cache.page ^= 1;
            }
            if self.cache.locked[self.cache.page] {
                return false;
            }
        }
        let page = self.cache.page;
        self.cache.places[page] = place;
        for (index, address) in (place..).step_by(2).take(PAGE).enumerate() {
            let bytes = [address & WORD, (address + 1) & WORD].map(|address| {
                self.step(self.wait(address), memories);
                self.read_bus(memories, address)
            });
            self.cache.words[page][index] = u16::from_le_bytes(bytes);
        }
        true
    }

    fn copy(&mut self, memories: &Memories<'_>) {
        for offset in 0..u32::from(self.dma.length) {
            let source = (self.dma.source + offset) & WORD;
            let target = (self.dma.target + offset) & WORD;
            let both = |is_there: fn(u32) -> bool| is_there(source) && is_there(target);
            if both(is_battery) || both(|address| rom_offset(address).is_some()) {
                self.stuck = true;
                return;
            }
            self.step(self.wait(source), memories);
            let value = self.read_bus(memories, source);
            self.step(self.wait(target), memories);
            self.write_bus(target, value);
        }
        self.copies = false;
    }

    fn halt(&mut self) {
        self.halted = true;
        if !self.no_irq {
            (self.ended, self.interrupts) = (true, true);
        }
    }

    /// It uses the bus, so the main CPU cannot.
    const fn is_busy(&self) -> bool {
        self.loads_page || self.copies || self.access.left > 0
    }

    const fn is_running(&self) -> bool {
        self.is_busy() || !self.halted
    }

    #[must_use]
    pub const fn interrupts_main(&self) -> bool {
        self.interrupts
    }

    #[must_use]
    pub const fn may_interrupt(&self) -> bool {
        self.is_running() && !self.no_irq
    }

    /// Where the main CPU goes for an interrupt while it cannot read the ROM.
    #[must_use]
    pub const fn main_vector(&self, vector: u16) -> Option<u16> {
        if !self.is_busy() {
            return None;
        }
        let at = (vector & 0x1e) as usize;
        Some(u16::from_le_bytes([self.vectors[at], self.vectors[at + 1]]))
    }
}

/// Where the ROM has an address of the bus.
fn rom_offset(address: u32) -> Option<usize> {
    let is_there = address & 0x40_8000 == 0x8000 || address & 0xc0_0000 == 0xc0_0000;
    is_there.then_some((address as usize & 0x3f_0000) >> 1 | address as usize & 0x7fff)
}

/// A RAM with a battery would be here. No game has one.
const fn is_battery(address: u32) -> bool {
    address & 0xf8_8000 == 0x70_0000
}

impl Field for Registers {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.page,
            &mut self.pc,
            &mut self.flags,
            &mut self.a,
            &mut self.next_page,
            &mut self.product,
            &mut self.bus_data,
            &mut self.bus_address,
            &mut self.table_data,
            &mut self.ram_data,
            &mut self.ram_address,
            &mut self.general,
            &mut self.stack,
        ]);
    }
}

impl Field for Cache {
    fn transfer(&mut self, state: &mut State) {
        let mut page = u8::from(self.page != 0);
        state.all(&mut [
            &mut page,
            &mut self.words,
            &mut self.places,
            &mut self.locked,
            &mut self.base,
        ]);
        self.page = usize::from(page & 1);
    }
}

impl Field for Cx4 {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.now,
            &mut self.registers,
            &mut self.cache,
            &mut self.access.reads,
            &mut self.access.writes,
            &mut self.access.left,
            &mut self.access.address,
            &mut self.dma.source,
            &mut self.dma.target,
            &mut self.dma.length,
            &mut self.ram,
            &mut self.halted,
            &mut self.stuck,
            &mut self.loads_page,
            &mut self.copies,
            &mut self.pause,
            &mut self.start_page,
            &mut self.start,
            &mut self.waits,
            &mut self.no_irq,
            &mut self.one_rom,
            &mut self.ended,
            &mut self.interrupts,
            &mut self.vectors,
        ]);
    }
}
