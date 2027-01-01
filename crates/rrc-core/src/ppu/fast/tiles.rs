//! Backgrounds made of tiles. `ppu::background` is the reference.
//!
//! One kind of work comes after the other for all tiles of a line: where they are in the map, what is there,
//! where their pixels are, and what those are. The compiler does the first and the third with NEON, and the
//! loads of the others do not wait for each other. At last `planes` makes pixels of the words.

use super::planes::{self, Look, TILES, Words};
use super::{Layer, MARGIN, Pixels};
use crate::bits::low_word;
use crate::ppu::memory::Memory;
use crate::ppu::mode::Mode;
use crate::ppu::repeat::{SCROLL, parts_of};

/// Every byte is 1.
pub const ONES: u64 = 0x0101_0101_0101_0101;
/// Tiles in a row of one screen.
const SCREEN: usize = 32;

/// For a byte of one bit plane, a byte for each of its eight pixels: 0 or 1. The leftmost pixel is
/// the first byte. The second table is for tiles that are flipped.
pub static SPREAD: [[u64; 256]; 2] = [spread(false), spread(true)];

const fn spread(flipped: bool) -> [u64; 256] {
    let mut table = [0; 256];
    let mut plane = 0;
    while plane < 256 {
        let mut pixel = 0;
        while pixel < 8 {
            let bit = if flipped { pixel } else { 7 - pixel };
            table[plane] |= (plane as u64 >> bit & 1) << (8 * pixel);
            pixel += 1;
        }
        plane += 1;
    }
    table
}

/// Eight pixels from a word that holds two of their bit planes.
#[inline]
pub fn two_planes(table: &[u64; 256], word: u16) -> u64 {
    let [low, high] = word.to_le_bytes();
    table[usize::from(low)] | table[usize::from(high)] << 1
}

/// All bits set for 1, none for 0. Without a branch the compiler does many at once.
const fn all_bits(bit: u16) -> u16 {
    0u16.wrapping_sub(bit)
}

/// Whether background `index` has tiles of 16 by 16 pixels.
fn is_large(memory: &Memory, index: usize) -> bool {
    memory.registers[0x05] >> (4 + index) & 1 != 0
}

/// Something for each tile of a line. More than 33 are not seen.
type Tiles = [u16; TILES];

/// The pixel of the background at the left end of each tile.
struct Places {
    x: Tiles,
    y: Tiles,
}

impl Places {
    /// Tiles next to each other, from `x` on.
    fn row(x: u16, y: u16) -> Self {
        let mut across = [0; TILES];
        for (place, column) in across.iter_mut().zip(0..) {
            *place = (x & !7) + 8 * column;
        }
        Self {
            x: across,
            y: [y; TILES],
        }
    }
}

/// The settings of a background. Tiles that are `WIDE` or `TALL` have 16 pixels in that direction, and are drawn as
/// small ones. Addresses go on at 0 after the last one, so their highest bits do not matter.
struct Background<'a, const WIDE: bool, const TALL: bool> {
    vram: &'a [u16; 0x8000],
    /// Where its map begins.
    map: u16,
    /// How far the right and the lower screens are from there.
    right: u16,
    below: u16,
    /// Where its tiles begin.
    tiles: u16,
}

impl<'a, const WIDE: bool, const TALL: bool> Background<'a, WIDE, TALL> {
    /// Pixels of a tile, as a power of two.
    const WIDTH: u32 = if WIDE { 4 } else { 3 };
    const HEIGHT: u32 = if TALL { 4 } else { 3 };

    fn new(memory: &'a Memory, index: usize) -> Self {
        let tiles = u16::from(memory.registers[0x0b + index / 2]) >> (4 * (index % 2)) & 0x0f;
        let screen = memory.registers[0x07 + index];
        let screens = [[0, 0], [0x400, 0], [0, 0x400], [0x400, 0x800]];
        let [right, below] = screens[usize::from(screen & 3)];
        Self {
            vram: &memory.vram,
            map: u16::from(screen & 0xfc) << 8,
            right,
            below,
            tiles: tiles << 12,
        }
    }

    /// One word or more for each of the first `count` tiles, always 8 words after the last one. None of
    /// their addresses may have bit 3 or 4 set if a second or a third word follows.
    fn look_up<const WORDS: usize>(&self, addresses: &Tiles, count: usize) -> [Tiles; WORDS] {
        let mut words = [[0; TILES]; WORDS];
        for at in 0..count.min(TILES) {
            let address = usize::from(addresses[at] & 0x7fff);
            for (index, words) in words.iter_mut().enumerate() {
                words[at] = self.vram[address | (8 * index)];
            }
        }
        words
    }

