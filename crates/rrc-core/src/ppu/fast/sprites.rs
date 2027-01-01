//! Sprites, eight pixels at a time. `ppu::sprites` is the reference.

use super::tiles::{ONES, SPREAD, two_planes};
use super::{Layer, MARGIN};
use crate::bits::low_word;
use crate::ppu::memory::Memory;
use crate::ppu::mode::Mode;
use crate::ppu::repeat::parts_of;
use crate::ppu::sprites::{MOST_SPRITES, MOST_TILES, Overflow, Sprite, data_address, sprite_at};

const FLIP_X: u8 = 0x40;
/// Lines of the largest picture.
const LINES: usize = 239;
/// An odd number with an irregular pattern of bits.
const FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;

const SPRITES: usize = 128;
/// Those that a line has no room for on the console.
const MOST_OTHERS: usize = SPRITES - MOST_SPRITES;

/// Which sprites are in each line, the one in front first.
pub struct Lists {
    lines: [[u8; MOST_SPRITES]; LINES],
    /// Those after them, `MOST_OTHERS` places for each line. Empty when nobody wants to see them.
    others: Vec<u8>,
    /// How many a line has. Without `others`, only up to one too many.
    counts: [u8; LINES],
    /// A number for each line that stands for its sprites and their order.
    keys: [u64; LINES],
    /// The sprite in front of all others when these were made.
    first: usize,
}

impl Default for Lists {
    fn default() -> Self {
        Self {
            lines: [[0; MOST_SPRITES]; LINES],
            others: Vec::new(),
            counts: [0; LINES],
            keys: [0; LINES],
            first: usize::MAX,
        }
    }
}

impl Lists {
    /// Has all sprites of a line from now on, or only as many as the console can show.
    pub fn show_all(&mut self, all: bool) {
        self.others = vec![0; if all { MOST_OTHERS * LINES } else { 0 }];
        // Makes them again.
        self.first = usize::MAX;
    }

    /// Makes the lists again when a sprite has changed.
    pub fn update(&mut self, memory: &Memory, changed: bool) {
        let first = memory.first_sprite();
        if changed || first != self.first {
            self.make(memory, first);
        }
    }

    #[inline(never)]
    fn make(&mut self, memory: &Memory, first: usize) {
        self.first = first;
        self.counts = [0; LINES];
        // A line with the same sprites may look another way when all are shown.
        self.keys = [u64::from(!self.others.is_empty()); LINES];
        for number in 0..SPRITES {
            let index = (first + number) & 127;
            let sprite = sprite_at(memory, index);
            if !sprite.is_in_line() {
                continue;
            }
            let key = sprite.key();
            for row in 0..sprite.lines {
                let line = usize::from(sprite.top.wrapping_add(row) & 0xff);
                self.add(line, index, key);
            }
        }
    }

    fn add(&mut self, line: usize, sprite: usize, key: u64) {
        let Some(count) = self.counts.get_mut(line) else {
            return;
        };
        let place = usize::from(*count);
        if let Some(place) = self.lines[line].get_mut(place) {
            [*place, ..] = sprite.to_le_bytes();
        } else if !self.others.is_empty() {
            let place = line * MOST_OTHERS + place - MOST_SPRITES;
            [self.others[place], ..] = sprite.to_le_bytes();
        } else if place > MOST_SPRITES {
            return;
        }
        *count += 1;
        self.keys[line] = (self.keys[line].rotate_left(5) ^ key).wrapping_mul(FACTOR);
    }

    pub fn key(&self, y: u16) -> u64 {
        self.keys[usize::from(y - 1)]
    }

    fn has_any(&self, y: u16) -> bool {
        self.counts[usize::from(y - 1)] > 0
    }

    fn has_too_many(&self, y: u16) -> bool {
        usize::from(self.counts[usize::from(y - 1)]) > MOST_SPRITES
    }

    /// The sprites that the console shows.
    fn usual(&self, y: u16) -> &[u8] {
        let line = usize::from(y - 1);
        &self.lines[line][..usize::from(self.counts[line]).min(MOST_SPRITES)]
    }

