//! What the Super FX finds at its addresses, and when.

use super::{CACHE, Gsu, HAS_RAM, HAS_ROM, LINE, status};
use crate::cart::mirror;
use crate::chips::Memories;

/// Banks from here on are not ROM.
const AFTER_ROM: u8 = 0x60;

/// Where in the ROM an address is, for both processors: 32 KB from each of the first 64 banks, and
/// the same again in whole banks from `$40` on.
#[must_use]
pub const fn rom_offset(bank: usize, address: usize) -> Option<usize> {
    match bank {
        0x00..=0x3f => Some(bank << 15 | address & 0x7fff),
        0x40..=0x5f => Some((bank & 0x1f) << 16 | address),
        _ => None,
    }
}

/// Reads the ROM or the RAM. Other banks are empty.
pub fn read(memories: &Memories<'_>, bank: u8, address: u16) -> u8 {
    match rom_offset(bank.into(), address.into()) {
        Some(offset) => memories.rom.bytes()[mirror(offset, memories.rom.len())],
        None if bank & 0x7e == 0x70 => read_ram(memories, bank, address),
        None => 0,
    }
}

impl Gsu {
    /// Fetches a byte of the program, with the time it takes.
    pub fn fetch(&mut self, memories: &Memories<'_>, address: u16) -> u8 {
        let offset = address.wrapping_sub(self.cache_base);
        if usize::from(offset) >= CACHE {
            let buffer = if self.program_bank < AFTER_ROM {
                self.rom_ready
            } else {
                self.ram_ready
            };
            self.now = self.now.max(buffer) + self.memory_time();
            return read(memories, self.program_bank, address);
        }
        let line = offset / LINE;
        if self.cached >> line & 1 != 0 {
            self.now += self.cache_time();
        } else {
            self.fill_line(memories, line);
        }
        self.cache[usize::from(offset)]
    }

    fn fill_line(&mut self, memories: &Memories<'_>, line: u16) {
        self.copy_line(memories, line);
        self.now += u64::from(LINE) * self.memory_time();
        self.cached |= 1 << line;
    }

    pub fn copy_line(&mut self, memories: &Memories<'_>, line: u16) {
        let first = line * LINE;
        let start = self.cache_base.wrapping_add(first);
        let line = &mut self.cache[first.into()..][..LINE.into()];
        // The cache begins at a multiple of 16, so a line lies in one piece in the ROM.
        let rom = rom_offset(self.program_bank.into(), start.into())
            .map(|offset| mirror(offset, memories.rom.len()))
            .and_then(|offset| memories.rom.bytes()[offset..].first_chunk::<{ LINE as usize }>());
        if let Some(bytes) = rom {
            line.copy_from_slice(bytes);
            return;
        }
        for (byte, address) in line.iter_mut().zip(start..) {
            *byte = read(memories, self.program_bank, address);
        }
    }

    /// R14 has changed: the byte there is loaded in advance.
    pub fn load_rom(&mut self, memories: &Memories<'_>) {
        self.rom_data = read(memories, self.rom_bank, self.r[14]);
        self.rom_ready = self.now + self.memory_time();
    }

    pub fn wait_for_rom(&mut self) {
        self.now = self.now.max(self.rom_ready);
    }

    pub fn wait_for_ram(&mut self) {
        self.now = self.now.max(self.ram_ready);
    }

    pub fn load(&mut self, memories: &Memories<'_>, address: u16) -> u8 {
        self.wait_for_ram();
        read_ram(memories, self.ram_bank, address)
    }

    pub fn store(&mut self, memories: &mut Memories<'_>, address: u16, value: u8) {
        self.wait_for_ram();
        self.ram_ready = self.now + self.memory_time();
        let bank = u32::from(self.ram_bank & 1) << 16;
        memories.write_battery(bank | u32::from(address), value);
    }

    /// The next instruction needs the ROM or the RAM, and the main CPU has it.
    pub fn is_kept_waiting(&self) -> bool {
        const BOTH: u8 = HAS_ROM | HAS_RAM;
        self.screen_mode & BOTH != BOTH && {
            let op = self.next_op;
            let is_cached = usize::from(self.r[15].wrapping_sub(self.cache_base)) < CACHE;
            let is_in_rom = self.program_bank < AFTER_ROM;
            let needs_rom = !is_cached && is_in_rom || matches!(op, 0xdf | 0xef);
            let needs_ram = !is_cached && !is_in_rom
                || matches!(op, 0x30..=0x3b | 0x40..=0x4c | 0x90)
                || matches!(op, 0xa0..=0xaf | 0xf0..=0xff) && self.has(status::ALT1 | status::ALT2);
            needs_rom && self.screen_mode & HAS_ROM == 0
                || needs_ram && self.screen_mode & HAS_RAM == 0
        }
    }
}

fn read_ram(memories: &Memories<'_>, bank: u8, address: u16) -> u8 {
    let address = u32::from(bank & 1) << 16 | u32::from(address);
    memories.read_battery(address).unwrap_or(0)
}