    /// Where the rows of the map are for line `y` in the left and in the right screen.
    fn rows(&self, y: u16) -> [u16; 2] {
        let down = y >> Self::HEIGHT;
        let below = self.below & all_bits(down >> 5 & 1);
        let left = self.map.wrapping_add(below) | (down & 0x1f) << 5;
        [left, left.wrapping_add(self.right)]
    }

    /// The words of the map for tiles next to each other, from `x` on.
    fn map_row(&self, x: u16, y: u16) -> Tiles {
        let screens = self.vram.as_chunks::<SCREEN>().0;
        let rows = self.rows(y);
        let [left, right] = rows.map(|row| screens[usize::from(row >> 5 & 0x3ff)]);
        // To the right of the right screen comes the left one again.
        let mut around = [0; 4 * SCREEN];
        for (part, screen) in around
            .as_chunks_mut()
            .0
            .iter_mut()
            .zip([left, right, left, right])
        {
            *part = screen;
        }
        let first = &around[usize::from(x >> Self::WIDTH & 0x3f)..];
        if !WIDE {
            return *first.first_chunk().unwrap_or(&[0; TILES]);
        }
        let mut twice = [0; TILES + 2];
        for (two, &word) in twice.as_chunks_mut().0.iter_mut().zip(first) {
            *two = [word; 2];
        }
        *twice[usize::from(x >> 3 & 1)..]
            .first_chunk()
            .unwrap_or(&[0; TILES])
    }

    /// The words of the map for tiles in any place.
    fn map_words(&self, places: &Places, count: usize) -> Tiles {
        let [words] = self.look_up(&self.map_addresses(places), count);
        words
    }

    /// Where the words of the map are for tiles in any place.
    fn map_addresses(&self, places: &Places) -> Tiles {
        let mut addresses = [0; TILES];
        for ((address, &x), &y) in addresses.iter_mut().zip(&places.x).zip(&places.y) {
            let [across, down] = [x >> Self::WIDTH, y >> Self::HEIGHT];
            let screen = (self.right & all_bits(across >> 5 & 1))
                .wrapping_add(self.below & all_bits(down >> 5 & 1));
            let place = (down & 0x1f) << 5 | across & 0x1f;
            *address = self.map.wrapping_add(screen).wrapping_add(place);
        }
        addresses
    }

    /// The parts of VRAM that a line reads, with `size` words in a tile, as a power of two. `is_double`: two tiles
    /// next to each other make one.
    fn parts(&self, Start { x, y, places }: Start, size: u32, is_double: bool) -> u64 {
        let (map, from_map) = match &places {
            Some(places) => {
                let words = self.map_words(places, TILES);
                (words, parts_of(self.map_addresses(places)))
            }
            None => (self.map_row(x, y), parts_of(self.rows(y))),
        };
        let places = places.unwrap_or_else(|| Places::row(x, y));
        // All words of a tile are in the same part.
        let tiles = self.tile_addresses(&places, &map, size);
        let second = is_double.then(|| parts_of(next_tiles(&tiles, size)));
        from_map | parts_of(tiles) | second.unwrap_or(0)
    }

    fn parts_if_empty_of(&self, start: Start, depth: u8, is_double: bool) -> Option<u64> {
        match depth {
            2 => self.parts_if_empty::<1>(start, is_double),
            4 => self.parts_if_empty::<2>(start, is_double),
            _ => self.parts_if_empty::<4>(start, is_double),
        }
    }

    /// The same for tiles next to each other, or `None` if any of their pixels is seen.
    fn parts_if_empty<const PAIRS: usize>(
        &self,
        Start { x, y, .. }: Start,
        is_double: bool,
    ) -> Option<u64> {
        let map = self.map_row(x, y);
        let count = 32 + usize::from(x & 7 != 0);
        let size = 3 + PAIRS.trailing_zeros();
        let tiles = self.tile_addresses(&Places::row(x, y), &map, size);
        let second = is_double.then(|| next_tiles(&tiles, size));
        let mut parts = parts_of(self.rows(y));
        for addresses in std::iter::once(tiles).chain(second) {
            let planes = self.look_up(&addresses, count);
            if !planes::is_empty(&Words::<PAIRS> { map, planes }) {
                return None;
            }
            parts |= parts_of(addresses.into_iter().take(count));
        }
        Some(parts)
    }

