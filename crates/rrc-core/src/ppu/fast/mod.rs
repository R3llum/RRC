//! Draws a line many pixels at a time. It gives the same pixels as the plain version, `ppu::line`,
//! which stays as the reference and draws the lines that are too rare to have a fast way.
//!
//! Each layer becomes two rows of bytes: the number of a color in the palette, and a level, which
//! holds the priority and whether the pixel takes part in color math. The higher level is in front.

#[allow(unsafe_code, reason = "a loop in assembly for ARM64")]
mod look_up;
mod mix;
mod mode7;
#[allow(unsafe_code, reason = "NEON reads and writes through pointers")]
mod planes;
mod sprites;
#[allow(unsafe_code, reason = "NEON reads and writes through pointers")]
mod straight;
mod tiles;
mod windows;

use super::memory::Memory;
use super::mode::{self, Mode};
use super::repeat::Read;
use super::sprites::Overflow;
use super::window::SPRITES;
use mix::{Colors, Screens};
use sprites::Lists;
use windows::Windows;

/// Room for a tile that is cut off, to the left of the picture.
const MARGIN: usize = 16;
/// To the right there is room for all tiles that are drawn together.
const WIDTH: usize = MARGIN + 8 * planes::TILES;
/// The part of a row that is seen.
const SEEN: std::ops::Range<usize> = MARGIN..MARGIN + 256;

type Row = [u8; WIDTH];

#[repr(align(64))]
struct Pixels {
    colors: Row,
    /// Twice the priority, and in bit 0 whether color math changes the pixel.
    levels: Row,
}

impl Default for Pixels {
    fn default() -> Self {
        Self {
            colors: [0; WIDTH],
            levels: [0; WIDTH],
        }
    }
}

/// One background, or the sprites.
#[derive(Default)]
struct Layer {
    pixels: Pixels,
    /// What the sub screen gets when a background has two pixels where the others have one. `pixels` are the second
    /// ones then, for the main screen.
    first: Pixels,
    /// A pixel is transparent if its color has none of these bits.
    solid: u8,
    moves: tiles::Moves,
    noted: tiles::Noted,
}

/// What the lines have in common.
#[derive(Default)]
pub struct Fast {
    layers: [Layer; 5],
    main: Pixels,
    sub: Pixels,
    lists: Lists,
    windows: Windows,
    colors: Colors,
}

/// The mode, if this version knows how to draw everything that is on.
fn known_mode(memory: &Memory) -> Option<&'static Mode> {
    let registers = &memory.registers;
    let mode = mode::current(registers[0x05], registers[0x33]);
    let direct_color = registers[0x30] & 1 != 0 && matches!(registers[0x05] & 7, 3 | 4 | 7);
    let is_rare = mode.hires && (mode.offset_per_tile || registers[0x33] & 1 != 0);
    // Sprites with half their height.
    let is_known = registers[0x33] & 0x02 == 0 && !direct_color && !is_rare;
    is_known.then_some(mode)
}

/// Whether both screens are seen, in turn: a line has 512 pixels then.
const fn is_double(memory: &Memory, mode: &Mode) -> bool {
    mode.hires || memory.registers[0x33] & 0x08 != 0
}

const fn has_sprites(memory: &Memory) -> bool {
    (memory.registers[0x2c] | memory.registers[0x2d]) >> SPRITES & 1 != 0
}

impl Fast {
    /// See `Painter::show_all_sprites`.
    pub fn show_all_sprites(&mut self, all: bool) {
        self.lists.show_all(all);
    }

    /// Draws line `y`, and gives its width. `None`, with nothing done, when only the plain version can. Also gives
    /// what is known of what it read. The empty backgrounds always are.
    pub fn draw(
        &mut self,
        memory: &mut Memory,
        y: u16,
        output: &mut [u16; 512],
        is_wanted: bool,
    ) -> Option<(u16, Overflow, Read)> {
        let mode = known_mode(memory)?;
        let palette_changed = memory.take_palette_change();
        self.windows.update(memory);
        self.colors.update(memory, palette_changed);
        let [on_main, on_sub] = [0x2c, 0x2d].map(|register| memory.registers[register] & 0x1f);
        let mut there = self.draw_backgrounds(memory, mode, y, on_main);
        let overflow = self.draw_sprites(memory, mode, y);
        if overflow.is_some() {
            there |= 1 << SPRITES;
        }
        let mut read = on_main & 0x0f | there & 1 << SPRITES;
        self.combine(memory, on_main & there, 0);
        let is_double = is_double(memory, mode);
        let has_math = mix::takes_part(memory, &self.main);
        let needs_sub = is_double || has_math && memory.registers[0x30] & 0x02 != 0;
        if needs_sub {
            read |= on_sub & 0x0f;
            there |= self.draw_backgrounds(memory, mode, y, on_sub & !on_main);
            if mode.hires {
                for layer in &mut self.layers[..SPRITES] {
                    std::mem::swap(&mut layer.first, &mut layer.pixels);
                }
            }
            self.combine(memory, on_sub & there, 1);
        }
        let screens = Screens {
            main: &self.main,
            sub: &self.sub,
            has_math,
            is_double,
        };
        if is_double {
            self.colors
                .finish_double(memory, &self.windows, &screens, output);
        } else {
            self.colors.finish(memory, &self.windows, &screens, output);
        }
        let mut notes = Read {
            empty: !there & 0x0f,
            ..Read::ANYTHING
        };
        if is_wanted {
            notes.parts = self.parts(memory, mode, y, read);
            notes.colors = look_up::groups(&self.main.colors);
            if needs_sub {
                notes.colors |= look_up::groups(&self.sub.colors);
            }
        }
        let width = if is_double { 512 } else { 256 };
        Some((width, overflow.unwrap_or_default(), notes))
    }

