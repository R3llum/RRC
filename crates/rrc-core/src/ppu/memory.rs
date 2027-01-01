//! VRAM, palette, sprite table and registers of the PPU.
//!
//! Follows ares, `ares/sfc/ppu-performance/io.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::BLANK;
use super::repeat::{PART, Registers, scramble};
use crate::bits::{high_byte, low_byte, word};
use crate::state::{Field, State};

const PPU1_VERSION: u8 = 1;
/// Where a write to the sprite table goes while a picture is drawn.
const OAM_WHILE_DRAWING: u16 = 0x218;
/// The number of the first place in the palette. Those of VRAM come before.
const PALETTE: usize = 0x8000;

/// The settings of Mode 7, each written in two halves.
#[derive(Clone, Default)]
pub struct Mode7 {
    /// A, B, C and D.
    pub matrix: [u16; 4],
    pub center: [u16; 2],
    pub scroll: [u16; 2],
    latch: u8,
}

#[derive(Clone)]
pub struct Memory {
    /// The last value written to each register that needs no more than that.
    pub registers: [u8; 0x40],
    pub vram: Box<[u16; 0x8000]>,
    pub palette: [u16; 256],
    pub oam: [u8; 0x220],
    fixed: u16,
    /// Horizontal and vertical scroll of each background.
    pub scroll: [[u16; 2]; 4],
    /// The last two values written to a scroll register, one kept by each chip.
    scroll_latch: [u8; 2],
    pub mode7: Mode7,
    /// Lines until the next block of the mosaic begins, plus one.
    mosaic_counter: u8,
    /// Bits 6 and 7 of `$213E`: a line had too many sprites, or too many of their tiles.
    pub overflow: u8,
    vram_address: u16,
    /// The word that `$2139` gives next.
    vram_latch: u16,
    oam_address: u16,
    oam_latch: u8,
    palette_address: u8,
    /// The low byte of a color, once it was written.
    palette_latch: Option<u8>,
    palette_reads_high: bool,
    /// What the two chips showed last.
    last_value: [u8; 2],
    /// What the fast version has not seen yet.
    changes: Changes,
    pub contents: Contents,
    /// The number for the registers that `repeat` found, until the next write.
    pub settings: Option<Registers>,
}

/// Every place in VRAM and the palette has a number of its own: these two mixed, for the place in its part and for the
/// part. What stands for the contents is the sum of all values, each times the number of its place. So a value that
/// changes needs a single multiplication.
static PLACES: [u64; 1 << PART] = numbers(1);
static PARTS: [u64; 128] = numbers(1 << 32);

const fn numbers<const N: usize>(first: u64) -> [u64; N] {
    let mut all = [0; N];
    let mut index = 0;
    while index < N {
        all[index] = scramble(first + index as u64);
        index += 1;
    }
    all
}

/// How the sum changes with a value whose place has this number.
const fn change(key: u64, old: u16, new: u16) -> u64 {
    key.wrapping_mul((new as u64).wrapping_sub(old as u64))
}

/// Puts words in the place of others, all in one part. Often most of them are there already. Gives the change.
fn replace(place: usize, old: &mut [u16], new: &[[u8; 2]]) -> u64 {
    let part = PARTS[place >> PART & 127];
    let keys = &PLACES[place % (1 << PART)..][..new.len()];
    let mut all = 0_u64;
    let mut put = |old: &mut [u16], new: &[[u8; 2]], keys: &[u64]| {
        for ((old, new), key) in old.iter_mut().zip(new).zip(keys) {
            let new = u16::from_le_bytes(*new);
            all = all.wrapping_add(change(key ^ part, *old, new));
            *old = new;
        }
    };
    let (old, old_rest) = old.as_chunks_mut::<8>();
    let (new, new_rest) = new.as_chunks::<8>();
    let (keys, keys_rest) = keys.as_chunks::<8>();
    for ((old, new), keys) in old.iter_mut().zip(new).zip(keys) {
        if *old != new.map(u16::from_le_bytes) {
            put(old, new, keys);
        }
    }
    put(old_rest, new_rest, keys_rest);
    all
}