    /// Where the first two planes of each tile are, with `size` words in a tile, as a power of two.
    fn tile_addresses(&self, places: &Places, map: &Tiles, size: u32) -> Tiles {
        let mut addresses = [0; TILES];
        let places = places.x.iter().zip(&places.y);
        for ((address, &word), (&x, &y)) in addresses.iter_mut().zip(map).zip(places) {
            let [flip_x, flip_y] = [word >> 14 & 1, word >> 15];
            let mut tile = word & 0x3ff;
            if WIDE {
                tile += x >> 3 & 1 ^ flip_x;
            }
            if TALL {
                tile += 16 * (y >> 3 & 1 ^ flip_y);
            }
            let line = y & 7 ^ 7 & all_bits(flip_y);
            *address = self.tiles.wrapping_add(tile << size).wrapping_add(line);
        }
        addresses
    }
}

/// Where the tiles after these are, with `size` words in a tile, as a power of two.
fn next_tiles(addresses: &Tiles, size: u32) -> Tiles {
    addresses.map(|address| address.wrapping_add(1 << size))
}

/// Offset per tile: where the third background moves each column to. All lines have it in common until
/// something changes that it is made of.
pub struct Moves {
    /// What it was made of: the scrolls of this background and the third one, two registers, and VRAM.
    from: Option<([[u16; 2]; 2], [u8; 2], u64)>,
    x: Tiles,
    /// What to add to the line.
    down: Tiles,
}

impl Default for Moves {
    fn default() -> Self {
        Self {
            from: None,
            x: [0; TILES],
            down: [0; TILES],
        }
    }
}

impl Moves {
    fn update(&mut self, memory: &Memory, index: usize) {
        let scrolls = [memory.scroll[index], memory.scroll[2]];
        let registers = [memory.registers[0x05], memory.registers[0x09]];
        let from = Some((scrolls, registers, memory.vram_contents()));
        if self.from != from {
            self.from = from;
            if is_large(memory, 2) {
                self.find::<true>(memory, index);
            } else {
                self.find::<false>(memory, index);
            }
        }
    }

    /// The first column never moves.
    #[inline(never)]
    fn find<const LARGE: bool>(&mut self, memory: &Memory, index: usize) {
        let third = Background::<LARGE, LARGE>::new(memory, 2);
        let [h, v] = memory.scroll[index].map(|scroll| scroll & SCROLL);
        let [third_h, third_v] = memory.scroll[2].map(|scroll| scroll & SCROLL);
        let mut across = third.map_row(third_h, third_v);
        let mut down = across;
        if memory.registers[0x05] & 7 == 4 {
            // Mode 4 has one word for each column. Bit 15 says which way it moves.
            for (across, down) in across.iter_mut().zip(&mut down) {
                let is_down = all_bits(*across >> 15);
                (*across, *down) = (*across & !is_down, *down & is_down);
            }
        } else {
            down = third.map_row(third_h, third_v + 8);
        }
        self.x = Places::row(h, 0).x;
        self.down = [v; TILES];
        let bit = 13 + index;
        for ((column, x), across) in (1..).zip(&mut self.x[1..]).zip(across) {
            let moves = all_bits(across >> bit & 1);
            *x = 8 * column + ((across & SCROLL & moves | h & !moves) & !7);
        }
        for (to, down) in self.down[1..].iter_mut().zip(down) {
            let moves = all_bits(down >> bit & 1);
            *to = down & SCROLL & moves | v & !moves;
        }
    }

    /// The places in line `y` of the picture, after mosaic.
    fn places(&self, y: u16) -> Places {
        Places {
            x: self.x,
            y: self.down.map(|down| y.wrapping_add(down)),
        }
    }
}

const fn has_mosaic(memory: &Memory, index: usize) -> bool {
    memory.registers[0x06] >> index & 1 != 0
}

/// Where a line of a background begins, and where its columns are if they do not follow each other.
struct Start {
    x: u16,
    y: u16,
    places: Option<Places>,
}

impl Start {
    #[allow(
        clippy::inline_always,
        reason = "the compiler leaves it out because `parts` needs it too, and then `draw` has to copy \
                  all places"
    )]
    #[inline(always)]
    fn new(memory: &Memory, mode: &Mode, y: u16, index: usize, moves: &mut Moves) -> Self {
        let [h, v] = memory.scroll[index].map(|scroll| scroll & SCROLL);
        let y = if has_mosaic(memory, index) {
            // Blocks that grow in the first lines begin above the picture.
            y.wrapping_sub(low_word(memory.mosaic_offset()))
        } else {
            y
        };
        let places = mode.offset_per_tile.then(|| {
            moves.update(memory, index);
            moves.places(y)
        });
        Self {
            x: h,
            y: y.wrapping_add(v),
            places,
        }
    }
}

