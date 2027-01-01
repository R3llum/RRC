//! Finds the lines that would show the same as in the frame before, so that they stay as they are.
//!
//! The settings of a line become one number of 64 bits. Comparing the values themselves would miss
//! most of the lines: games turn the picture off and on again in each frame, and HDMA changes registers
//! and puts them back. VRAM has a number for each of its parts, because games write to it in nearly
//! every frame, but most lines read only a few parts. A line reads the same places as before when its
//! settings and all that it read before are the same.

use super::memory::{Contents, Memory};
use crate::MAX_HEIGHT;

/// Odd numbers with an irregular pattern of bits.
const FACTORS: [u64; 2] = [0x9e37_79b9_7f4a_7c15, 0xd6e8_feb8_6659_fd93];
/// The words in a part of VRAM, as a power of two. There are 64 parts, a bit for each.
pub const PART: u32 = 9;
/// The bits of a scroll that count: the largest background has 1,024 pixels. Sums with more could
/// overflow.
pub const SCROLL: u16 = 0x3ff;
/// Every part of VRAM.
pub const ALL_PARTS: u64 = u64::MAX;

/// The parts of VRAM with these words. The highest bit of an address does not count.
pub fn parts_of(addresses: impl IntoIterator<Item = u16>) -> u64 {
    let part = |address: u16| 1_u64 << (address >> PART & 63);
    let parts = addresses.into_iter().map(part);
    parts.fold(0, |all, part| all | part)
}

/// Whether it is worth the time to find out what a line reads, which a drawing can do on the side. Many
/// games move only in each second or third frame, but write to VRAM in all of them, and then it helps
/// every time. It does not when a line changes in every frame, so that is tried less and less often.
#[derive(Clone, Copy, Default)]
struct Worth {
    /// How many more drawings do not.
    wait: usize,
    /// The next wait, as a power of two: 0 after it helped, and more each time that it did not.
    next: u32,
}

impl Worth {
    /// The longest wait is this power of two, or up to twice as long.
    const MOST: u32 = 5;

    /// `place` keeps the lines from trying it all in the same frame. Those next to each other do, because
    /// they often read the same.
    fn ask(&mut self, place: usize) -> bool {
        let is_worth_it = self.wait == 0;
        if is_worth_it {
            let most = 1 << self.next;
            self.wait = most - 1 + place / 8 % most;
            self.next = (self.next + 1).min(Self::MOST);
        } else {
            self.wait -= 1;
        }
        is_worth_it
    }
}

/// What a line reads.
#[derive(Clone, Copy)]
pub struct Read {
    /// The parts of VRAM, a bit for each.
    pub parts: u64,
    /// The groups of 16 colors.
    pub colors: u16,
    /// The backgrounds of which nothing is seen.
    pub empty: u8,
}

impl Read {
    /// Nobody knows.
    pub const ANYTHING: Self = Self {
        parts: ALL_PARTS,
        colors: u16::MAX,
        empty: 0,
    };
}

/// All that is known of a line, when it goes from one painter to another.
#[derive(Default)]
pub struct Noted {
    shown: Shown,
    settings: (Settings, u8),
}

/// What a line showed when it was drawn.
#[derive(Clone, Copy, Default)]
struct Shown {
    settings: u64,
    /// The same number apart: that of the registers, and that of the sprites.
    registers: u64,
    sprites: u64,
    /// The parts of VRAM and the groups of colors that it read, and their number then.
    parts: u64,
    colors: u16,
    used: u64,
    /// The number of all parts when `used` was right the last time.
    all: u64,
    worth: Worth,
    /// The same for a line that is drawn with the settings that it had. To know what it reads could have
    /// helped just now, so it is found out in this drawing and in the next one. When a game moves in each
    /// second frame, only one of them can help.
    hint: Worth,
    twice: bool,
}

