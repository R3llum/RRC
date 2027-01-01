//! The registers `$3000` to `$303F` and the cache after them, as the main CPU sees them.

use super::{CACHE, Gsu, status};
use crate::bits::{high_byte, low_byte, word};
use crate::chips::Memories;

const VERSION: u8 = 4;
/// Where the cache begins, from `$3000` on.
const CACHE_START: usize = 0x100;

impl Gsu {
    /// Where in the cache the main CPU's address is.
    fn cache_index(&self, register: usize) -> usize {
        (register - CACHE_START + usize::from(self.cache_base)) % CACHE
    }

    /// Reads `$3000` + `register`.
    pub fn read(&mut self, register: usize) -> u8 {
        let loads = if self.now < self.rom_ready {
            status::LOADS
        } else {
            0
        };
        match register {
            0x00..=0x1f => self.r[register >> 1].to_le_bytes()[register & 1],
            0x30 => low_byte(self.status | loads),
            0x31 => {
                let value = high_byte(self.status);
                self.put(status::IRQ, false);
                value
            }
            0x34 => self.program_bank,
            0x36 => self.rom_bank,
            0x3b => VERSION,
            0x3c => self.ram_bank,
            0x3e => low_byte(self.cache_base),
            0x3f => high_byte(self.cache_base),
            CACHE_START..0x300 => self.cache[self.cache_index(register)],
            _ => 0,
        }
    }

    pub fn write(&mut self, memories: &Memories<'_>, register: usize, value: u8) {
        match register {
            0x00..=0x1f => self.write_r(memories, register, value),
            0x30 => {
                let was_running = self.is_running();
                self.status = word(value, high_byte(self.status)) & status::ALL;
                if was_running && !self.is_running() {
                    self.cache_base = 0;
                    self.empty_cache();
                }
            }
            0x31 => self.status = word(low_byte(self.status), value) & status::ALL,
            0x34 => {
                self.program_bank = value & 0x7f;
                self.empty_cache();
            }
            0x37 => self.config = value,
            0x38 => self.screen_base = value,
            0x39 => self.is_fast = value & 1 != 0,
            0x3a => self.screen_mode = value,
            CACHE_START..0x300 => {
                let index = self.cache_index(register);
                self.cache[index] = value;
                self.injected = true;
                if index % 16 == 15 {
                    self.cached |= 1 << (index / 16);
                }
            }
            _ => {}
        }
    }

    /// Writing the upper half of R15 starts the program.
    fn write_r(&mut self, memories: &Memories<'_>, register: usize, value: u8) {
        let mut bytes = self.r[register >> 1].to_le_bytes();
        bytes[register & 1] = value;
        self.r[register >> 1] = u16::from_le_bytes(bytes);
        if register >> 1 == 14 {
            self.load_rom(memories);
        }
        if register == 0x1f {
            self.status |= status::GO;
        }
    }
}