/// The parts of VRAM that a background read in the last line that was asked for. Most lines are in the
/// same row of tiles as the one before, and those read the same parts.
#[derive(Default)]
pub struct Noted {
    /// The row and what it depends on, and VRAM.
    of: Option<([u8; 5], u64)>,
    parts: u64,
}

/// The parts of VRAM that `draw` reads for the same line.
pub fn parts(
    memory: &Memory,
    mode: &Mode,
    y: u16,
    (index, depth): (usize, u8),
    layer: &mut Layer,
) -> u64 {
    let start = Start::new(memory, mode, y, index, &mut layer.moves);
    if start.places.is_some() {
        return find_parts(memory, mode, (index, depth), start);
    }
    let registers = &memory.registers;
    // All backgrounds repeat after 1,024 pixels, so the low byte is enough.
    let [x, y] = [start.x, start.y].map(|place| (place >> 3).to_le_bytes()[0]);
    let [mode_and_sizes, map] = [registers[0x05], registers[0x07 + index]];
    let tiles = registers[0x0b + index / 2];
    let of = Some(([x, y, mode_and_sizes, map, tiles], memory.vram_contents()));
    if layer.noted.of != of {
        let parts = find_parts(memory, mode, (index, depth), start);
        layer.noted = Noted { of, parts };
    }
    layer.noted.parts
}

fn find_parts(memory: &Memory, mode: &Mode, (index, depth): (usize, u8), start: Start) -> u64 {
    let size = 2 + depth.ilog2();
    let is_double = mode.hires;
    let own = match (is_large(memory, index), is_double) {
        (true, false) => Background::<true, true>::new(memory, index).parts(start, size, is_double),
        (true, true) => Background::<false, true>::new(memory, index).parts(start, size, is_double),
        (false, _) => Background::<false, false>::new(memory, index).parts(start, size, is_double),
    };
    if !mode.offset_per_tile {
        return own;
    }
    let [_, third_v] = memory.scroll[2].map(|scroll| scroll & SCROLL);
    let [first, second] = [third_v, third_v + 8].map(|y| {
        parts_of(if is_large(memory, 2) {
            Background::<true, true>::new(memory, 2).rows(y)
        } else {
            Background::<false, false>::new(memory, 2).rows(y)
        })
    });
    own | first | second
}

/// The parts of VRAM that `draw` reads for the same line, or `None` if it would draw anything.
pub fn parts_if_empty(
    memory: &Memory,
    mode: &Mode,
    y: u16,
    (index, depth): (usize, u8),
    moves: &mut Moves,
) -> Option<u64> {
    let start = Start::new(memory, mode, y, index, moves);
    let is_double = mode.hires;
    match (is_large(memory, index), is_double) {
        (true, false) => {
            Background::<true, true>::new(memory, index).parts_if_empty_of(start, depth, is_double)
        }
        (true, true) => {
            Background::<false, true>::new(memory, index).parts_if_empty_of(start, depth, is_double)
        }
        (false, _) => Background::<false, false>::new(memory, index)
            .parts_if_empty_of(start, depth, is_double),
    }
}

/// Draws a background of `depth` bits for each pixel into `layer`. False, and nothing is drawn, if no
/// pixel of the line is seen.
///
/// A function of its own, so that the caller stays small enough for the compiler to build it into its caller.
#[inline(never)]
pub fn draw(memory: &Memory, mode: &Mode, y: u16, index: usize, layer: &mut Layer) -> bool {
    let crate::ppu::mode::Layer::Tiles(depth) = mode.layers[index] else {
        return false;
    };
    let mode_0 = memory.registers[0x05] & 7 == 0;
    let math = memory.registers[0x31] >> index & 1;
    let look = Look {
        first: if mode_0 { [0, 32, 64, 96][index] } else { 0 },
        colors: if depth == 8 { 0 } else { 1 << depth },
        levels: mode.backgrounds[index].map(|priority| priority << 1 | math),
    };
    let from = Start::new(memory, mode, y, index, &mut layer.moves);
    layer.solid = [0x03, 0x0f, 0xff][usize::from(depth / 4)];
    if mode.hires {
        return draw_double(memory, (index, depth), from, look, layer);
    }
    let columns = match (depth, is_large(memory, index)) {
        (2, false) => columns::<1, false>,
        (2, true) => columns::<1, true>,
        (4, false) => columns::<2, false>,
        (4, true) => columns::<2, true>,
        (_, false) => columns::<4, false>,
        (_, true) => columns::<4, true>,
    };
    if !columns(memory, index, from, look, &mut layer.pixels) {
        return false;
    }
    if has_mosaic(memory, index) {
        spread_blocks(&mut layer.pixels, memory.mosaic_size() as usize);
    }
    true
}

