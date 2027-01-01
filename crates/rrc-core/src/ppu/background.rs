//! Backgrounds made of tiles.
//!
//! Follows ares, `ares/sfc/ppu-performance/background.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::line::{BACKGROUNDS, Line, Pixel, direct_color};
use super::memory::Memory;
use crate::bits::byte;

/// Bits of a word in the tile map.
const FLIP_Y: u16 = 0x8000;
const FLIP_X: u16 = 0x4000;
const FRONT: u16 = 0x2000;
/// In mode 0 each background has colors of its own.
const MODE_0_COLORS: [u8; 4] = [0, 32, 64, 96];

/// One row of a tile, ready to be read pixel by pixel.
struct Row {
    /// Each byte is one bit of the eight pixels.
    planes: u64,
    word: u16,
}

/// The settings of a background for this line.
struct Background<'a> {
    memory: &'a Memory,
    index: usize,
    /// Bits for each pixel.
    depth: u8,
    hires: bool,
    /// Tiles are 16 pixels high, and wide too outside of the hi-res modes.
    large: bool,
}

impl Background<'_> {
    const fn tile_width_bits(&self) -> u32 {
        if self.large || self.hires { 4 } else { 3 }
    }

    const fn tile_height_bits(&self) -> u32 {
        if self.large { 4 } else { 3 }
    }

    /// The word of the tile map for a point of the background.
    fn map_word(&self, x: u32, y: u32) -> u16 {
        let screen = u32::from(self.memory.registers[0x07 + self.index]);
        let (tile_x, tile_y) = (x >> self.tile_width_bits(), y >> self.tile_height_bits());
        let right = tile_x & 0x20 != 0 && screen & 1 != 0;
        let below = tile_y & 0x20 != 0 && screen & 2 != 0;
        let below_offset = if screen & 1 != 0 { 0x800 } else { 0x400 };
        let offset = (tile_y & 0x1f) << 5 | tile_x & 0x1f;
        let offset = offset + if right { 0x400 } else { 0 } + if below { below_offset } else { 0 };
        self.memory.vram_at(((screen & 0xfc) << 8) + offset)
    }

    /// The row of pixels that has the point (`x`, `y`) in it.
    fn row(&self, x: u32, y: u32) -> Row {
        let word = self.map_word(x, y);
        let (flip_x, flip_y) = (word & FLIP_X != 0, word & FLIP_Y != 0);
        let mut tile = u32::from(word & 0x3ff);
        if self.tile_width_bits() == 4 && (x & 8 != 0) != flip_x {
            tile += 1;
        }
        if self.large && (y & 8 != 0) != flip_y {
            tile += 16;
        }
        let words_in_tile = u32::from(self.depth) * 4;
        let base = u32::from(self.memory.registers[0x0b + self.index / 2]);
        let base = (base >> (4 * (self.index % 2)) & 0x0f) << 12;
        let row = if flip_y { !y & 7 } else { y & 7 };
        let address = base + tile * words_in_tile + row;
        let mut planes = 0;
        for pair in 0..u32::from(self.depth / 2) {
            planes |= u64::from(self.memory.vram_at(address + 8 * pair)) << (16 * pair);
        }
        Row { planes, word }
    }

    /// The number and the color of pixel `column` of a row.
    fn pixel(&self, row: &Row, column: u32, direct: bool) -> (u8, u16) {
        let bit = if row.word & FLIP_X != 0 {
            column
        } else {
            7 - column
        };
        let bits = row.planes.to_le_bytes().map(|plane| plane >> bit & 1);
        let number = (0..8).map(|plane| bits[plane] << plane).sum();
        let palette = byte(u32::from(row.word), 1) >> 2 & 7;
        if direct {
            return (number, direct_color(number, palette));
        }
        let first = if self.depth == 8 {
            0
        } else {
            palette << self.depth
        };
        let mode0 = self.memory.registers[0x05] & 7 == 0;
        let first = if mode0 {
            first + MODE_0_COLORS[self.index]
        } else {
            first
        };
        (
            number,
            self.memory.palette[usize::from(first.wrapping_add(number))],
        )
    }
}

