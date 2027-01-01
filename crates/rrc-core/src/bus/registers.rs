//! The registers inside the CPU chip, and those of the picture that the CPU can answer alone.
//!
//! Follows ares, `ares/sfc/cpu/io.cpp` and `ares/sfc/ppu-performance/io.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::SnesBus;
use super::events::{AUTO_JOYPAD, Events};
use super::joypad::Joypads;
use crate::bits::{high_byte, low_byte, word};
use crate::state::{Field, State};

/// Where in a line `$4212` shows the end and the start of the horizontal blank.
const H_BLANK_END: u64 = 3;
const H_BLANK_START: u64 = 1096;
/// The automatic reading of the joypads begins here in the first line of vertical blank, and
/// ends three lines later, a little further right: 4,224 clocks in all.
const JOYPAD_START: u64 = 256;
const JOYPAD_END: u64 = JOYPAD_START + 132;
/// Versions of the chips, as the last consoles show them.
const CPU_VERSION: u8 = 2;
const PPU2_VERSION: u8 = 3;

pub struct Registers {
    pub fast_rom: bool,
    pub interlace: bool,
    /// `$4201`. Bit 7 lets the beam position be latched.
    port: u8,
    factor: u8,
    dividend: u16,
    quotient: u16,
    /// The product, or the remainder of a division.
    product: u16,
    pub(super) wram_address: u32,
    mode7: Mode7Product,
    beam: Beam,
}

impl Default for Registers {
    fn default() -> Self {
        Self {
            fast_rom: false,
            interlace: false,
            port: 0xff,
            factor: 0xff,
            dividend: 0xffff,
            quotient: 0,
            product: 0,
            wram_address: 0,
            mode7: Mode7Product::default(),
            beam: Beam::default(),
        }
    }
}

/// `$2134`: games use the matrix of Mode 7 to multiply. Answered here, so the PPU need not catch up.
#[derive(Default)]
struct Mode7Product {
    a: u16,
    b: u8,
    latch: u8,
}

/// `$213C` and `$213D`: the position of the beam when it was last latched.
#[derive(Default)]
struct Beam {
    /// Dot and line.
    position: [u16; 2],
    /// The next read gives the high byte.
    high: [bool; 2],
    latched: bool,
    last_value: u8,
}

impl Registers {
    pub const fn set_mode7_latch(&mut self, value: u8) {
        self.mode7.latch = value;
    }

    /// Reads the joypads if the program asked for it.
    pub fn start_joypad(&self, events: &Events, joypads: &mut Joypads) {
        if events.control & AUTO_JOYPAD != 0 {
            joypads.read_all();
        }
    }

    fn divide(&mut self, divisor: u8) {
        let divisor = u16::from(divisor);
        self.quotient = self.dividend.checked_div(divisor).unwrap_or(0xffff);
        self.product = self.dividend.checked_rem(divisor).unwrap_or(self.dividend);
    }
}

impl SnesBus {
    pub(super) fn read_register(&mut self, address: u16) -> u8 {
        let open = self.open_bus;
        let registers = &self.registers;
        match address {
            0x4016 => open & 0xfc | self.joypads.next_bit(0),
            0x4017 => open & 0xe0 | 0x1c | self.joypads.next_bit(1),
            0x4210 => {
                open & 0x70 | u8::from(self.events.read_nmi_flag(self.clock.now)) << 7 | CPU_VERSION
            }
            0x4211 => open & 0x7f | u8::from(self.events.read_irq_flag(self.clock.now)) << 7,
            0x4212 => open & 0x3e | self.blanking(),
            0x4213 => registers.port,
            0x4214 => low_byte(registers.quotient),
            0x4215 => high_byte(registers.quotient),
            0x4216 => low_byte(registers.product),
            0x4217 => high_byte(registers.product),
            0x4218 => low_byte(self.joypads.read[0]),
            0x4219 => high_byte(self.joypads.read[0]),
            0x421a => low_byte(self.joypads.read[1]),
            0x421b => high_byte(self.joypads.read[1]),
            0x421c..=0x421f => 0,
            0x4300..=0x437f => self.dma.read(address).unwrap_or(open),
            _ => open,
        }
    }