/// Draws a background with two pixels where the others have one. The sub screen has the first of each two.
fn draw_double(
    memory: &Memory,
    (index, depth): (usize, u8),
    from: Start,
    look: Look,
    layer: &mut Layer,
) -> bool {
    let columns = match (depth, is_large(memory, index)) {
        (2, false) => double_columns::<1, false>,
        (2, true) => double_columns::<1, true>,
        (_, false) => double_columns::<2, false>,
        (_, true) => double_columns::<2, true>,
    };
    if !columns(memory, index, from, look, layer) {
        return false;
    }
    if has_mosaic(memory, index) {
        // A block begins with the first of two pixels, and that fills both screens.
        spread_blocks(&mut layer.first, memory.mosaic_size() as usize);
        layer.pixels.colors = layer.first.colors;
        layer.pixels.levels = layer.first.levels;
    }
    true
}

/// Every second bit of both bytes, in their lower halves.
const fn every_second(word: u16) -> u16 {
    let word = word & 0x5555;
    let word = (word | word >> 1) & 0x3333;
    (word | word >> 2) & 0x0f0f
}

/// As `columns`, for tiles that are 16 half pixels wide. Each screen gets every second one, and those are like a
/// tile of 8 pixels.
fn double_columns<const PAIRS: usize, const TALL: bool>(
    memory: &Memory,
    index: usize,
    Start { x, y, .. }: Start,
    look: Look,
    layer: &mut Layer,
) -> bool {
    let background = Background::<false, TALL>::new(memory, index);
    let count = 32 + usize::from(x & 7 != 0);
    let map = background.map_row(x, y);
    let size = 3 + PAIRS.trailing_zeros();
    let addresses = background.tile_addresses(&Places::row(x, y), &map, size);
    let left = background.look_up(&addresses, count);
    let right = background.look_up(&next_tiles(&addresses, size), count);
    let is_empty = |planes| planes::is_empty(&Words::<PAIRS> { map, planes });
    if is_empty(left) && is_empty(right) {
        return false;
    }
    let mut screens = [[[0; TILES]; PAIRS]; 2];
    for pair in 0..PAIRS {
        for at in 0..TILES {
            let [left, right] = [left[pair][at], right[pair][at]];
            let [first, second] =
                [1, 0].map(|bit| every_second(left >> bit) << 4 | every_second(right >> bit));
            // The other way round, the last pixel is the first one.
            let other = (first ^ second) & all_bits(map[at] >> 14 & 1);
            screens[0][pair][at] = first ^ other;
            screens[1][pair][at] = second ^ other;
        }
    }
    for (planes, pixels) in screens
        .into_iter()
        .zip([&mut layer.first, &mut layer.pixels])
    {
        let Pixels { colors, levels } = pixels;
        if let (Some(colors), Some(levels)) = (planes::place(colors, x), planes::place(levels, x)) {
            planes::draw(&Words::<PAIRS> { map, planes }, look, [colors, levels]);
        }
    }
    true
}

/// Draws all columns, from pixel `x` in line `y` of the background on, unless `places` says where they are.
/// False, and nothing is drawn, if all their pixels have the number 0: a third of all lines of backgrounds
/// are like that.
fn columns<const PAIRS: usize, const LARGE: bool>(
    memory: &Memory,
    index: usize,
    Start { x, y, places }: Start,
    look: Look,
    pixels: &mut Pixels,
) -> bool {
    let background = Background::<LARGE, LARGE>::new(memory, index);
    // Not a constant: the compiler would make one long piece of all steps, which needs too many registers.
    let count = 32 + usize::from(x & 7 != 0);
    let map = match &places {
        Some(places) => background.map_words(places, count),
        None => background.map_row(x, y),
    };
    let is_row = places.is_none();
    let places = places.unwrap_or_else(|| Places::row(x, y));
    // A pair of planes has 8 words.
    let addresses = background.tile_addresses(&places, &map, 3 + PAIRS.trailing_zeros());
    let planes = background.look_up(&addresses, count);
    let words = Words::<PAIRS> { map, planes };
    // Columns that move are almost never all empty, so the question does not pay there.
    if is_row && planes::is_empty(&words) {
        return false;
    }
    let Pixels { colors, levels } = pixels;
    if let (Some(colors), Some(levels)) = (planes::place(colors, x), planes::place(levels, x)) {
        planes::draw(&words, look, [colors, levels]);
    }
    true
}