/// Where the column at screen position `x` comes from, after offset per tile.
fn moved(line: &Line, index: usize, x: u32, scroll: (u32, u32)) -> (u32, u32) {
    let memory = line.memory;
    let hires = line.mode.hires;
    let (h, v) = scroll;
    let y = v.wrapping_add(line_in_background(line, index));
    let place = (x.wrapping_add(h), y);
    let column_width = if hires { 16 } else { 8 };
    let position = x.wrapping_add(h & 7);
    // The first column never moves.
    if !line.mode.offset_per_tile || position < column_width || position >= 0x8000_0000 {
        return place;
    }
    let third = Background {
        memory,
        index: 2,
        depth: 2,
        hires,
        large: memory.registers[0x05] & 0x40 != 0,
    };
    let [third_h, third_v] = memory.scroll[2].map(u32::from);
    let lookup_x = position - column_width + ((third_h & !7) << u32::from(hires));
    let valid = 0x2000 << index;
    let first = u32::from(third.map_word(lookup_x, third_v));
    let mut place = place;
    if memory.registers[0x05] & 7 == 4 {
        // Mode 4 has one word for each column. Bit 15 says which way it moves.
        if first & valid != 0 && first & 0x8000 == 0 {
            place.0 = position + (first & !7);
        } else if first & valid != 0 {
            place.1 = line_in_background(line, index).wrapping_add(first);
        }
        return place;
    }
    let second = u32::from(third.map_word(lookup_x, third_v + 8));
    if first & valid != 0 {
        place.0 = position + (first & !7);
    }
    if second & valid != 0 {
        place.1 = line_in_background(line, index).wrapping_add(second);
    }
    place
}

fn has_mosaic(memory: &Memory, index: usize) -> bool {
    memory.registers[0x06] >> index & 1 != 0
}

/// The line of the background before scrolling: after mosaic, and with both fields in hi-res.
fn line_in_background(line: &Line, index: usize) -> u32 {
    let mosaic = has_mosaic(line.memory, index);
    let interlaced = line.mode.hires && line.memory.registers[0x33] & 1 != 0;
    let mut y = u32::from(line.y);
    if interlaced {
        y = y << 1 | u32::from(line.field && !mosaic);
    }
    if mosaic {
        // Blocks that grow in the first lines begin above the picture.
        y.wrapping_sub(line.memory.mosaic_offset() << u32::from(interlaced))
    } else {
        y
    }
}

/// Draws background `index` (0 to 3) with `depth` bits for each pixel.
pub fn draw(line: &mut Line, index: usize, depth: u8) {
    let Some(screens) = line.screens(index) else {
        return;
    };
    let memory = line.memory;
    let hires = line.mode.hires;
    let large = memory.registers[0x05] >> (4 + index) & 1 != 0;
    let background = Background {
        memory,
        index,
        depth,
        hires,
        large,
    };
    let mode_number = memory.registers[0x05] & 7;
    let direct = memory.registers[0x30] & 1 != 0 && index == 0 && matches!(mode_number, 3 | 4);
    let [h, v] = memory.scroll[index].map(u32::from);
    let h = h << u32::from(hires);
    let block = if has_mosaic(memory, index) {
        memory.mosaic_size() << u32::from(hires)
    } else {
        1
    };

    let width: u32 = if hires { 512 } else { 256 };
    let mut pixels = [(0, 0, 0); 512];
    let mut x = 0u32.wrapping_sub(h & 7);
    while x.cast_signed() < width.cast_signed() {
        let (from_x, from_y) = moved(line, index, x, (h, v));
        let row = background.row(from_x, from_y);
        let priority = line.mode.backgrounds[index][usize::from(row.word & FRONT != 0)];
        for column in 0..8 {
            if let Some(pixel) = pixels[..width as usize].get_mut(x as usize) {
                let (number, color) = background.pixel(&row, column, direct);
                *pixel = (number, priority, color);
            }
            x = x.wrapping_add(1);
        }
    }
    let source = BACKGROUNDS[index];
    for x in 0..width as usize {
        let (number, priority, color) = pixels[x - x % block as usize];
        if number == 0 {
            continue;
        }
        let pixel = Pixel {
            source,
            priority,
            color,
        };
        match (hires, x & 1) {
            (false, _) => line.plot(&screens, x, pixel),
            (true, 0) => line.plot_sub(&screens, x / 2, pixel),
            (true, _) => line.plot_main(&screens, x / 2, pixel),
        }
    }
}
