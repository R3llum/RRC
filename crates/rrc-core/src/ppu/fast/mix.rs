//! Puts layers on top of each other, and turns the result into colors.
//!
//! The loops are written so that the compiler does 8 or 16 pixels at a time.
//!
//! Color math on all three parts at once follows ares, `ares/sfc/ppu-performance/dac.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::look_up::{PARTS, Table, look_up, parts_with, parts_without};
use super::windows::{FULL, Mask, NOTHING, Windows};
use super::{Layer, MARGIN, Pixels, Row, SEEN};
use crate::ppu::line::brightness_scale;
use crate::ppu::memory::Memory;

/// Pixels that a loop does in one pass. A vector has 8, but the processor does nothing while it waits for
/// a result, so the compiler gets others to put in between.
const STEP: usize = 256 / PARTS;
/// A level without a priority belongs to the backdrop.
const LOWEST: u8 = 2;

/// All bits set if `yes`. Without a branch, which is what lets the compiler do many at once.
const fn mask(yes: bool) -> u8 {
    0u8.wrapping_sub(yes as u8)
}

/// The part of a row that is seen.
fn seen(row: &Row) -> &Mask {
    row[MARGIN..].first_chunk().unwrap_or(&NOTHING)
}

/// Puts `layer` in front of what is there, where its level is higher.
pub fn put_layer(output: &mut Pixels, layer: &Layer, hidden: Option<&Mask>) {
    let solid = layer.solid;
    let hidden = hidden.unwrap_or(&NOTHING);
    let (new_colors, new_levels) = (seen(&layer.pixels.colors), seen(&layer.pixels.levels));
    let colors = &mut output.colors[SEEN];
    let levels = &mut output.levels[SEEN];
    for x in 0..256 {
        let there = mask(new_colors[x] & solid != 0) & !hidden[x];
        let level = new_levels[x] & there;
        let front = mask(level > levels[x]);
        colors[x] = new_colors[x] & front | colors[x] & !front;
        levels[x] = level.max(levels[x]);
    }
}

/// The palette in the ways that a line needs it.
pub struct Colors {
    /// As the screen shows it.
    shades: Table,
    /// For color math.
    palette: Table,
    /// For what color math adds or subtracts. A pixel of the sub screen has the number 0 only where no
    /// layer is, and there the fixed color counts.
    others: Table,
    mixed: Mixed,
    brightness: u8,
}

/// What color math with the fixed color makes of each color, as the screen shows it. Many games darken or color all
/// of the picture like that.
struct Mixed {
    table: Table,
    /// The fixed color, and whether it is subtracted, and the result halved.
    way: (u16, u8, u8),
    /// The groups of 16 colors that are not right any more, a bit for each.
    stale: u16,
    /// How many parts of lines could have used the table since then.
    wanted: u32,
}

impl Mixed {
    /// The table, if it is right or worth the work for so many parts more. A group of colors takes half as long as
    /// a part of a line without the table.
    #[inline]
    fn table(
        &mut self,
        palette: &Table,
        way: (u16, u8, u8),
        parts: u32,
        mix: impl Fn(u16) -> u16,
    ) -> Option<&Table> {
        if self.way != way {
            (self.way, self.stale, self.wanted) = (way, u16::MAX, 0);
        }
        if self.stale != 0 {
            self.wanted += parts;
            if 2 * self.wanted < self.stale.count_ones() {
                return None;
            }
            self.renew(palette, mix);
        }
        Some(&self.table)
    }

    #[inline(never)]
    fn renew(&mut self, palette: &Table, mix: impl Fn(u16) -> u16) {
        let groups = self.table.as_chunks_mut::<16>().0.iter_mut();
        for (index, (group, colors)) in groups.zip(palette.as_chunks::<16>().0).enumerate() {
            if self.stale >> index & 1 != 0 {
                for (mixed, &color) in group.iter_mut().zip(colors) {
                    *mixed = mix(color);
                }
            }
        }
        (self.stale, self.wanted) = (0, 0);
    }
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            shades: [0; 256],
            palette: [0; 256],
            others: [0; 256],
            mixed: Mixed {
                table: [0; 256],
                way: (0, 0, 0),
                stale: u16::MAX,
                wanted: 0,
            },
            // No brightness is as high, so the first line makes the table.
            brightness: u8::MAX,
        }
    }
}