    /// The parts of VRAM that the layers in `read` need for line `y`, and perhaps some more. This does some
    /// work of the drawing again, because taking notes there would make every line slower.
    #[cold]
    fn parts(&mut self, memory: &Memory, mode: &Mode, y: u16, read: u8) -> u64 {
        let mut parts = 0;
        for index in (0..=SPRITES).filter(|index| read >> index & 1 != 0) {
            parts |= match mode.layers.get(index) {
                None => sprites::parts(memory, y, &self.lists),
                Some(mode::Layer::Off) => 0,
                Some(mode::Layer::Tiles(depth)) => {
                    tiles::parts(memory, mode, y, (index, *depth), &mut self.layers[index])
                }
                Some(mode::Layer::Mode7 | mode::Layer::Mode7Extra) => mode7::PARTS,
            };
        }
        parts
    }

    /// The parts of VRAM that `layers` read for line `y`. `None` if anything of them is seen.
    pub fn parts_if_empty(&mut self, memory: &Memory, y: u16, layers: u8) -> Option<u64> {
        let mode = known_mode(memory)?;
        let mut parts = 0;
        for index in (0..4).filter(|index| layers >> index & 1 != 0) {
            if let mode::Layer::Tiles(depth) = mode.layers[index] {
                let moves = &mut self.layers[index].moves;
                parts |= tiles::parts_if_empty(memory, mode, y, (index, depth), moves)?;
            }
        }
        Some(parts)
    }

    /// Finds the limits of the sprites in line `y`, for a picture that nobody sees. `None` when
    /// only the plain version can.
    pub fn limits(&mut self, memory: &Memory, y: u16) -> Option<Overflow> {
        let mode = known_mode(memory)?;
        Some(self.draw_sprites(memory, mode, y).unwrap_or_default())
    }

    /// `None` when the line has no sprites.
    fn draw_sprites(&mut self, memory: &Memory, mode: &Mode, y: u16) -> Option<Overflow> {
        has_sprites(memory)
            .then(|| sprites::draw(memory, mode, y, &self.lists, &mut self.layers[SPRITES]))
            .flatten()
    }

    /// Finds the sprites of line `y`, before anything else is done with it. Gives a number that
    /// stands for them.
    pub fn find_sprites(&mut self, memory: &mut Memory, y: u16) -> u64 {
        if !has_sprites(memory) {
            return 0;
        }
        let changed = memory.take_sprite_change();
        self.lists.update(memory, changed);
        self.lists.key(y)
    }

    /// The same when nothing was written since the last line.
    pub fn known_sprites(&self, memory: &Memory, y: u16) -> u64 {
        if has_sprites(memory) {
            self.lists.key(y)
        } else {
            0
        }
    }

    /// Draws the backgrounds in `wanted`, one bit for each. Gives those of which anything is seen.
    fn draw_backgrounds(&mut self, memory: &Memory, mode: &Mode, y: u16, wanted: u8) -> u8 {
        let mut there = 0;
        for index in (0..4).filter(|index| wanted >> index & 1 != 0) {
            let layer = &mut self.layers[index];
            match mode.layers[index] {
                mode::Layer::Off => continue,
                mode::Layer::Tiles(_) => {
                    if !tiles::draw(memory, mode, y, index, layer) {
                        continue;
                    }
                }
                mode::Layer::Mode7 | mode::Layer::Mode7Extra => {
                    mode7::draw(memory, mode, y, index, layer);
                }
            }
            there |= 1 << index;
        }
        there
    }

    /// Puts the layers in `on` on top of each other: on the main screen (0) or the sub screen (1).
    fn combine(&mut self, memory: &Memory, on: u8, screen: usize) {
        let output = if screen == 0 {
            &mut self.main
        } else {
            &mut self.sub
        };
        output.colors.fill(0);
        output.levels.fill(memory.registers[0x31] >> 5 & 1);
        for (index, layer) in self.layers.iter().enumerate() {
            if on >> index & 1 != 0 {
                let window = self.windows.hidden(memory, index, screen);
                mix::put_layer(output, layer, window);
            }
        }
    }
}
