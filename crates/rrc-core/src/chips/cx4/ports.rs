//! What the main CPU sees of the CX4, at `$6000` to `$7FFF`.

use super::{Cx4, FOREVER, RAM};
use crate::bits::{byte, high_byte, low_byte, word};

/// Replaces a byte of a long address.
fn set(value: &mut u32, index: usize, new: u8) {
    let mut bytes = value.to_le_bytes();
    bytes[index] = new;
    *value = u32::from_le_bytes(bytes);
}

impl Cx4 {
    #[must_use]
    pub fn read(&self, address: u32, open_bus: u8) -> u8 {
        let at = address as usize & 0xfff;
        if at < RAM {
            return self.ram[at];
        }
        let register = address & 0x3ff;
        match register {
            0x340..=0x352 => self.read_control(register),
            0x353..=0x357 | 0x359 | 0x35b..=0x35f => {
                u8::from(self.pause != 0)
                    | u8::from(self.ended) << 1
                    | u8::from(self.is_running()) << 6
                    | u8::from(self.is_busy()) << 7
            }
            0x360..=0x37f => self.vectors[register as usize & 0x1f],
            0x380..=0x3af | 0x3c0..=0x3ef => {
                let at = register & 0x3f;
                byte(self.registers.general[at as usize / 3], at % 3)
            }
            0..=0x33f => open_bus,
            _ => 0,
        }
    }

    fn read_control(&self, register: u32) -> u8 {
        match register {
            0x340..=0x342 => byte(self.dma.source, register - 0x340),
            0x343 => low_byte(self.dma.length),
            0x344 => high_byte(self.dma.length),
            0x345..=0x347 => byte(self.dma.target, register - 0x345),
            0x348 => u8::from(self.cache.page != 0),
            0x349..=0x34b => byte(self.cache.base, register - 0x349),
            0x34c => u8::from(self.cache.locked[0]) | u8::from(self.cache.locked[1]) << 1,
            0x34d => low_byte(self.start_page),
            0x34e => high_byte(self.start_page),
            0x34f => self.start,
            0x350 => self.waits,
            0x351 => self.no_irq.into(),
            _ => self.one_rom.into(),
        }
    }

    pub fn write(&mut self, address: u32, value: u8) {
        let at = address as usize & 0xfff;
        if at < RAM {
            self.ram[at] = value;
            return;
        }
        let register = address as usize & 0x3ff;
        match register {
            0x340..=0x347 => self.write_dma(register, value),
            0x348..=0x34f => self.write_program(register, value),
            0x350..=0x352 | 0x35e => self.write_options(register, value),
            0x353 => (self.stuck, self.halted) = (false, true),
            0x355 => self.pause = FOREVER,
            0x356..=0x35c => self.pause = 32 * (address & 0x3ff) - 32 * 0x355,
            0x35d => self.pause = 0,
            0x360..=0x37f => self.vectors[register & 0x1f] = value,
            0x380..=0x3af | 0x3c0..=0x3ef => {
                let at = register & 0x3f;
                set(&mut self.registers.general[at / 3], at % 3, value);
            }
            _ => {}
        }
    }

    fn write_dma(&mut self, register: usize, value: u8) {
        let dma = &mut self.dma;
        match register {
            0x340..=0x342 => set(&mut dma.source, register - 0x340, value),
            0x343 => dma.length = word(value, high_byte(dma.length)),
            0x344 => dma.length = word(low_byte(dma.length), value),
            _ => set(&mut dma.target, register - 0x345, value),
        }
        if register == 0x347 && self.halted {
            self.copies = true;
        }
    }

    fn write_program(&mut self, register: usize, value: u8) {
        match register {
            0x348 => {
                self.cache.page = usize::from(value & 1);
                if self.halted {
                    self.registers.page = self.start_page;
                    self.loads_page = true;
                }
            }
            0x349..=0x34b => set(&mut self.cache.base, register - 0x349, value),
            0x34c => self.cache.locked = [value & 1 != 0, value & 2 != 0],
            0x34d => self.start_page = word(value, high_byte(self.start_page)),
            0x34e => self.start_page = word(low_byte(self.start_page), value & 0x7f),
            _ => {
                self.start = value;
                if self.halted {
                    self.halted = false;
                    self.registers.page = self.start_page;
                    self.registers.pc = value;
                }
            }
        }
    }

    const fn write_options(&mut self, register: usize, value: u8) {
        match register {
            0x350 => self.waits = value & 0x77,
            0x351 => {
                self.no_irq = value & 1 != 0;
                if self.no_irq {
                    (self.ended, self.interrupts) = (false, false);
                }
            }
            0x352 => self.one_rom = value & 1 != 0,
            _ => self.ended = false,
        }
    }
}