/// A word with another low or high half.
const fn with_half(old: u16, high: bool, value: u8) -> u16 {
    if high {
        word(low_byte(old), value)
    } else {
        word(value, high_byte(old))
    }
}

/// Numbers that stand for what is in VRAM and the palette.
#[derive(Clone)]
pub struct Contents {
    parts: [u64; 64],
    /// 16 colors each.
    colors: [u64; 16],
    palette: u64,
    /// Everything together.
    pub all: u64,
}

impl Default for Contents {
    fn default() -> Self {
        Self {
            parts: [0; 64],
            colors: [0; 16],
            palette: 0,
            all: 0,
        }
    }
}

impl Contents {
    /// `group` is that of the color, if the part is the palette.
    #[inline]
    fn add(&mut self, part: usize, group: usize, change: u64) {
        self.all = self.all.wrapping_add(change);
        let places = match self.parts.get_mut(part) {
            Some(part) => [part, &mut 0],
            None => [&mut self.palette, &mut self.colors[group]],
        };
        for place in places {
            *place = place.wrapping_add(change);
        }
    }

    /// The parts of VRAM and the groups of colors that differ, a bit for each.
    pub fn differences(&self, other: &Self) -> (u64, u16) {
        let mut parts = 0;
        for (index, (one, two)) in self.parts.iter().zip(&other.parts).enumerate() {
            parts |= u64::from(one != two) << index;
        }
        let mut colors = 0;
        for (index, (one, two)) in self.colors.iter().zip(&other.colors).enumerate() {
            colors |= u16::from(one != two) << index;
        }
        (parts, colors)
    }

    /// The same number for the same words in these parts of VRAM, and the same colors in these groups.
    pub fn of(&self, mut parts: u64, mut colors: u16) -> u64 {
        let mut all = 0;
        while parts != 0 {
            all ^= self.parts[parts.trailing_zeros() as usize];
            parts &= parts - 1;
        }
        while colors != 0 {
            all ^= self.colors[colors.trailing_zeros() as usize];
            colors &= colors - 1;
        }
        all
    }
}

/// What has changed since the fast version last looked.
#[derive(Clone)]
struct Changes {
    /// The groups of 16 colors, a bit for each.
    palette: u16,
    /// The table of sprites, or a setting for all of them.
    sprites: bool,
}

const ALL: Changes = Changes {
    palette: u16::MAX,
    sprites: true,
};

impl Default for Memory {
    fn default() -> Self {
        let mut registers = [0; 0x40];
        registers[0] = BLANK;
        Self {
            registers,
            vram: Box::new([0; 0x8000]),
            palette: [0; 256],
            oam: [0; 0x220],
            fixed: 0,
            scroll: [[0; 2]; 4],
            scroll_latch: [0; 2],
            mode7: Mode7::default(),
            mosaic_counter: 0,
            overflow: 0,
            vram_address: 0,
            vram_latch: 0,
            oam_address: 0,
            oam_latch: 0,
            palette_address: 0,
            palette_latch: None,
            palette_reads_high: false,
            last_value: [0; 2],
            changes: ALL,
            contents: Contents::default(),
            settings: None,
        }
    }
}

impl Memory {
    /// The PPU uses its memory itself while it draws `line`.
    const fn is_drawing(&self, line: u16) -> bool {
        line != 0 && self.registers[0] & BLANK == 0
    }

    pub fn write(&mut self, line: u16, register: u8, value: u8) {
        self.settings = None;
        let before = std::mem::replace(&mut self.registers[usize::from(register & 0x3f)], value);
        match register {
            0x01 | 0x33 => self.changes.sprites = true,
            0x02 | 0x03 => self.reset_oam_address(),
            0x04 => self.write_oam(value, self.is_drawing(line)),
            0x06 if before & 0x0f == 0 && value & 0x0f != 0 => {
                self.mosaic_counter = (value >> 4) + 2;
            }
            0x0d..=0x14 => self.write_scroll(register - 0x0d, value),
            0x1b..=0x1e => {
                self.mode7.matrix[usize::from(register - 0x1b)] = self.mode7_word(value);
            }
            0x1f | 0x20 => self.mode7.center[usize::from(register - 0x1f)] = self.mode7_word(value),
            0x32 => self.write_fixed_color(value),
            0x16 | 0x17 => {
                self.vram_address = word(self.registers[0x16], self.registers[0x17]);
                self.vram_latch = self.vram_word();
            }
            0x18 | 0x19 => self.write_vram(register == 0x19, value, self.is_drawing(line)),
            0x21 => {
                self.palette_address = value;
                (self.palette_latch, self.palette_reads_high) = (None, false);
            }
            0x22 => self.write_palette(value),
            _ => {}
        }
    }