/// A line of a screen: the numbers of its colors, and its levels.
#[derive(Clone, Copy)]
struct Screen<'a> {
    numbers: &'a Mask,
    levels: &'a Mask,
}

impl<'a> Screen<'a> {
    fn new(pixels: &'a Pixels) -> Self {
        Self {
            numbers: seen(&pixels.colors),
            levels: seen(&pixels.levels),
        }
    }
}

/// All that makes the colors of a line, when they are more than the palette.
struct Mixer<'a> {
    shades: &'a Table,
    palette: &'a Table,
    main: Screen<'a>,
    /// What color math adds or subtracts, where it has a pixel. Otherwise that is `behind`.
    sub: Option<Screen<'a>>,
    /// The colors of the sub screen. Number 0 is `behind`.
    others: &'a Table,
    behind: u16,
    /// All bits set where the main screen is not black.
    visible: &'a Mask,
    /// All bits set where color math may take part.
    changes: &'a Mask,
    /// All bits set if the result is halved, where nothing speaks against it.
    halves: u8,
    subtracts: bool,
}

/// The same mask for a color.
const fn wide(mask: u8) -> u16 {
    (mask.cast_signed() as i16).cast_unsigned()
}

/// Part `index` of a line, as long as one pass.
fn part<T>(line: &[T; 256], index: usize) -> &[T; STEP] {
    &line.as_chunks().0[index]
}

/// Colors, one for each pixel of a pass.
type Step = [u16; STEP];

/// What color math does to a color of the main screen.
struct Math<'a> {
    /// The color to add or subtract, from the sub screen or fixed.
    others: &'a Step,
    /// The levels of the sub screen. Behind it is the fixed color, and that is never halved.
    layers: &'a [u8; STEP],
    /// All bits set where the main screen is not black.
    visible: &'a [u8; STEP],
    /// All bits set where color math may take part.
    changes: &'a [u8; STEP],
    /// The lowest bit is set where the layer of the main screen takes part.
    levels: &'a [u8; STEP],
    /// All bits set if the result is halved.
    halves: u8,
}

impl Math<'_> {
    /// A function of its own, because the compiler then knows that `output` is apart from all else.
    #[inline]
    fn run(
        &self,
        output: &mut Step,
        colors: &Step,
        join: impl Fn(u16, u16, u16) -> u16,
        shade: impl Fn(u16) -> u16,
    ) {
        for x in 0..STEP {
            let color = colors[x] & wide(self.visible[x]);
            let has_layer = mask(self.layers[x] >= LOWEST);
            let halves = wide(self.halves & self.visible[x] & has_layer);
            let changes = wide(self.changes[x] & mask(self.levels[x] & 1 != 0));
            let mixed = join(color, self.others[x], halves);
            output[x] = shade(mixed & changes | color & !changes);
        }
    }
}

/// Makes the pixels black that are not visible. Inside of the caller, the compiler does one after the other.
#[inline(never)]
fn hide(output: &mut Step, visible: &[u8; STEP]) {
    for (output, &visible) in output.iter_mut().zip(visible) {
        *output &= wide(visible);
    }
}