    /// Those behind them, if somebody wants to see them.
    fn others(&self, y: u16) -> &[u8] {
        let line = usize::from(y - 1);
        let count = usize::from(self.counts[line]).saturating_sub(MOST_SPRITES);
        let others = self.others.get(line * MOST_OTHERS..);
        others.map_or(&[], |others| &others[..count.min(others.len())])
    }
}

/// Draws the sprites of line `y`. False when there are none.
pub fn draw(
    memory: &Memory,
    mode: &Mode,
    y: u16,
    lists: &Lists,
    layer: &mut Layer,
) -> Option<Overflow> {
    if !lists.has_any(y) {
        return None;
    }
    layer.pixels.levels.fill(0);
    layer.solid = 0x0f;
    let math = memory.registers[0x31] >> 4 & 1;
    let mut draw = |sprites: &[u8], room: &mut usize| {
        sprites.iter().rev().all(|&index| {
            let sprite = sprite_at(memory, index.into());
            let row = y.wrapping_sub(1).wrapping_sub(sprite.top) & 0xff;
            let level = mode.sprites[usize::from(sprite.attributes >> 4 & 3)] << 1;
            // The first four palettes never take part in color math.
            let level = level | math & sprite.attributes >> 3;
            draw_sprite(memory, &sprite, row, level, (layer, room))
        })
    };
    // The hardware fetches the last sprite first. When there is no time left, the first ones,
    // which are in front, lose their tiles.
    let time = if lists.others.is_empty() {
        !draw(lists.usual(y), &mut { MOST_TILES })
    } else {
        draw(lists.others(y), &mut { usize::MAX });
        let mut room = usize::MAX;
        draw(lists.usual(y), &mut room);
        usize::MAX - room > MOST_TILES
    };
    Some(Overflow {
        range: lists.has_too_many(y),
        time,
    })
}

/// The parts of VRAM with the tiles of all sprites in line `y`.
pub fn parts(memory: &Memory, y: u16, lists: &Lists) -> u64 {
    let of_sprite = |&index: &u8| {
        let sprite = sprite_at(memory, index.into());
        let row = y.wrapping_sub(1).wrapping_sub(sprite.top) & 0xff;
        let address = |column| low_word(data_address(memory, &sprite, row, column, false));
        parts_of((0..sprite.width / 8).map(address))
    };
    let all = lists.usual(y).iter().chain(lists.others(y));
    all.map(of_sprite).fold(0, |all, parts| all | parts)
}

/// Draws one row of a sprite, over those that are there. False when `room` for tiles ran out.
fn draw_sprite(
    memory: &Memory,
    sprite: &Sprite,
    row: u16,
    level: u8,
    (layer, room): (&mut Layer, &mut usize),
) -> bool {
    let flipped = sprite.attributes & FLIP_X != 0;
    let table = &SPREAD[usize::from(flipped)];
    let palette = u64::from(0x80 | (sprite.attributes >> 1 & 7) << 4) * ONES;
    let level = u64::from(level) * ONES;
    let columns = sprite.width / 8;
    for column in 0..columns {
        let x = (sprite.x + 8 * column) & 511;
        if sprite.x != 256 && x >= 256 && x + 7 < 512 {
            continue;
        }
        if *room == 0 {
            return false;
        }
        *room -= 1;
        // From here on, 0 is `MARGIN` pixels to the left of the picture.
        let place = usize::from((x + 16) & 511);
        if place >= MARGIN + 256 {
            continue;
        }
        let from = if flipped {
            columns - 1 - column
        } else {
            column
        };
        let address = data_address(memory, sprite, row, from, false);
        let numbers = two_planes(table, memory.vram_at(address))
            | two_planes(table, memory.vram_at(address + 8)) << 2;
        // All bits of the bytes that are not 0.
        let solid = ((numbers + 0x0f * ONES) >> 4 & ONES) * 0xff;
        put(&mut layer.pixels.colors, place, numbers | palette, solid);
        put(&mut layer.pixels.levels, place, level, solid);
    }
    true
}

/// Stores the bytes of `value` that `mask` selects.
fn put(line: &mut [u8], place: usize, value: u64, mask: u64) {
    if let Some(bytes) = line
        .get_mut(place..)
        .and_then(|rest| rest.first_chunk_mut::<8>())
    {
        let old = u64::from_le_bytes(*bytes);
        *bytes = (old & !mask | value & mask).to_le_bytes();
    }
}