/// The largest block of the mosaic.
const LARGEST: usize = 16;

/// Horizontal mosaic: the first pixel of each block fills it. Some games switch it on with blocks of one
/// pixel.
pub fn spread_blocks(pixels: &mut Pixels, size: usize) {
    if size == 1 {
        return;
    }
    for line in [&mut pixels.colors, &mut pixels.levels] {
        let line = &mut line[MARGIN..MARGIN + 256];
        // Each block is written as if it was one of the largest, and the next one goes over the rest.
        let mut spread = [0; 256 + LARGEST];
        for (start, &first) in line.iter().enumerate().step_by(size) {
            spread[start..start + LARGEST].copy_from_slice(&[first; LARGEST]);
        }
        line.copy_from_slice(&spread[..256]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ppu::mode;

    fn set_word(memory: &mut Memory, address: u16, word: u16) {
        let bytes = [address, word].map(u16::to_le_bytes).concat();
        for (register, value) in (0x16..).zip(bytes) {
            memory.write(0, register, value);
        }
    }

    /// All tiles have the last number in one part of VRAM, and so their right halves are in the next one.
    #[test]
    fn both_halves_of_a_wide_tile_count_as_read() {
        let mut memory = Memory::default();
        memory.write(0, 0x00, 0x80);
        memory.write(0, 0x05, 0x05);
        memory.write(0, 0x0b, 0x01);
        memory.write(0, 0x15, 0x80);
        for address in 0..0x800 {
            set_word(&mut memory, address, 0x1f);
        }
        let mode = mode::current(0x05, 0);
        let parts = 1 | 1 << 8 | 1 << 9;
        let mut layer = Layer::default();
        assert_eq!(super::parts(&memory, mode, 0, (0, 4), &mut layer), parts);
        let empty =
            |memory: &Memory| super::parts_if_empty(memory, mode, 0, (0, 4), &mut Moves::default());
        assert_eq!(empty(&memory), Some(parts));
        set_word(&mut memory, 0x1200, 1);
        assert_eq!(empty(&memory), None);
    }

    /// The numbers of the tiles are the same in each row of the map, and others in the next one.
    #[test]
    fn the_parts_noted_for_a_row_are_right_after_every_change() {
        let mut memory = Memory::default();
        memory.write(0, 0x00, 0x80);
        memory.write(0, 0x15, 0x80);
        for address in 0..0x8000_u16 {
            let tile = (address >> 5).wrapping_mul(0x2f1) & 0x3ff;
            set_word(&mut memory, address, tile);
        }
        let mut random = 1_u32;
        let mut below = |end: u16| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low_word(random >> 16) % end
        };
        let (mut y, mut layer, mut before, mut changes) = (0, Layer::default(), 0, 0);
        // With small and with large tiles.
        let modes = [0x01, 0x21, 0x03, 0x23, 0x00, 0x05, 0x25];
        for step in 0..20_000 {
            let byte = below(256).to_le_bytes()[0];
            match below(6) {
                0 => y = below(240),
                1 => memory.scroll[1][usize::from(below(2))] = below(0x400),
                2 => memory.write(0, 0x05, modes[usize::from(below(7))]),
                3 => memory.write(0, 0x08, byte),
                4 => memory.write(0, 0x0b, byte),
                _ => set_word(&mut memory, below(0x8000), below(0x400)),
            }
            let mode = mode::current(memory.registers[0x05], 0);
            let mode::Layer::Tiles(depth) = mode.layers[1] else {
                panic!("not made of tiles");
            };
            let parts = |layer| super::parts(&memory, mode, y, (1, depth), layer);
            let noted = parts(&mut layer);
            assert_eq!(noted, parts(&mut Layer::default()), "step {step}");
            changes += u32::from(noted != before);
            before = noted;
        }
        assert!(changes > 10_000, "only {changes}");
    }
}