/// VRAM and the palette when the last picture was complete. Most lines were drawn or looked at with these.
/// So all parts are compared once, and not those of each line.
#[derive(Default)]
struct Last {
    contents: Contents,
    /// The parts and the groups of colors that differ, and the number of what they were compared with.
    changes: (u64, u16),
    compared_with: Option<u64>,
}

impl Last {
    /// Whether these parts and groups of colors are the same now.
    fn are_same(&mut self, now: &Contents, (parts, colors): (u64, u16)) -> bool {
        if self.compared_with != Some(now.all) {
            self.compared_with = Some(now.all);
            self.changes = self.contents.differences(now);
        }
        self.changes.0 & parts == 0 && self.changes.1 & colors == 0
    }
}

impl Shown {
    /// Nothing has changed in VRAM or the palette that the line has read, as far as that is known.
    #[inline(never)]
    fn reads_the_same(&self, memory: &Memory, last: &mut Last) -> bool {
        let is_known = self.parts != ALL_PARTS;
        self.all == memory.contents.all
            || is_known
                && if self.all == last.contents.all {
                    last.are_same(&memory.contents, (self.parts, self.colors))
                } else {
                    self.used == memory.contents.of(self.parts, self.colors)
                }
    }

    /// To know what it reads has saved a drawing.
    fn has_helped(&mut self) {
        (self.worth, self.hint) = (Worth::default(), Worth::default());
    }

    fn set(&mut self, settings: &Settings, memory: &Memory, (parts, colors): (u64, u16)) {
        self.settings = settings.whole;
        (self.registers, self.sprites) = (settings.registers.whole, settings.sprites);
        (self.parts, self.colors) = (parts, colors);
        self.all = memory.contents.all;
        self.used = if parts == ALL_PARTS {
            self.all
        } else {
            memory.contents.of(parts, colors)
        };
    }
}

/// What is known of a line before it is drawn.
pub enum Known {
    /// It would show the same.
    Same,
    /// It would show the same if these backgrounds, one bit for each, are still empty. They were, but
    /// have moved.
    Moved(u8),
    /// It has to be drawn.
    Changed,
}

/// What is in each line of the picture.
pub struct Drawn {
    lines: [Shown; MAX_HEIGHT as usize],
    /// What each line was drawn with, and the backgrounds of which nothing was seen. This is looked at only
    /// when the settings are not the same.
    settings: [(Settings, u8); MAX_HEIGHT as usize],
    last: Last,
    /// A line has changed since the picture before.
    pub changed: bool,
}

impl Default for Drawn {
    fn default() -> Self {
        Self {
            lines: [Shown::default(); MAX_HEIGHT as usize],
            settings: [<(Settings, u8)>::default(); MAX_HEIGHT as usize],
            last: Last::default(),
            changed: true,
        }
    }
}

impl Drawn {
    /// Changes what is known of the lines from `first` on for what another painter knows, or back.
    pub fn swap(&mut self, first: usize, noted: &mut [Noted]) {
        let lines = self.lines[first..].iter_mut();
        let lines = lines.zip(&mut self.settings[first..]);
        for ((shown, settings), noted) in lines.zip(noted) {
            std::mem::swap(shown, &mut noted.shown);
            std::mem::swap(settings, &mut noted.settings);
        }
    }

    /// Compares what line `place` shows with what it has to show now.
    #[inline]
    pub fn look(&mut self, place: usize, settings: &Settings, memory: &Memory) -> Known {
        let line = &mut self.lines[place];
        if line.settings != settings.whole {
            let (old, empty) = &self.settings[place];
            let layers = settings.moved_since(old).unwrap_or(u8::MAX);
            if layers & !empty == 0 && line.reads_the_same(memory, &mut self.last) {
                return Known::Moved(layers);
            }
            return Known::Changed;
        }
        if line.all == memory.contents.all || settings.is_black() {
            return Known::Same;
        }
        if line.reads_the_same(memory, &mut self.last) {
            line.all = memory.contents.all;
            line.has_helped();
            return Known::Same;
        }
        if line.parts == ALL_PARTS && line.hint.ask(place) {
            (line.worth.wait, line.twice) = (0, true);
        }
        Known::Changed
    }