    /// Writes `bytes` to the two registers in turn.
    pub fn write_run(&mut self, line: u16, registers: [u8; 2], bytes: &[u8]) {
        let (mut registers, mut rest) = (registers, bytes);
        if let ([high @ 0x19, low], Some((&first, more))) = (registers, bytes.split_first()) {
            self.write(line, high, first);
            (registers, rest) = ([low, high], more);
        }
        let is_plain = self.registers[0x15] & 0x8c == 0x80;
        if !self.is_drawing(line) {
            let (words, _) = rest.as_chunks();
            let done = match registers {
                [0x18, 0x19] if is_plain => 2 * self.write_words(words),
                [0x18, 0x18] | [0x19, 0x19] => self.write_halves(registers[0], rest),
                [0x04, 0x04] => 2 * self.write_sprites(words),
                [0x22, 0x22] => 2 * self.write_colors(words),
                _ => 0,
            };
            rest = &rest[done..];
        }
        for (&value, register) in rest.iter().zip(registers.into_iter().cycle()) {
            self.write(line, register, value);
        }
    }

    /// Fills VRAM when its address moves on after the high byte, without a rearrangement. Like the next
    /// two, this gives how many words it has written. The others go the long way.
    #[allow(
        clippy::inline_always,
        reason = "some games write thousands of runs with a single word"
    )]
    #[inline(always)]
    fn write_words(&mut self, words: &[[u8; 2]]) -> usize {
        let step = self.vram_step();
        let first = usize::from(self.vram_address & 0x7fff);
        // For a few words the loop below is shorter.
        if step == 1 && words.len() >= 8 && first + words.len() <= self.vram.len() {
            self.fill(first, words);
            self.vram_address = self
                .vram_address
                .wrapping_add(u16::try_from(words.len()).unwrap_or(0));
        } else {
            for &bytes in words {
                let index = usize::from(self.vram_address & 0x7fff);
                let new = u16::from_le_bytes(bytes);
                let old = std::mem::replace(&mut self.vram[index], new);
                self.change(index, old, new);
                self.vram_address = self.vram_address.wrapping_add(step);
            }
        }
        if let Some(&[low, high]) = words.last() {
            (self.registers[0x18], self.registers[0x19]) = (low, high);
        }
        words.len()
    }

    /// Writes the low or the high half of words when the address moves on after that half. Gives how many bytes
    /// it has written.
    #[inline(never)]
    fn write_halves(&mut self, register: u8, bytes: &[u8]) -> usize {
        let is_high = register == 0x19;
        let settings = if is_high { 0x80 } else { 0 };
        if self.registers[0x15] & 0x8c != settings {
            return 0;
        }
        let step = self.vram_step();
        for &byte in bytes {
            let index = usize::from(self.vram_address & 0x7fff);
            let old = self.vram[index];
            let new = with_half(old, is_high, byte);
            self.vram[index] = new;
            self.change(index, old, new);
            self.vram_address = self.vram_address.wrapping_add(step);
        }
        if let Some(&last) = bytes.last() {
            self.registers[usize::from(register)] = last;
        }
        bytes.len()
    }

    /// Fills VRAM from `first` on, where there is room for all words.
    #[inline(never)]
    fn fill(&mut self, first: usize, words: &[[u8; 2]]) {
        let (mut place, mut rest) = (first, words);
        while !rest.is_empty() {
            let count = rest.len().min((1 << PART) - place % (1 << PART));
            let (words, more) = rest.split_at(count);
            let change = replace(place, &mut self.vram[place..place + count], words);
            self.contents.add(place >> PART, 0, change);
            (place, rest) = (place + count, more);
        }
    }

    /// Fills the table of sprites from an even address on, up to its end.
    fn write_sprites(&mut self, words: &[[u8; 2]]) -> usize {
        let at = usize::from(self.oam_address);
        let count = words.len().min(self.oam.len().saturating_sub(at) / 2);
        let Some(&[low, high]) = words[..count].last().filter(|_| at % 2 == 0) else {
            return 0;
        };
        let end = at + 2 * count;
        let (old, new) = (&mut self.oam[at..end], words[..count].as_flattened());
        if old != new {
            old.copy_from_slice(new);
            self.changes.sprites = true;
        }
        (self.oam_latch, self.registers[0x04]) = (low, high);
        self.oam_address = u16::try_from(end).unwrap_or(0) & 0x3ff;
        count
    }

    fn write_colors(&mut self, words: &[[u8; 2]]) -> usize {
        if self.palette_latch.is_some() {
            return 0;
        }
        for &[low, high] in words {
            self.write_color(low, high);
        }
        if let Some(&[_, high]) = words.last() {
            self.registers[0x22] = high;
        }
        words.len()
    }

    pub const fn take_sprite_change(&mut self) -> bool {
        std::mem::replace(&mut self.changes.sprites, false)
    }

    /// The groups of 16 colors that have changed, a bit for each.
    pub const fn take_palette_change(&mut self) -> u16 {
        std::mem::replace(&mut self.changes.palette, 0)
    }

    /// The same number for the same words in VRAM.
    pub const fn vram_contents(&self) -> u64 {
        self.contents.all.wrapping_sub(self.contents.palette)
    }

    /// Notes a new value in VRAM or the palette. `place` is different for each value in them.
    fn change(&mut self, place: usize, old: u16, new: u16) {
        if old != new {
            let key = PLACES[place % (1 << PART)] ^ PARTS[place >> PART & 127];
            self.contents
                .add(place >> PART, place >> 4 & 15, change(key, old, new));
        }
    }

    #[inline]
    pub fn read(&mut self, register: u8) -> u8 {
        let chip = usize::from(register == 0x3b);
        let value = match register {
            0x38 => {
                let value = self.oam[oam_index(self.oam_address)];
                self.oam_address = (self.oam_address + 1) & 0x3ff;
                value
            }
            0x39 | 0x3a => self.read_vram(register == 0x3a),
            0x3b => self.read_palette(),
            _ => self.last_value[0] & 0x10 | self.overflow | PPU1_VERSION,
        };
        self.last_value[chip] = value;
        value
    }

    /// Reads two registers in turn.
    pub fn read_run(&mut self, registers: [u8; 2], values: &mut [u8]) {
        for (value, register) in values.iter_mut().zip(registers.into_iter().cycle()) {
            *value = self.read(register);
        }
    }

    /// The sprite address starts again when the picture ends, if there was one.
    pub fn end_picture(&mut self) {
        if self.registers[0] & BLANK == 0 {
            self.reset_oam_address();
        }
    }

    /// Counts the lines of the mosaic. `line` is about to be drawn.
    pub fn start_line(&mut self, line: u16) {
        let on = self.registers[0x06] & 0x0f != 0;
        let size = (self.registers[0x06] >> 4) + 1;
        if line == 1 {
            self.mosaic_counter = if on { size + 1 } else { 0 };
        }
        if self.mosaic_counter > 0 {
            self.mosaic_counter -= 1;
            if self.mosaic_counter == 0 && on {
                self.mosaic_counter = size;
            }
        }
    }

    /// `start_line` has something to count.
    pub const fn has_mosaic(&self) -> bool {
        self.registers[0x06] & 0x0f != 0 || self.mosaic_counter != 0
    }

    /// Lines since the block of the mosaic began.
    pub fn mosaic_offset(&self) -> u32 {
        self.mosaic_size()
            .saturating_sub(u32::from(self.mosaic_counter))
    }

    /// Pixels in a block of the mosaic.
    pub fn mosaic_size(&self) -> u32 {
        u32::from(self.registers[0x06] >> 4) + 1
    }

    #[inline]
    pub fn vram_at(&self, address: u32) -> u16 {
        self.vram[address as usize & 0x7fff]
    }

    /// The color that `$2132` made.
    pub const fn fixed_color(&self) -> u16 {
        self.fixed
    }

    fn write_fixed_color(&mut self, value: u8) {
        // Nobody reads this one. It would show writes that changed nothing.
        self.registers[0x32] = 0;
        let level = u16::from(value & 0x1f);
        for part in 0..3 {
            if value >> (5 + part) & 1 != 0 {
                self.fixed = self.fixed & !(0x1f << (5 * part)) | level << (5 * part);
            }
        }
    }

    fn mode7_word(&mut self, value: u8) -> u16 {
        word(std::mem::replace(&mut self.mode7.latch, value), value)
    }

    /// The latches of all scroll registers and of the horizontal ones, then that of Mode 7.
    pub const fn set_latch(&mut self, latch: u8, value: u8) {
        match latch {
            0 | 1 => self.scroll_latch[latch as usize] = value,
            _ => self.mode7.latch = value,
        }
    }

    /// `$210D-$2114`. The first two are shared with Mode 7, which has a latch of its own.
    fn write_scroll(&mut self, index: u8, value: u8) {
        let (background, axis) = (usize::from(index / 2), usize::from(index % 2));
        if background == 0 {
            self.mode7.scroll[axis] = self.mode7_word(value);
        }
        let [first, second] = self.scroll_latch;
        let low = if axis == 0 {
            first & !7 | second & 7
        } else {
            first
        };
        self.scroll[background][axis] = word(low, value);
        self.scroll_latch[0] = value;
        if axis == 0 {
            self.scroll_latch[1] = value;
        }
    }

    /// The sprite in front of all others.
    pub fn first_sprite(&self) -> usize {
        if self.registers[0x03] & 0x80 == 0 {
            0
        } else {
            usize::from(self.oam_address >> 2 & 127)
        }
    }

    fn reset_oam_address(&mut self) {
        self.oam_address = word(self.registers[2], self.registers[3] & 1) << 1;
    }

    fn write_oam(&mut self, value: u8, drawing: bool) {
        let address = self.oam_address;
        self.oam_address = (address + 1) & 0x3ff;
        let is_low = address & 1 == 0;
        if is_low {
            self.oam_latch = value;
        }
        let place = if drawing { OAM_WHILE_DRAWING } else { address };
        if address & 0x200 != 0 {
            self.set_oam(place, value);
        } else if !is_low {
            self.set_oam(place & !1, self.oam_latch);
            self.set_oam(place | 1, value);
        }
    }

    fn set_oam(&mut self, address: u16, value: u8) {
        let old = std::mem::replace(&mut self.oam[oam_index(address)], value);
        self.changes.sprites |= old != value;
    }

    /// The address after the rearrangement that `$2115` asks for.
    fn vram_index(&self) -> usize {
        let address = self.vram_address;
        let bits = match self.registers[0x15] >> 2 & 3 {
            0 => return usize::from(address & 0x7fff),
            mode => u32::from(mode) + 4,
        };
        // The lowest `bits` + 3 bits turn left by three.
        let mask = (1 << (bits + 3)) - 1;
        let low = address & mask;
        let turned = (low << 3 | low >> bits) & mask;
        usize::from((address & !mask | turned) & 0x7fff)
    }

    fn vram_word(&self) -> u16 {
        self.vram[self.vram_index()]
    }

    const fn vram_step(&self) -> u16 {
        [1, 32, 128, 128][(self.registers[0x15] & 3) as usize]
    }

    /// Moves on after the byte that `$2115` names.
    fn advance_vram(&mut self, high: bool) -> bool {
        let control = self.registers[0x15];
        let moves = high == (control & 0x80 != 0);
        if moves {
            self.vram_address = self.vram_address.wrapping_add(self.vram_step());
        }
        moves
    }

    fn write_vram(&mut self, high: bool, value: u8, drawing: bool) {
        if !drawing {
            let index = self.vram_index();
            let old = self.vram[index];
            let new = with_half(old, high, value);
            self.vram[index] = new;
            self.change(index, old, new);
        }
        self.advance_vram(high);
    }

    fn read_vram(&mut self, high: bool) -> u8 {
        let value = if high {
            high_byte(self.vram_latch)
        } else {
            low_byte(self.vram_latch)
        };
        let next = self.vram_word();
        if self.advance_vram(high) {
            self.vram_latch = next;
        }
        value
    }

    fn write_palette(&mut self, value: u8) {
        match self.palette_latch.take() {
            None => self.palette_latch = Some(value),
            Some(low) => self.write_color(low, value),
        }
    }

    fn write_color(&mut self, low: u8, high: u8) {
        let (index, new) = (usize::from(self.palette_address), word(low, high & 0x7f));
        let old = std::mem::replace(&mut self.palette[index], new);
        self.change(PALETTE + index, old, new);
        self.changes.palette |= u16::from(old != new) << (index / 16);
        self.palette_address = self.palette_address.wrapping_add(1);
    }

    fn read_palette(&mut self) -> u8 {
        let color = self.palette[usize::from(self.palette_address)];
        self.palette_reads_high = !self.palette_reads_high;
        if self.palette_reads_high {
            return low_byte(color);
        }
        self.palette_address = self.palette_address.wrapping_add(1);
        // A color has 15 bits. The last one keeps what this chip showed before.
        high_byte(color) | self.last_value[1] & 0x80
    }
}