    /// `$4212`: the blanks, and whether the joypads are being read.
    fn blanking(&self) -> u8 {
        let position = self.clock.position();
        let last_line = self.events.last_line;
        let reading = self.events.control & AUTO_JOYPAD != 0
            && self.clock.now >= self.clock.time_of(last_line, JOYPAD_START)
            && self.clock.now < self.clock.time_of(last_line + 3, JOYPAD_END);
        let horizontal =
            u64::from(position.clock) < H_BLANK_END || u64::from(position.clock) >= H_BLANK_START;
        let vertical = position.line >= last_line;
        u8::from(vertical) << 7 | u8::from(horizontal) << 6 | u8::from(reading)
    }

    /// When `$4212` first changes after `start`, which is in this frame.
    pub(super) fn next_blanking(&self, start: u64) -> u64 {
        let line = self.clock.position_at(start).line;
        let last_line = self.events.last_line;
        [
            self.clock.time_of(line, H_BLANK_END),
            self.clock.time_of(line, H_BLANK_START),
            self.clock.time_of(line + 1, 0),
            self.clock.time_of(last_line, JOYPAD_START),
            self.clock.time_of(last_line + 3, JOYPAD_END),
        ]
        .into_iter()
        .filter(|&time| time > start)
        .min()
        .unwrap_or(start)
    }

    pub(super) fn write_register(&mut self, address: u16, value: u8) {
        let registers = &mut self.registers;
        let (clock, events) = (&self.clock, &mut self.events);
        match address {
            0x4016 => self.joypads.set_strobe(value & 1 != 0),
            0x4200 => events.set_control(clock, value),
            0x4201 => {
                let falls = registers.port & !value & 0x80 != 0;
                registers.port = value;
                if falls {
                    self.latch_beam();
                }
            }
            0x4202 => registers.factor = value,
            0x4203 => {
                registers.product = u16::from(registers.factor) * u16::from(value);
                registers.quotient = u16::from(value);
            }
            0x4204 => registers.dividend = word(value, high_byte(registers.dividend)),
            0x4205 => registers.dividend = word(low_byte(registers.dividend), value),
            0x4206 => registers.divide(value),
            0x4207 => events.change_timer(clock, |e| e.h_time = word(value, high_byte(e.h_time))),
            0x4208 => {
                events.change_timer(clock, |e| e.h_time = word(low_byte(e.h_time), value & 1))
            }
            0x4209 => events.change_timer(clock, |e| e.v_time = word(value, high_byte(e.v_time))),
            0x420a => {
                events.change_timer(clock, |e| e.v_time = word(low_byte(e.v_time), value & 1))
            }
            0x420b => self.run_dma(value),
            0x420c => {
                self.dma.enable_hdma(clock, value);
                self.plan_hdma();
            }
            0x420d => self.set_rom_speed(value & 1 != 0),
            0x4300..=0x437f => {
                self.ppu.let_go();
                self.dma.write(address, value);
            }
            _ => {}
        }
    }

    fn set_rom_speed(&mut self, fast: bool) {
        if self.registers.fast_rom != fast {
            self.registers.fast_rom = fast;
            self.map_pages();
        }
    }

    pub(super) fn read_wram_port(&mut self) -> u8 {
        let address = self.registers.wram_address;
        self.registers.wram_address = (address + 1) & 0x1_ffff;
        self.space.wram()[address as usize]
    }

    /// `$2180-$2183`
    pub(super) fn write_wram_port(&mut self, register: u8, value: u8) {
        let address = self.registers.wram_address;
        let byte = u32::from(value);
        self.registers.wram_address = match register {
            0x80 => {
                self.space.wram_mut()[address as usize] = value;
                (address + 1) & 0x1_ffff
            }
            0x81 => address & 0x1_ff00 | byte,
            0x82 => address & 0x1_00ff | byte << 8,
            _ => address & 0x0_ffff | (byte & 1) << 16,
        };
    }