    /// Whether line `place` shows the same as before, if nothing was written since the line before it was looked
    /// at, and it has these registers and sprites. True means the same as `Known::Same`, and false says nothing.
    #[inline]
    pub fn is_same(&mut self, place: usize, registers: u64, sprites: u64, memory: &Memory) -> bool {
        let line = &mut self.lines[place];
        if line.registers != registers || line.sprites != sprites {
            return false;
        }
        if line.all == memory.contents.all {
            return true;
        }
        let is_same = line.all == self.last.contents.all
            && self
                .last
                .are_same(&memory.contents, (line.parts, line.colors));
        if is_same {
            line.all = memory.contents.all;
            line.has_helped();
        }
        is_same
    }

    /// The picture is complete.
    pub fn end_picture(&mut self, memory: &Memory) {
        if self.last.contents.all != memory.contents.all {
            self.last.contents.clone_from(&memory.contents);
            self.last.compared_with = None;
        }
    }

    /// The backgrounds of line `place` that have moved are still empty, and read these parts of VRAM.
    pub fn follow(&mut self, place: usize, settings: &Settings, memory: &Memory, parts: u64) {
        self.settings[place].0 = *settings;
        let line = &mut self.lines[place];
        if line.all != memory.contents.all {
            line.has_helped();
        }
        line.set(settings, memory, (line.parts | parts, line.colors));
    }

    /// Whether the next drawing of line `place` should find out what it reads.
    pub fn is_worth_it(&mut self, place: usize) -> bool {
        let line = &mut self.lines[place];
        let is_worth_it = line.worth.ask(place);
        if std::mem::take(&mut line.twice) {
            line.worth.wait = 0;
        }
        is_worth_it
    }

    /// Line `place` was drawn.
    pub fn note(&mut self, place: usize, settings: &Settings, memory: &Memory, read: Read) {
        self.changed = true;
        self.settings[place] = (*settings, read.empty);
        self.lines[place].set(settings, memory, (read.parts, read.colors));
    }
}

/// Spreads each bit of `value` over all of the result.
pub const fn scramble(value: u64) -> u64 {
    let value = value.wrapping_mul(FACTORS[0]);
    let value = (value ^ value >> 32).wrapping_mul(FACTORS[1]);
    value ^ value >> 29
}

/// All that a line depends on, other than VRAM and the palette.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Settings {
    /// A number for all of it.
    whole: u64,
    /// The sprites and the number of the line.
    line: u64,
    /// The sprites alone.
    sprites: u64,
    registers: Registers,
}

/// The registers that change what a line shows.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Registers {
    /// A number for all of them.
    whole: u64,
    /// A number for those that do not belong to one background.
    common: u64,
    /// Scroll, map and tiles of each background that is on, in 32 bits each.
    layers: [u64; 2],
}

impl Settings {
    /// Of a line that is black because the picture is off.
    pub const BLACK: Self = Self {
        whole: 1,
        line: 0,
        sprites: 0,
        registers: Registers {
            whole: 0,
            common: 0,
            layers: [0; 2],
        },
    };

    /// `sprites` stands for the sprites in the line. `field` matters only when the picture is interlaced.
    pub fn new(memory: &mut Memory, line: u16, sprites: u64, field: bool) -> Self {
        let field = memory.registers[0x33] & 3 != 0 && field;
        // When interlace begins, another line comes to the same place.
        let place =
            u64::from(memory.mosaic_offset()) | u64::from(line) << 32 | u64::from(field) << 48;
        let registers = memory.settings.unwrap_or_else(|| Registers::new(memory));
        memory.settings = Some(registers);
        let line = scramble(place) ^ sprites;
        Self {
            whole: scramble(registers.whole ^ line),
            line,
            sprites,
            registers,
        }
    }

    pub fn is_black(&self) -> bool {
        self.whole == Self::BLACK.whole
    }

