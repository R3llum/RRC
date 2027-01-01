//! Sprites, with the hardware's limits of 32 sprites and 34 tiles in a line, or without (`Reduce flicker`).
//!
//! Follows ares, `ares/sfc/ppu-performance/object.cpp` and `oam.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::line::{Line, PLAIN_SPRITE, Pixel, SPRITE};
use super::memory::Memory;
use super::window::SPRITES;
use crate::bits::word;

pub const MOST_SPRITES: usize = 32;
pub const MOST_TILES: usize = 34;
/// Width and height of small and large sprites, for each value of `$2101` bits 5 to 7.
const SIZES: [[(u16, u16); 2]; 8] = [
    [(8, 8), (16, 16)],
    [(8, 8), (32, 32)],
    [(8, 8), (64, 64)],
    [(16, 16), (32, 32)],
    [(16, 16), (64, 64)],
    [(32, 32), (64, 64)],
    [(16, 32), (32, 64)],
    [(16, 32), (32, 32)],
];
const FLIP_X: u8 = 0x40;
const FLIP_Y: u8 = 0x80;

#[derive(Clone, Copy, Default)]
pub struct Sprite {
    pub x: u16,
    /// The line before its first one.
    pub top: u16,
    /// How many lines of the picture it takes: half of `height` when they are interlaced.
    pub lines: u16,
    pub width: u16,
    height: u16,
    tile: u8,
    pub attributes: u8,
}

/// Eight pixels of a sprite.
#[derive(Clone, Copy, Default)]
struct Tile {
    x: u16,
    planes: u32,
    attributes: u8,
}

/// Whether a line had too many sprites or tiles: bits 6 and 7 of `$213E`.
#[derive(Clone, Copy, Default)]
pub struct Overflow {
    pub range: bool,
    pub time: bool,
}

impl Overflow {
    pub const fn bits(self) -> u8 {
        (self.range as u8) << 6 | (self.time as u8) << 7
    }
}

impl Sprite {
    /// The sprite is not left or right of the picture. Just past the right edge still counts.
    pub const fn is_in_line(&self) -> bool {
        self.x <= 256 || self.x + self.width > 512
    }

    /// All that decides how the sprite looks, apart from the tables of tiles.
    pub fn key(&self) -> u64 {
        let place = u64::from(self.x) | u64::from(self.top) << 16;
        let look = u64::from(self.tile) | u64::from(self.attributes) << 8;
        let size = u64::from(self.width) << 8 | u64::from(self.height);
        place | look << 32 | size << 48
    }

    /// The row of the sprite that is in line `y`.
    fn row(&self, y: u16) -> Option<u16> {
        let row = y.wrapping_sub(1).wrapping_sub(self.top) & 0xff;
        (self.is_in_line() && row < self.lines).then_some(row)
    }
}

/// Sprite `index`, from 0 to 127.
pub fn sprite_at(memory: &Memory, index: usize) -> Sprite {
    let [x, top, tile, attributes] = memory.oam.as_chunks::<4>().0[index];
    let extra = memory.oam[0x200 + index / 4] >> (2 * (index % 4));
    let size_register = memory.registers[0x01] >> 5;
    let (width, mut height) = SIZES[usize::from(size_register)][usize::from(extra >> 1 & 1)];
    let interlace = memory.registers[0x33] & 2 != 0;
    if interlace && size_register >= 6 && extra & 2 == 0 {
        height = 16;
    }
    Sprite {
        x: word(x, extra & 1),
        top: top.into(),
        lines: if interlace { height / 2 } else { height },
        width,
        height,
        tile,
        attributes,
    }
}

/// The row of the picture data, after the flip and the interlace.
fn data_row(sprite: &Sprite, row: u16, interlace: bool, field: bool) -> u16 {
    let Sprite { width, height, .. } = *sprite;
    let row = if interlace { row * 2 } else { row };
    let field = u16::from(interlace && field);
    if sprite.attributes & FLIP_Y == 0 {
        return row + field;
    }
    // The halves of a tall sprite flip by themselves.
    let last = if width == height {
        height - 1
    } else if row < width {
        width - 1
    } else {
        3 * width - 1
    };
    last.wrapping_sub(row).wrapping_sub(field)
}