    /// Keeps what the CPU's side must know of a write to the picture.
    #[inline]
    pub(super) fn watch_picture(&mut self, register: u8, value: u8) {
        if matches!(register, 0x0d | 0x0e | 0x1b..=0x20 | 0x33) {
            self.take_from_picture(register, value);
        }
    }

    /// Of its own, as few writes need it.
    #[inline(never)]
    pub(super) fn take_from_picture(&mut self, register: u8, value: u8) {
        let mode7 = &mut self.registers.mode7;
        match register {
            0x0d | 0x0e | 0x1d..=0x20 => mode7.latch = value,
            0x1b => mode7.a = word(std::mem::replace(&mut mode7.latch, value), value),
            0x1c => (mode7.latch, mode7.b) = (value, value),
            0x33 => {
                self.registers.interlace = value & 1 != 0;
                let last_line = if value & 4 != 0 { 240 } else { 225 };
                self.events.set_last_line(&self.clock, last_line);
                self.picture_line_until = 0;
                self.plan_hdma();
                self.plan_hold();
            }
            _ => {}
        }
    }

    /// Whether reading `$2137` latches the beam, and `$213D` gives the low byte of its line next.
    #[must_use]
    pub const fn shows_line(&self) -> bool {
        self.registers.port & 0x80 != 0 && !self.line_high()
    }

    /// Whether `$213D` gives the high byte next.
    #[must_use]
    pub const fn line_high(&self) -> bool {
        self.registers.beam.high[1]
    }

    /// Makes `$213D` give the low or the high byte next.
    pub const fn set_line_high(&mut self, is_high: bool) {
        self.registers.beam.high[1] = is_high;
    }

    fn latch_beam(&mut self) {
        let position = self.clock.position();
        self.registers.beam.position = [position.clock / 4, position.line];
        self.registers.beam.latched = true;
    }

    /// `$2134-$213F`
    pub(super) fn read_picture(&mut self, register: u8) -> u8 {
        match register {
            0x34..=0x36 => {
                let mode7 = &self.registers.mode7;
                let product = i32::from(mode7.a.cast_signed()) * i32::from(mode7.b.cast_signed());
                product.to_le_bytes()[usize::from(register - 0x34)]
            }
            0x37 => {
                if self.registers.port & 0x80 != 0 {
                    self.latch_beam();
                }
                self.open_bus
            }
            0x3c | 0x3d => self.read_beam(usize::from(register - 0x3c)),
            0x3f => self.read_status(),
            _ => self.ppu.read(register),
        }
    }

    fn read_beam(&mut self, axis: usize) -> u8 {
        let beam = &mut self.registers.beam;
        let value = beam.position[axis];
        // The high byte has one bit. The others keep what this chip showed last.
        let high = beam.high[axis];
        beam.high[axis] = !high;
        beam.last_value = if high {
            beam.last_value & 0xfe | high_byte(value)
        } else {
            low_byte(value)
        };
        beam.last_value
    }

    fn read_status(&mut self) -> u8 {
        let beam = &mut self.registers.beam;
        beam.high = [false; 2];
        let held = self.registers.port & 0x80 == 0;
        let latched = held || std::mem::take(&mut beam.latched);
        beam.last_value = beam.last_value & 0x20
            | PPU2_VERSION
            | u8::from(self.clock.is_pal()) << 4
            | u8::from(latched) << 6
            | u8::from(self.clock.field) << 7;
        beam.last_value
    }
}

impl Field for Registers {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.fast_rom,
            &mut self.interlace,
            &mut self.port,
            &mut self.factor,
            &mut self.dividend,
            &mut self.quotient,
            &mut self.product,
            &mut self.wram_address,
            &mut self.mode7,
            &mut self.beam,
        ]);
    }
}

impl Field for Mode7Product {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.a, &mut self.b, &mut self.latch]);
    }
}

impl Field for Beam {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.position,
            &mut self.high,
            &mut self.latched,
            &mut self.last_value,
        ]);
    }
}