impl Mixer<'_> {
    /// Does all the work for some pixels before it goes on to the next. `join` gives the result of
    /// two colors, or half of it where all bits of a mask are set, and `shade` the color for the screen.
    #[inline]
    fn run(
        &self,
        mixed: &mut Mixed,
        output: &mut [u16; 512],
        join: impl Fn(u16, u16, u16) -> u16,
        shade: impl Fn(u16) -> u16,
    ) {
        // Often the sub screen is on, but empty.
        let has_layer = self.sub.map_or([0; PARTS], |sub| {
            parts_with(sub.levels, &FULL, !(LOWEST - 1))
        });
        let has_math = parts_with(self.main.levels, self.changes, 1);
        // To add or subtract black changes nothing.
        let needs_layer = self.sub.is_some() && self.behind == 0;
        // Most games hide nothing.
        let is_all_visible = std::ptr::eq(self.visible, &raw const FULL);
        let fixed = if needs_layer || !is_all_visible {
            0
        } else {
            self.fixed_parts(has_math, has_layer)
        };
        let table = if fixed == 0 {
            None
        } else {
            // Where the sub screen has no layer, nothing is halved.
            let halves = if self.sub.is_some() { 0 } else { self.halves };
            let way = (self.behind, self.subtracts.into(), halves);
            mixed.table(self.palette, way, fixed.count_ones(), |color| {
                shade(join(color, self.behind, wide(halves)))
            })
        };
        let output = output.as_chunks_mut::<STEP>().0.iter_mut();
        for (index, output) in output.enumerate().take(PARTS) {
            let visible = part(self.visible, index);
            if has_math[index] == 0 || needs_layer && has_layer[index] == 0 {
                look_up(self.shades, part(self.main.numbers, index), output);
                if !is_all_visible {
                    hide(output, visible);
                }
                continue;
            }
            if let Some(table) = table
                && fixed >> (8 * index) & 1 != 0
            {
                look_up(table, part(self.main.numbers, index), output);
                continue;
            }
            let mut colors = [0; STEP];
            look_up(self.palette, part(self.main.numbers, index), &mut colors);
            let (mut others, mut layers) = ([self.behind; STEP], &[LOWEST; STEP]);
            if let Some(sub) = self.sub {
                layers = part(sub.levels, index);
                if has_layer[index] != 0 {
                    look_up(self.others, part(sub.numbers, index), &mut others);
                }
            }
            let math = Math {
                others: &others,
                layers,
                visible,
                changes: part(self.changes, index),
                levels: part(self.main.levels, index),
                halves: self.halves,
            };
            math.run(output, &colors, &join, &shade);
        }
    }

    /// The parts that only the fixed color changes, and everywhere: the lowest bit of a byte for each. All at once,
    /// because this is for each line and most have none.
    #[inline]
    fn fixed_parts(&self, has_math: [u8; PARTS], has_layer: [u8; PARTS]) -> u64 {
        const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
        let layers = u64::from_le_bytes(has_layer);
        // A carry into the highest bit of each byte that is not 0.
        let layers = (((layers & LOW) + LOW) | layers) >> 7;
        let without = u64::from_le_bytes(has_math) & !layers;
        if without == 0 {
            return 0;
        }
        without & !u64::from_le_bytes(parts_without(self.main.levels, self.changes, 1))
    }
}

/// The lowest bit of each part of a color.
const LOWEST_BITS: u16 = 0x0421;
/// The bit above each part.
const CARRIES: u16 = 0x8420;

/// All bits of the parts whose carry is set.
#[inline]
const fn full_parts(carries: u16) -> u16 {
    carries.wrapping_sub(carries >> 5)
}

/// The sum of two colors, where no part goes above the highest value, and half of the real sum.
#[inline]
const fn add(one: u16, two: u16) -> [u16; 2] {
    // Without the lowest bits, the carry of a part does not change the part above it.
    let even = one
        .wrapping_add(two)
        .wrapping_sub((one ^ two) & LOWEST_BITS);
    let sum = one.wrapping_add(two);
    let carries = even & CARRIES;
    [sum.wrapping_sub(carries) | full_parts(carries), even >> 1]
}

/// The difference of two colors, where no part goes below 0, and half of it.
#[inline]
const fn subtract(one: u16, two: u16) -> [u16; 2] {
    let difference = one.wrapping_sub(two).wrapping_add(CARRIES);
    let kept = difference.wrapping_sub((one ^ two) & CARRIES) & CARRIES;
    let whole = difference.wrapping_sub(kept) & full_parts(kept);
    [whole, whole >> 1 & !(CARRIES >> 1)]
}

/// Both screens of a line.
pub struct Screens<'a> {
    pub main: &'a Pixels,
    pub sub: &'a Pixels,
    /// Color math changes some pixel of the main screen.
    pub has_math: bool,
    /// Both are seen. Behind the sub screen is the same color as behind the main screen then, not the fixed one.
    pub is_double: bool,
}

