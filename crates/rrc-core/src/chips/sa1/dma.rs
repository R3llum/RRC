//! The SA-1 copies memory, and turns pictures that are made of pixels into tiles, which is what the
//! picture unit needs.
//!
//! A tile has its pixels spread over planes: bit 0 of the 8 pixels of a line in one byte, bit 1 in the
//! next one, and bits 2 and 3 in the same way 16 bytes further on.

use super::{CYCLE, FROM_DMA, FROM_TILES, Parts};
use crate::chips::Memories;

/// Bits of `$2230`.
const IS_ON: u8 = 0x80;
const TILES: u8 = 0x20;
/// The main CPU reads the tiles from the battery memory. Otherwise the program writes pixels.
const FROM_BATTERY: u8 = 0x10;
const TO_BATTERY: u8 = 0x04;

/// Where the byte with one bit of each pixel of a line goes.
const fn plane(line: u32, bit: u32) -> u32 {
    2 * line + (bit & 6) * 8 + (bit & 1)
}

impl Parts {
    /// Bits of a pixel, and how the tiles lie in a picture: `$2231`.
    fn pixel_bits(&self) -> u32 {
        8 >> (self.registers[0x31] & 3).min(2)
    }

    /// The last byte of the address was written: `$2237` when the target is the battery memory.
    pub fn start_dma(&mut self, memories: &mut Memories<'_>, is_last: bool) {
        let control = self.registers[0x30];
        if control & IS_ON == 0 {
            return;
        }
        if control & TILES == 0 {
            if is_last == (control & TO_BATTERY != 0) {
                self.copy(memories);
            }
        } else if control & FROM_BATTERY != 0 && !is_last {
            self.makes_tiles = true;
            self.main_flags |= FROM_TILES;
        }
    }

    fn copy(&mut self, memories: &mut Memories<'_>) {
        let control = self.registers[0x30];
        let to_battery = control & TO_BATTERY != 0;
        let (source, target) = (self.long(0x32), self.long(0x35));
        let count = u32::from(self.word(0x38));
        for step in 0..count {
            let (from, to) = (source.wrapping_add(step), target.wrapping_add(step));
            let value = match control & 3 {
                0 => memories.read_rom(self.banks(), from),
                1 => memories.read_battery(from),
                2 => Some(self.read_iram(from)),
                _ => None,
            };
            let value = value.unwrap_or(self.open_bus);
            if to_battery {
                memories.write_battery(to, value);
            } else {
                self.write_iram(to, value);
            }
        }
        let is_slow = to_battery || control & 3 == 1;
        self.now += u64::from(count) * u64::from(CYCLE) * if is_slow { 2 } else { 1 };
        self.advance(0x32, count);
        self.advance(0x35, count);
        self.flags |= FROM_DMA;
    }

    fn advance(&mut self, register: usize, count: u32) {
        let address = self.long(register).wrapping_add(count).to_le_bytes();
        self.registers[register..register + 3].copy_from_slice(&address[..3]);
    }

    /// The main CPU reads a byte of a picture in the battery memory, and gets one of a tile. With the
    /// first byte of a tile all of it is made, in the chip's own memory.
    pub fn read_tile(&mut self, memories: &Memories<'_>, address: u32) -> u8 {
        let size = 8 * self.pixel_bits();
        let target = self.long(0x35);
        let inside = address & (size - 1);
        if inside == 0 {
            self.make_tile(memories, address, target);
        }
        self.read_iram(target.wrapping_add(inside))
    }

    fn make_tile(&mut self, memories: &Memories<'_>, address: u32, target: u32) {
        let bits = self.pixel_bits();
        // The picture is 1, 2, 4... 32 tiles wide.
        let width = u32::from(self.registers[0x31] >> 2 & 7).min(5);
        let start = self.long(0x32);
        let battery = u32::try_from(memories.battery.len()).unwrap_or_default();
        let place = address.wrapping_sub(start) & battery.wrapping_sub(1);
        let tile = place / (8 * bits);
        let (row, column) = (tile >> width, tile & ((1 << width) - 1));
        let line_length = bits << width;
        for line in 0..8 {
            let from = start
                .wrapping_add((8 * row + line) * line_length)
                .wrapping_add(column * bits);
            let bytes: [u8; 8] = std::array::from_fn(|index| {
                let offset = u32::try_from(index).unwrap_or_default();
                let there = offset < bits;
                let byte = there.then(|| memories.read_battery(from.wrapping_add(offset)));
                byte.flatten().unwrap_or(0)
            });
            let pixels = u64::from_le_bytes(bytes);
            let pixel = |x: u32| (pixels >> (x * bits)).to_le_bytes()[0];
            self.write_planes(target.wrapping_add(2 * line), bits, pixel);
        }
    }

    /// Writes the planes of 8 pixels. `target` is that of the first one.
    fn write_planes(&mut self, target: u32, bits: u32, pixel: impl Fn(u32) -> u8) {
        for bit in 0..bits {
            let byte = (0..8).fold(0, |byte, x| byte << 1 | pixel(x) >> bit & 1);
            self.write_iram(target.wrapping_add(plane(0, bit)), byte);
        }
    }

    /// The program has written 8 pixels to `$2240` or `$2248`. They become a line of two tiles that are
    /// written in turns.
    pub fn finish_pixels(&mut self) {
        let control = self.registers[0x30];
        if control & (IS_ON | TILES | FROM_BATTERY) != IS_ON | TILES {
            return;
        }
        let bits = self.pixel_bits();
        let line = u32::from(self.tile_line);
        let start = self.long(0x35) & !(16 * bits - 1);
        let target = start + (line & 8) * bits + 2 * (line & 7);
        let first = 0x40 + 8 * usize::from(self.tile_line & 1);
        let mut pixels = [0; 8];
        pixels.copy_from_slice(&self.registers[first..first + 8]);
        self.write_planes(target, bits, |x| pixels[x as usize]);
        self.tile_line = (self.tile_line + 1) & 15;
    }
}