    /// The backgrounds that are at another place than in `other`, one bit for each. `None` if anything else
    /// differs.
    fn moved_since(&self, other: &Self) -> Option<u8> {
        let (own, others) = (&self.registers, &other.registers);
        if (self.line, own.common) != (other.line, others.common) {
            return None;
        }
        // The compiler would do this with vectors, and the way back from those is long.
        let mut moved = 0;
        for half in 0..2 {
            let changes = own.layers[half] ^ others.layers[half];
            moved |= u8::from(changes << 32 != 0) << (2 * half);
            moved |= u8::from(changes >> 32 != 0) << (2 * half + 1);
        }
        Some(moved)
    }
}

impl Registers {
    pub const fn whole(&self) -> u64 {
        self.whole
    }

    #[inline(never)]
    fn new(memory: &Memory) -> Self {
        let registers = &memory.registers;
        let bytes = |start: usize| {
            let bytes = registers[start..].first_chunk::<8>();
            u64::from_le_bytes(*bytes.unwrap_or(&[0; 8]))
        };
        let words = |[a, b, c, d]: [u16; 4]| {
            u64::from(a) | u64::from(b) << 16 | u64::from(c) << 32 | u64::from(d) << 48
        };
        // The third background moves the columns of others in some modes, even when it is off.
        let has_offsets = matches!(registers[0x05] & 7, 2 | 4 | 6);
        let on = registers[0x2c] | registers[0x2d] | u8::from(has_offsets) << 2;
        let layer = |index: usize| {
            let [h, v] = memory.scroll[index].map(|scroll| u32::from(scroll & SCROLL));
            let map = u32::from(registers[0x07 + index]);
            let tiles = registers[0x0b + index / 2] >> (4 * (index % 2)) & 0x0f;
            // Some games move backgrounds that are off.
            let on = 0_u32.wrapping_sub(u32::from(on >> index & 1));
            u64::from((h | v << 10 | map << 20 | u32::from(tiles) << 28) & on)
        };
        let layers = [layer(0) | layer(1) << 32, layer(2) | layer(3) << 32];
        let [fixed, fixed_high] = memory.fixed_color().to_le_bytes();
        let few = u64::from_le_bytes([
            registers[0x00],
            registers[0x01],
            registers[0x05],
            registers[0x06],
            registers[0x1a],
            registers[0x33],
            fixed,
            fixed_high,
        ]);
        // Windows, screens and color math, without the last write to the fixed color.
        let screens = bytes(0x2b) << 8;
        let mut common = scramble(scramble(few) ^ bytes(0x23)) ^ screens;
        // Games multiply with these registers when Mode 7 is off.
        if registers[0x05] & 7 == 7 {
            let mode7 = &memory.mode7;
            let [[center_x, center_y], [x, y]] = [mode7.center, mode7.scroll];
            common = scramble(common) ^ words(mode7.matrix);
            common = scramble(common) ^ words([center_x, center_y, x, y]);
        } else if has_offsets {
            common = scramble(common) ^ layers[1];
        }
        let common = scramble(common);
        Self {
            whole: scramble(scramble(common ^ layers[0]) ^ layers[1]),
            common,
            layers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something in the first group of colors at first, then in the second one, then as at first.
    #[test]
    fn what_has_changed_is_found_again_after_each_picture() {
        let [first, second] = [0, 16].map(|color| {
            let mut memory = Memory::default();
            memory.write(0, 0x21, color);
            memory.write(0, 0x22, 1);
            memory.write(0, 0x22, 0);
            memory
        });
        let mut drawn = Drawn::default();
        assert!(!drawn.last.are_same(&first.contents, (0, 0b01)));
        assert!(drawn.last.are_same(&first.contents, (u64::MAX, 0b10)));
        drawn.end_picture(&second);
        for group in [0b01, 0b10] {
            assert!(!drawn.last.are_same(&first.contents, (0, group)));
        }
        assert!(drawn.last.are_same(&first.contents, (u64::MAX, !0b11)));
    }
}