/// Whether color math changes any pixel of the main screen.
pub fn takes_part(memory: &Memory, main: &Pixels) -> bool {
    let never = memory.registers[0x30] >> 4 & 3 == 3;
    let bits = seen(&main.levels)
        .iter()
        .fold(0, |bits, level| bits | level);
    !never && bits & 1 != 0
}

/// Takes `half` where all bits of `halves` are set.
#[inline]
const fn choose([whole, half]: [u16; 2], halves: u16) -> u16 {
    half & halves | whole & !halves
}

/// Swaps red and blue. Color math does not care, and red is where the screen wants it, but for one bit.
const fn swap(color: u16) -> u16 {
    color << 10 & 0x7c00 | color & 0x03e0 | color >> 10 & 0x1f
}

/// Turns a color with red and blue swapped into RGB565. The same as `convert` with full brightness.
#[inline]
const fn convert_full(color: u16) -> u16 {
    let all = color << 1 & !0x1f | color & 0x1f;
    all & !0x20 | color >> 4 & 0x20
}

/// Turns a color with red and blue swapped into RGB565, after `part` has made its red, green and blue
/// darker. The sixth bit of green repeats the first.
#[inline]
fn convert(color: u16, part: impl Fn(u16) -> u16) -> u16 {
    let [blue, green, red] = [0, 5, 10].map(|shift| part(color >> shift & 0x1f));
    red << 11 | green << 6 | (green >> 4) << 5 | blue
}

impl Colors {
    /// `changed` has a bit for each group of 16 colors. Games that make a gradient change one color in
    /// every line.
    pub fn update(&mut self, memory: &Memory, mut changed: u16) {
        let brightness = memory.registers[0] & 0x0f;
        if brightness != self.brightness {
            self.brightness = brightness;
            changed = u16::MAX;
        }
        self.mixed.stale |= changed;
        let scale = brightness_scale(brightness);
        while changed != 0 {
            let colors = 16 * changed.trailing_zeros() as usize;
            let colors = colors..colors + 16;
            changed &= changed - 1;
            let palette = &mut self.palette[colors.clone()];
            for (to, &color) in palette.iter_mut().zip(&memory.palette[colors.clone()]) {
                *to = swap(color);
            }
            self.others[colors.clone()].copy_from_slice(palette);
            for (shade, &color) in self.shades[colors].iter_mut().zip(&*palette) {
                *shade = convert(color, |part| part * scale / 16);
            }
        }
        self.others[0] = swap(memory.fixed_color());
    }

    /// Writes the finished line when both screens are seen: a pixel of the sub screen, then one of the main screen.
    #[inline(never)]
    pub fn finish_double(
        &mut self,
        memory: &Memory,
        windows: &Windows,
        screens: &Screens,
        output: &mut [u16; 512],
    ) {
        let turned = Screens {
            main: screens.sub,
            sub: screens.main,
            has_math: takes_part(memory, screens.sub),
            is_double: true,
        };
        let mut halves = [[0; 512]; 2];
        for (screens, half) in [&turned, screens].into_iter().zip(&mut halves) {
            self.finish(memory, windows, screens, half);
        }
        let [first, second] = &halves;
        let pairs = output.as_chunks_mut().0.iter_mut();
        for (pair, (&first, &second)) in pairs.zip(first.iter().zip(second)) {
            *pair = [first, second];
        }
    }

