//! The SPC7110, by Hudson: unpacks graphics, finds data in a second ROM, multiplies and divides. One
//! of its three games also has a clock.
//!
//! Follows ares, `ares/sfc/coprocessor/spc7110/` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod clock;
mod data;
mod unpack;

use super::Memories;
use crate::cart::{Place, mirror};
use crate::state::{Field, State};
use clock::Clock;
use unpack::Unpacker;

/// Bytes of the ROM with the program. The data follow it.
const PROGRAM: usize = 0x10_0000;
/// Registers, without `$48` in front.
const TABLE: usize = 0x01;
const INDEX: usize = 0x04;
const SKIPPED_ROWS: usize = 0x05;
const ROW_STEP: usize = 0x07;
const COUNT: usize = 0x09;
const UNPACK_MODE: usize = 0x0b;
const UNPACK_STATUS: usize = 0x0c;
const FACTOR: usize = 0x20;
const OTHER_FACTOR: usize = 0x24;
const DIVISOR: usize = 0x26;
const RESULT: usize = 0x28;
const REMAINDER: usize = 0x2c;
const SIGNED: usize = 0x2e;
const MATH_STATUS: usize = 0x2f;
const BANKS: usize = 0x30;
const SIZES: usize = 0x34;
const REGISTERS: usize = 0x40;
/// Where the clock is, and a place that always gives 0.
const CLOCK: u32 = 0x40;
const EMPTY: u32 = 0x44;

const DONE: u8 = 0x80;
/// Bits of the unpacking mode.
const STEPS: u8 = 1;
const SKIPS: u8 = 2;
/// Bits of `$4830` and `$4834`.
const HAS_RAM: u8 = 0x80;
const LARGE_PROGRAM: u8 = 4;

pub struct Spc7110 {
    registers: [u8; REGISTERS],
    /// What to unpack, from the table: the kind of tile and the place.
    mode: u8,
    address: u32,
    unpacker: Unpacker,
    /// The tile that is being read, and the next byte of it.
    tile: [u8; 32],
    at: u8,
    pub clock: Option<Clock>,
    moved: bool,
}

/// Where the data are in the ROM. `sizes` is `$4834`.
fn data_offset(address: u32, sizes: u8) -> Option<usize> {
    let size = sizes & 3;
    let is_there = size == 3 || address & 0x40_0000 == 0;
    let mask = (0x10_0000 << size) - 1;
    is_there.then_some(address as usize & mask)
}

/// Reads the data ROM.
fn data(rom: &[u8], sizes: u8) -> impl Fn(u32) -> u8 {
    let rom = rom.get(PROGRAM..).unwrap_or_default();
    move |address| {
        let offset = data_offset(address & 0xff_ffff, sizes);
        match offset.filter(|_| !rom.is_empty()) {
            Some(offset) => rom[mirror(offset, rom.len())],
            None => 0,
        }
    }
}

impl Spc7110 {
    #[must_use]
    pub fn new(has_clock: bool) -> Self {
        let mut registers = [0; REGISTERS];
        // Each megabyte of the upper banks has another one of the data.
        (registers[BANKS + 2], registers[BANKS + 3]) = (1, 2);
        Self {
            registers,
            mode: 0,
            address: 0,
            unpacker: Unpacker::default(),
            tile: [0; 32],
            at: 0,
            clock: has_clock.then(Clock::default),
            moved: false,
        }
    }

    /// Where an address of the main CPU leads.
    #[must_use]
    pub fn place(&self, address: u32, rom: usize, ram: usize) -> Place {
        let (bank, low) = (address >> 16, address & 0xffff);
        match (bank & 0x7f, low) {
            (0x50, _) => Place::Chip(0),
            (0x58, _) => Place::Chip(8),
            (0x00..=0x3f, 0x4800..=0x483f) => Place::Chip(low & 0x3f),
            (0x00..=0x3f, 0x4840..=0x4842) => Place::Chip(CLOCK + (low & 3)),
            (0x00..=0x3f, 0x6000..=0x7fff) => {
                if self.registers[BANKS] & HAS_RAM == 0 || ram == 0 {
                    return Place::Chip(EMPTY);
                }
                Place::Sram(((bank as usize & 0x3f) << 13 | low as usize & 0x1fff) % ram)
            }
            (0x00..=0x3f, 0x8000..) => self.rom_place(address & 0x3f_ffff, rom),
            _ if bank >= 0xc0 => self.rom_place(address & 0x3f_ffff, rom),
            _ => Place::Nothing,
        }
    }

    fn rom_place(&self, address: u32, rom: usize) -> Place {
        let megabyte = address as usize >> 20;
        let sizes = self.registers[SIZES];
        if megabyte == 0 || megabyte == 1 && sizes & LARGE_PROGRAM != 0 {
            return Place::Rom(mirror(address as usize % PROGRAM, rom));
        }
        let bank = u32::from(self.registers[BANKS + megabyte] & 7);
        match data_offset(bank << 20 | address & 0xf_ffff, sizes) {
            Some(offset) if rom > PROGRAM => Place::Rom(PROGRAM + mirror(offset, rom - PROGRAM)),
            _ => Place::Chip(EMPTY),
        }
    }

    /// Whether the memories have moved since the last call.
    pub const fn take_moved(&mut self) -> bool {
        std::mem::replace(&mut self.moved, false)
    }

    pub fn catch_up(&mut self, now: u64) {
        if let Some(clock) = &mut self.clock {
            clock.time.catch_up(now);
        }
    }

    fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.registers[at], self.registers[at + 1]])
    }

    fn set_word(&mut self, at: usize, value: u16) {
        self.registers[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    pub fn read(&mut self, memories: &Memories<'_>, register: u32, open_bus: u8) -> u8 {
        let rom = data(memories.rom.bytes(), self.registers[SIZES]);
        match register {
            0x00 => {
                self.set_word(COUNT, self.word(COUNT).wrapping_sub(1));
                self.read_tile(&rom)
            }
            0x08 | EMPTY => 0,
            0x10 => self.read_data(&rom),
            0x1a => {
                self.adjust(3, &rom);
                0
            }
            0x01..=0x0c | 0x11..=0x18 | 0x20..=0x34 => self.registers[register as usize],
            CLOCK..EMPTY => {
                let clock = self.clock.as_mut();
                clock.map_or(open_bus, |clock| clock.read(register & 3, open_bus))
            }
            _ => open_bus,
        }
    }

    pub fn write(&mut self, memories: &Memories<'_>, register: u32, value: u8) {
        let at = register as usize;
        match register {
            0x01..=0x07 | 0x09..=0x0b => {
                self.registers[at] = value & if register == 3 { 0x7f } else { 0xff };
                self.write_unpacker(at, memories);
            }
            0x11..=0x18 => self.write_data(at, value, memories),
            0x20..=0x27 => {
                self.registers[at] = value;
                match at {
                    0x25 => self.multiply(),
                    0x27 => self.divide(),
                    _ => {}
                }
            }
            0x2e => self.registers[at] = value & 1,
            0x30..=0x34 => {
                self.registers[at] = value & if at == BANKS { 0x87 } else { 7 };
                self.moved = true;
            }
            CLOCK..EMPTY => {
                if let Some(clock) = &mut self.clock {
                    clock.write(register & 3, value);
                }
            }
            _ => {}
        }
    }

    /// The table has four bytes for each picture: the kind of tile, and the address.
    fn write_unpacker(&mut self, register: usize, memories: &Memories<'_>) {
        let rom = data(memories.rom.bytes(), self.registers[SIZES]);
        match register {
            INDEX => {
                let table = &self.registers[TABLE..INDEX];
                let table = u32::from_le_bytes([table[0], table[1], table[2], 0]);
                let entry = table + u32::from(self.registers[INDEX]) * 4;
                self.mode = rom(entry) & 3;
                let address = [rom(entry + 3), rom(entry + 2), rom(entry + 1) & 0x7f, 0];
                self.address = u32::from_le_bytes(address);
            }
            UNPACK_MODE => self.registers[register] &= STEPS | SKIPS,
            // The second byte of the rows to skip starts it.
            0x06 if self.mode < 3 => {
                self.unpacker = Unpacker::new(self.mode, self.address, &rom);
                self.at = 0;
                let skips = self.registers[UNPACK_MODE] & SKIPS != 0;
                let rows = if skips { self.word(SKIPPED_ROWS) } else { 0 };
                for _ in 0..=rows {
                    self.unpacker.go_on(&rom);
                }
                self.registers[UNPACK_STATUS] |= DONE;
            }
            0x06 => self.registers[UNPACK_STATUS] &= !DONE,
            _ => {}
        }
    }

    fn read_tile(&mut self, rom: &impl Fn(u32) -> u8) -> u8 {
        if self.registers[UNPACK_STATUS] & DONE == 0 {
            return 0;
        }
        let planes = self.unpacker.planes();
        if self.at == 0 {
            let steps = self.registers[UNPACK_MODE] & STEPS != 0;
            let steps = if steps { self.registers[ROW_STEP] } else { 1 };
            for row in 0..8 {
                let bytes = self.unpacker.row();
                match planes {
                    1 => self.tile[row] = bytes[0],
                    _ => {
                        self.tile[row * 2..][..2].copy_from_slice(&bytes[..2]);
                        self.tile[row * 2 + 16..][..2].copy_from_slice(&bytes[2..]);
                    }
                }
                for _ in 0..steps {
                    self.unpacker.go_on(rom);
                }
            }
        }
        let byte = self.tile[usize::from(self.at)];
        self.at = (self.at + 1) % (8 * planes);
        byte
    }

    fn multiply(&mut self) {
        let factors = (self.word(FACTOR), self.word(OTHER_FACTOR));
        let product = if self.registers[SIGNED] != 0 {
            let (a, b) = (factors.0.cast_signed(), factors.1.cast_signed());
            (i32::from(a) * i32::from(b)).cast_unsigned()
        } else {
            u32::from(factors.0) * u32::from(factors.1)
        };
        self.registers[RESULT..RESULT + 4].copy_from_slice(&product.to_le_bytes());
        self.registers[MATH_STATUS] = 1;
    }

    /// Dividing by zero gives 0, and leaves everything.
    fn divide(&mut self) {
        let (low, high) = (self.word(FACTOR), self.word(FACTOR + 2));
        let (value, divisor) = (u32::from(high) << 16 | u32::from(low), self.word(DIVISOR));
        let (result, rest) = if self.registers[SIGNED] != 0 {
            let (value, divisor) = (value.cast_signed(), i32::from(divisor.cast_signed()));
            let result = value.checked_div(divisor).unwrap_or_default();
            let rest = value.wrapping_sub(result.wrapping_mul(divisor));
            (result.cast_unsigned(), rest.cast_unsigned())
        } else {
            let result = value.checked_div(divisor.into()).unwrap_or_default();
            (result, value - result * u32::from(divisor))
        };
        self.registers[RESULT..RESULT + 4].copy_from_slice(&result.to_le_bytes());
        self.set_word(REMAINDER, crate::bits::low_word(rest));
    }
}

impl Field for Spc7110 {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.registers,
            &mut self.mode,
            &mut self.address,
            &mut self.unpacker,
            &mut self.tile,
            &mut self.at,
        ]);
        if let Some(clock) = &mut self.clock {
            clock.transfer(state);
        }
        self.moved |= state.is_loading();
    }
}
