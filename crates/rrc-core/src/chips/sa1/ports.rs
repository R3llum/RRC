//! The registers `$2200` to `$23FF`. The lower half is only written, the upper half only read. They
//! are kept as they were written, and each CPU may write its own.

use super::math::Task;
use super::timer::Settings;
use super::{FROM_MAIN, FROM_SA1, NMI, Parts, RESET};
use crate::bits::{high_byte, low_byte};
use crate::chips::Memories;

impl Parts {
    pub const fn timer_settings(&self) -> Settings {
        Settings {
            control: self.registers[0x10],
            dot: self.word(0x12),
            line: self.word(0x14),
        }
    }

    /// The main CPU writes `$2200` + `register`.
    pub fn write_main_register(&mut self, memories: &mut Memories<'_>, register: usize, value: u8) {
        if !matches!(register, 0x00..=0x08 | 0x20..=0x24 | 0x26 | 0x28 | 0x29 | 0x31..=0x37) {
            return;
        }
        let before = std::mem::replace(&mut self.registers[register], value);
        match register {
            0x00 => self.control(before, value),
            0x02 => self.main_flags &= !value,
            0x20..=0x23 => {
                self.moved |= before != value;
                self.is_mapped &= before == value;
            }
            0x26 | 0x28 => self.is_mapped &= before == value,
            0x31..=0x37 => self.write_shared(memories, register, value),
            _ => {}
        }
    }

    fn control(&mut self, before: u8, value: u8) {
        if before & !value & RESET != 0 {
            self.starts = true;
            self.registers[0x2a] = 0;
            self.is_mapped = false;
        }
        self.flags |= value & (FROM_MAIN | NMI);
        self.nmi |= value & NMI != 0;
    }

    /// Its own CPU writes `$2200` + `register`.
    pub fn write_register(&mut self, memories: &mut Memories<'_>, register: usize, value: u8) {
        if !matches!(register,
            0x09..=0x15 | 0x25 | 0x27 | 0x2a | 0x30..=0x39 | 0x3f..=0x54 | 0x58..=0x5b)
        {
            return;
        }
        let settings = self.timer_settings();
        let before = std::mem::replace(&mut self.registers[register], value);
        match register {
            0x25 if before != value => self.map_window(memories),
            0x27 | 0x2a if before != value => self.map_pages(memories),
            0x09 => self.main_flags |= value & FROM_SA1,
            0x0b => {
                self.flags &= !value;
                self.nmi &= value & NMI == 0;
            }
            0x10 | 0x12..=0x15 => {
                let after = self.timer_settings();
                self.timer.change(self.now, settings, after);
            }
            0x11 => self.timer.restart(self.now, settings),
            0x30 if value & 0x80 == 0 => self.tile_line = 0,
            0x31..=0x37 => self.write_shared(memories, register, value),
            0x47 | 0x4f => self.finish_pixels(),
            0x50 if value & 2 != 0 => self.math.result = 0,
            0x54 => self.calculate(),
            0x58 if value & 0x80 == 0 => self.go_on_in_stream(),
            0x5b => self.math.bit = 0,
            _ => {}
        }
    }

    fn write_shared(&mut self, memories: &mut Memories<'_>, register: usize, value: u8) {
        match register {
            0x31 if value & 0x80 != 0 => self.makes_tiles = false,
            0x36 | 0x37 => self.start_dma(memories, register == 0x37),
            _ => {}
        }
    }

    fn calculate(&mut self) {
        let task = Task::new(self.registers[0x50]);
        let (a, b) = (self.word(0x51), self.word(0x53));
        self.math.calculate(task, a, b);
        self.registers[0x53..0x55].fill(0);
        if task == Task::Divide {
            self.registers[0x51..0x53].fill(0);
        }
    }

    /// Skips the bits that were read. `$2258` says how many, and 0 stands for 16.
    fn go_on_in_stream(&mut self) {
        let count = match self.registers[0x58] & 0x0f {
            0 => 16,
            count => count,
        };
        let bytes = self.math.skip_bits(count);
        let address = self.long(0x59).wrapping_add(bytes.into()).to_le_bytes();
        self.registers[0x59..0x5c].copy_from_slice(&address[..3]);
    }

    /// Its own CPU reads `$2200` + `register`. `stream` is the bit stream from its current byte on.
    pub fn read_register(&mut self, register: usize, stream: u32) -> u8 {
        let result = self.math.result.to_le_bytes();
        let bits = (stream >> self.math.bit).to_le_bytes();
        match register {
            0x101 => self.flags | self.registers[0x00] & 0x0f,
            0x102 => {
                self.acted = true;
                self.latched = self.timer.latch(self.now, self.registers[0x10]);
                low_byte(self.latched[0])
            }
            0x103 => high_byte(self.latched[0]),
            0x104 => low_byte(self.latched[1]),
            0x105 => high_byte(self.latched[1]),
            0x106..=0x10a => result[register - 0x106],
            0x10b => u8::from(self.math.overflow) << 7,
            0x10c => bits[0],
            0x10d => {
                if self.registers[0x58] & 0x80 != 0 {
                    self.acted = true;
                    self.go_on_in_stream();
                }
                bits[1]
            }
            _ => 0xff,
        }
    }
}