    /// Writes the finished line.
    ///
    /// The loop needs all registers for itself, so it must not become a part of the caller.
    #[inline(never)]
    pub fn finish(
        &mut self,
        memory: &Memory,
        windows: &Windows,
        screens: &Screens,
        output: &mut [u16; 512],
    ) {
        let [control, settings] = [0x30, 0x31].map(|register| memory.registers[register]);
        let main = Screen::new(screens.main);
        if !screens.has_math && control >> 6 == 0 {
            look_up(&self.shades, main.numbers, output);
            return;
        }
        let has_sub = control & 0x02 != 0;
        let others = if has_sub && screens.is_double {
            &self.palette
        } else {
            &self.others
        };
        let mixer = Mixer {
            shades: &self.shades,
            palette: &self.palette,
            main,
            sub: has_sub.then(|| Screen::new(screens.sub)),
            others,
            behind: others[0],
            visible: windows.color_region(control >> 6),
            changes: if screens.has_math {
                windows.color_region(control >> 4)
            } else {
                &NOTHING
            },
            halves: mask(settings & 0x40 != 0),
            subtracts: settings & 0x80 != 0,
        };
        let mixed = &mut self.mixed;
        let scale = brightness_scale(self.brightness);
        let darker = |color| convert(color, |part| part * scale / 16);
        let add_some = |one, two, halves| choose(add(one, two), halves);
        let subtract_some = |one, two, halves| choose(subtract(one, two), halves);
        // A loop for each case, because full brightness without halves is by far the most common.
        match (settings & 0x80 != 0, scale == 16, settings & 0x40 != 0) {
            (false, true, false) => {
                mixer.run(mixed, output, |one, two, _| add(one, two)[0], convert_full)
            }
            (false, true, true) => mixer.run(mixed, output, add_some, convert_full),
            (false, false, _) => mixer.run(mixed, output, add_some, darker),
            (true, true, false) => {
                mixer.run(
                    mixed,
                    output,
                    |one, two, _| subtract(one, two)[0],
                    convert_full,
                );
            }
            (true, true, true) => mixer.run(mixed, output, subtract_some, convert_full),
            (true, false, _) => mixer.run(mixed, output, subtract_some, darker),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixed color stays the same, but not what is done with it.
    #[test]
    fn colors_that_are_mixed_before_depend_on_the_way() {
        let mut memory = Memory::default();
        memory.palette = std::array::from_fn(|index| u16::try_from(index * 127).unwrap());
        memory.registers[0] = 0x0f;
        memory.write(0, 0x32, 0xea);
        let mut windows = Windows::default();
        windows.update(&memory);
        let mut main = Pixels::default();
        for (x, color) in (0..=255).zip(&mut main.colors[SEEN]) {
            *color = x;
        }
        main.levels.fill(LOWEST | 1);
        let screens = Screens {
            main: &main,
            sub: &main,
            has_math: true,
            is_double: false,
        };
        let mut used = Colors::default();
        used.update(&memory, u16::MAX);
        let mut seen = Vec::new();
        for settings in [0x20, 0x60, 0xa0, 0xe0, 0x20] {
            memory.registers[0x31] = settings;
            let mut fresh = Colors::default();
            fresh.update(&memory, u16::MAX);
            let [got, expected] = [&mut used, &mut fresh].map(|colors| {
                let mut line = [0; 512];
                colors.finish(&memory, &windows, &screens, &mut line);
                line
            });
            assert!(got == expected, "{settings:x}");
            assert!(seen.last() != Some(&got));
            seen.push(got);
        }
    }

    #[test]
    fn full_brightness_changes_no_part() {
        for color in 0..0x8000 {
            assert_eq!(convert_full(color), convert(color, |part| part));
        }
    }

    /// All pairs of values in one part, with others next to it.
    #[test]
    fn three_parts_at_once_are_the_same_as_each_alone() {
        let parts = |color: u16| [0, 5, 10].map(|shift| color >> shift & 0x1f);
        for one in 0..0x20 {
            for two in 0..0x20 {
                for (left, right) in [(0, 0x1f), (0x1f, 0), (0x1f, 0x1f), (0, 0), (7, 8)] {
                    for shift in [0, 5, 10] {
                        let place = |value: u16, other: u16| {
                            (other * 0x0421) & !(0x1f << shift) | value << shift
                        };
                        let (one, two) = (place(one, left), place(two, right));
                        let (ones, twos) = (parts(one), parts(two));
                        let [sum, half_sum] = add(one, two).map(parts);
                        let [rest, half_rest] = subtract(one, two).map(parts);
                        for part in 0..3 {
                            let (a, b) = (ones[part], twos[part]);
                            assert_eq!(sum[part], (a + b).min(0x1f));
                            assert_eq!(half_sum[part], (a + b) / 2);
                            assert_eq!(rest[part], a.saturating_sub(b));
                            assert_eq!(half_rest[part], a.saturating_sub(b) / 2);
                        }
                    }
                }
            }
        }
    }
}