/// The last 32 bytes of the sprite table repeat up to the end of its address space.
const fn oam_index(address: u16) -> usize {
    let address = if address & 0x200 == 0 {
        address
    } else {
        address & 0x21f
    };
    address as usize
}

impl Field for Mode7 {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.matrix,
            &mut self.center,
            &mut self.scroll,
            &mut self.latch,
        ]);
    }
}

impl Field for Memory {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.registers,
            &mut self.palette,
            &mut self.oam,
            &mut self.fixed,
            &mut self.scroll,
            &mut self.scroll_latch,
            &mut self.mode7,
            &mut self.mosaic_counter,
            &mut self.overflow,
            &mut self.vram_address,
            &mut self.vram_latch,
            &mut self.oam_address,
            &mut self.oam_latch,
            &mut self.palette_address,
            &mut self.palette_latch,
            &mut self.palette_reads_high,
            &mut self.last_value,
        ]);
        self.vram.transfer(state);
        if state.is_loading() {
            self.settings = None;
            self.changes = ALL;
            // Other numbers than any before, so that every line is drawn again.
            let Contents {
                parts,
                colors,
                palette,
                all,
            } = &mut self.contents;
            let of_colors = colors.iter_mut().chain([palette, all]);
            for number in parts.iter_mut().chain(of_colors) {
                *number = scramble(number.wrapping_add(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_all(memory: &mut Memory, writes: &[(u8, u8)]) {
        for &(register, value) in writes {
            memory.write(0, register, value);
        }
    }

    #[test]
    fn vram_words_are_written_low_byte_first_and_the_address_moves_on() {
        let mut memory = Memory::default();
        write_all(
            &mut memory,
            &[
                (0x15, 0x80),
                (0x16, 0x34),
                (0x17, 0x12),
                (0x18, 0xcd),
                (0x19, 0xab),
            ],
        );
        write_all(&mut memory, &[(0x18, 0x01), (0x19, 0x02)]);
        assert_eq!(memory.vram[0x1234..0x1236], [0xabcd, 0x0201]);
    }

    #[test]
    fn address_rearrangement_turns_the_low_bits() {
        let mut memory = Memory::default();
        write_all(
            &mut memory,
            &[(0x15, 0x84), (0x16, 0b0010_0001), (0x17, 0x01)],
        );
        // Bits 0-4 move up by three, and bits 5-7 come down.
        assert_eq!(memory.vram_index(), 0x0100 | 0b0000_1001);
    }

    #[test]
    fn sprites_are_written_in_pairs_and_their_high_table_in_bytes() {
        let mut memory = Memory::default();
        write_all(&mut memory, &[(0x02, 1), (0x03, 0), (0x04, 0x11)]);
        assert_eq!(memory.oam[2], 0, "half a pair is not stored");
        write_all(
            &mut memory,
            &[(0x04, 0x22), (0x02, 0), (0x03, 1), (0x04, 0x33)],
        );
        assert_eq!(
            (memory.oam[2], memory.oam[3], memory.oam[0x200]),
            (0x11, 0x22, 0x33)
        );
    }

    fn assert_same(slow: &mut Memory, fast: &mut Memory, round: u32) {
        let state = |memory: &mut Memory| {
            let mut bytes = vec![0; 0x1_1000];
            memory.transfer(&mut State::save(&mut bytes));
            bytes
        };
        assert!(state(slow) == state(fast), "round {round}");
        assert_eq!(slow.contents.all, fast.contents.all);
        for bit in 0..64 {
            let of = |memory: &Memory| memory.contents.of(1 << bit, 1 << (bit % 16));
            assert_eq!(of(slow), of(fast));
        }
    }

    #[test]
    fn a_run_does_the_same_as_its_bytes_one_by_one() {
        let mut random = 1_u32;
        let mut next = move || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            random.to_be_bytes()[0]
        };
        let (mut slow, mut fast) = (Memory::default(), Memory::default());
        for round in 0..3_000 {
            // Addresses, the way they move on, and whether a picture is drawn.
            for _ in 0..3 {
                let register = [0x00, 0x02, 0x03, 0x04, 0x15, 0x16, 0x17, 0x18, 0x21, 0x22];
                let register = register[usize::from(next()) % register.len()];
                let value = if register == 0x15 {
                    next() & 0x83
                } else {
                    next()
                };
                slow.write(0, register, value);
                fast.write(0, register, value);
            }
            // Now and then close to the end of VRAM, where a run begins again at its start.
            if round % 8 == 0 {
                for (register, value) in [(0x15, 0x80), (0x16, next()), (0x17, 0x7f)] {
                    slow.write(0, register, value);
                    fast.write(0, register, value);
                }
            }
            let runs = [
                [0x18, 0x19],
                [0x19, 0x18],
                [0x04, 0x04],
                [0x22, 0x22],
                [0x18, 0x18],
                [0x19, 0x19],
            ];
            let registers = runs[usize::from(next()) % runs.len()];
            let line = u16::from(next() & 1);
            // Often what is there already.
            let is_known = next() & 1 != 0;
            let bytes: Vec<u8> = (0..usize::from(next()) * 3)
                .map(|_| if is_known { 0 } else { next() })
                .collect();
            let before = (fast.oam, fast.palette);
            (fast.changes.sprites, fast.changes.palette) = (false, 0);
            for (&value, register) in bytes.iter().zip(registers.into_iter().cycle()) {
                slow.write(line, register, value);
            }
            fast.write_run(line, registers, &bytes);
            assert_same(&mut slow, &mut fast, round);
            assert!(
                fast.changes.sprites || before.0 == fast.oam,
                "round {round}"
            );
            for (index, color) in fast.palette.iter().enumerate() {
                assert!(
                    fast.changes.palette >> (index / 16) & 1 != 0 || before.1[index] == *color,
                    "round {round}"
                );
            }
        }
    }

    #[test]
    fn the_same_words_in_other_places_are_other_contents() {
        let with = |writes: &[(usize, u16)]| {
            let mut memory = Memory::default();
            for &(place, value) in writes {
                memory.change(place, 0, value);
            }
            memory.contents.all
        };
        // Places that differ in their part, in the rest or in both, and a color.
        let places = [0x0010, 0x0011, 0x0210, 0x0211, 0x7e10, PALETTE + 0x10];
        let mut seen = vec![with(&[])];
        for one in places {
            for value in [1, 2, 0x8000, 0xffff] {
                seen.push(with(&[(one, value)]));
            }
            for two in places.into_iter().filter(|&two| two != one) {
                seen.push(with(&[(one, 0x1234), (two, 0x1235)]));
            }
        }
        // What is on one side and what is on the other changes places, as when two tiles do.
        seen.push(with(&[(0x0010, 5), (0x0211, 5)]));
        seen.push(with(&[(0x0011, 5), (0x0210, 5)]));
        let all = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), all);
    }

    #[test]
    fn nothing_reaches_vram_while_a_picture_is_drawn() {
        let mut memory = Memory::default();
        memory.write(0, 0x00, 0x0f);
        memory.write(100, 0x18, 0x55);
        assert_eq!((memory.vram[0], memory.vram_address), (0, 1));
    }
}