/// Adds the tiles of a sprite that are in the line.
fn add_tiles(tiles: &mut Vec<Tile>, line: &Line, sprite: &Sprite) {
    let Some(row) = sprite.row(line.y) else {
        return;
    };
    let columns = sprite.width / 8;
    for column in 0..columns {
        let x = (sprite.x + 8 * column) & 511;
        if sprite.x != 256 && x >= 256 && x + 7 < 512 {
            continue;
        }
        let from = if sprite.attributes & FLIP_X != 0 {
            columns - 1 - column
        } else {
            column
        };
        let address = data_address(line.memory, sprite, row, from, line.field);
        let [low, high] = [address, address + 8].map(|address| line.memory.vram_at(address));
        tiles.push(Tile {
            x,
            planes: u32::from(low) | u32::from(high) << 16,
            attributes: sprite.attributes,
        });
    }
}

/// Where the first two bit planes of eight pixels of a sprite are. The others are 8 words further.
pub fn data_address(memory: &Memory, sprite: &Sprite, row: u16, column: u16, field: bool) -> u32 {
    let row = data_row(sprite, row, memory.registers[0x33] & 2 != 0, field) & 0xff;
    let select = u16::from(memory.registers[0x01]);
    let second_table = if sprite.attributes & 1 != 0 {
        (1 + (select >> 3 & 3)) << 12
    } else {
        0
    };
    let base = ((select & 7) << 13).wrapping_add(second_table);
    let tile = u16::from(sprite.tile);
    let tile_row = ((tile >> 4) + (row >> 3)) & 15;
    let number = tile_row << 4 | ((tile & 15) + column) & 15;
    u32::from(base.wrapping_add(number << 4)) + u32::from(row & 7)
}

/// The number and the attributes of the sprite pixel at each place. Number 0 is no sprite.
fn pixels(tiles: &[Tile]) -> [(u8, u8); 256] {
    let mut pixels = [(0, 0); 256];
    for tile in tiles {
        for column in 0..8 {
            let bit = if tile.attributes & FLIP_X != 0 {
                column
            } else {
                7 - column
            };
            let bits = tile.planes.to_le_bytes().map(|plane| plane >> bit & 1);
            let number = bits[0] | bits[1] << 1 | bits[2] << 2 | bits[3] << 3;
            let x = usize::from((tile.x + column) & 511);
            if number != 0 && x < 256 {
                pixels[x] = (number, tile.attributes);
            }
        }
    }
    pixels
}

/// Draws the sprites of a line: all of them, or as many as the console can.
pub fn draw(line: &mut Line, shows_all: bool) -> Overflow {
    let Some(screens) = line.screens(SPRITES) else {
        return Overflow::default();
    };
    let first = line.memory.first_sprite();
    let found: Vec<Sprite> = (0..128)
        .map(|number| sprite_at(line.memory, (first + number) & 127))
        .filter(|sprite| sprite.row(line.y).is_some())
        .collect();
    let (seen, others) = found.split_at(found.len().min(MOST_SPRITES));
    // The hardware fetches the last sprite first. When there is no time left, the first ones,
    // which are in front, lose their tiles.
    let mut tiles = Vec::new();
    if shows_all {
        for sprite in others.iter().rev() {
            add_tiles(&mut tiles, line, sprite);
        }
    }
    let behind = tiles.len();
    for sprite in seen.iter().rev() {
        add_tiles(&mut tiles, line, sprite);
    }
    let time = tiles.len() - behind > MOST_TILES;
    if !shows_all {
        tiles.truncate(MOST_TILES);
    }

    for (x, (number, attributes)) in pixels(&tiles).into_iter().enumerate() {
        if number == 0 {
            continue;
        }
        let palette = attributes >> 1 & 7;
        let color = line.memory.palette[usize::from(0x80 | palette << 4 | number)];
        let source = if palette < 4 { PLAIN_SPRITE } else { SPRITE };
        let priority = line.mode.sprites[usize::from(attributes >> 4 & 3)];
        line.plot(
            &screens,
            x,
            Pixel {
                source,
                priority,
                color,
            },
        );
    }
    Overflow {
        range: !others.is_empty(),
        time,
    }
}
