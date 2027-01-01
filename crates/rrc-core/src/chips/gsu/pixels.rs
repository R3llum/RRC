//! `PLOT` and `RPIX`: the Super FX draws pixels into tiles, as the picture unit needs them.

use super::Gsu;
use crate::chips::Memories;
use crate::state::{Field, State};

/// Bits of the plot options, from `CMODE`.
pub const ZERO_TOO: u8 = 0x01;
pub const DITHER: u8 = 0x02;
pub const HIGH_NIBBLE: u8 = 0x04;
pub const KEEP_HIGH: u8 = 0x08;
const AS_SPRITES: u8 = 0x10;

/// Eight pixels in a line that are drawn one after the other, and go to the RAM together.
#[derive(Clone, Copy)]
pub struct Row {
    /// The column in bits 0 to 4, the line above it.
    pub place: u16,
    /// Which of them are set, the first pixel in bit 0.
    pub set: u8,
    /// The color of each.
    pub pixels: [u8; 8],
}

impl Default for Row {
    fn default() -> Self {
        Self {
            place: 0xffff,
            set: 0,
            pixels: [0; 8],
        }
    }
}

impl Row {
    pub fn place_of(x: u8, y: u8) -> u16 {
        u16::from(y) << 5 | u16::from(x >> 3)
    }

    /// One bit of every pixel, the first pixel in bit 7, as tiles have them.
    const fn plane(&self, bit: u32) -> u8 {
        /// Moves the lowest bits of eight bytes next to each other, into the highest byte.
        const GATHER: u64 = 0x8040_2010_0804_0201;
        let bits = u64::from_le_bytes(self.pixels) >> bit & 0x0101_0101_0101_0101;
        bits.wrapping_mul(GATHER).to_be_bytes()[0]
    }
}

impl Gsu {
    /// What `COLOR` and `GETC` make of a color.
    pub const fn new_color(&self, color: u8) -> u8 {
        if self.plot_options & HIGH_NIBBLE != 0 {
            self.color & 0xf0 | color >> 4
        } else if self.plot_options & KEEP_HIGH != 0 {
            self.color & 0xf0 | color & 0x0f
        } else {
            color
        }
    }

    pub const fn set_plot_options(&mut self, options: u8) {
        self.plot_options = options & 0x1f;
    }

    /// Bits of a pixel.
    const fn depth(&self) -> u32 {
        match self.screen_mode & 3 {
            0 => 2,
            3 => 8,
            _ => 4,
        }
    }

    /// Color 0 is not drawn, unless the options say so.
    const fn is_drawn(&self) -> bool {
        let mask = if self.depth() == 8 && self.plot_options & KEEP_HIGH == 0 {
            0xff
        } else {
            0x0f
        };
        self.plot_options & ZERO_TOO != 0 || self.color & mask != 0
    }

    pub fn plot(&mut self, memories: &mut Memories<'_>, x: u8, y: u8) {
        if !self.is_drawn() {
            return;
        }
        let mut color = self.color;
        if self.plot_options & DITHER != 0 && self.depth() != 8 {
            let is_odd = (x ^ y) & 1 != 0;
            color = if is_odd { color >> 4 } else { color & 0x0f };
        }
        let place = Row::place_of(x, y);
        if self.rows[0].place != place {
            self.start_row(memories);
            self.rows[0].place = place;
        }
        let row = &mut self.rows[0];
        row.pixels[usize::from(x & 7)] = color;
        row.set |= 1 << (x & 7);
        if row.set == 0xff {
            self.start_row(memories);
        }
    }

    /// Makes room for another row. The current one stays in reach until the next time.
    pub fn start_row(&mut self, memories: &mut Memories<'_>) {
        self.finish_row(memories, 1);
        self.rows[1] = self.rows[0];
        self.rows[0].set = 0;
    }

    /// Writes a row to the RAM. If pixels are missing, the old ones are read first.
    fn finish_row(&mut self, memories: &mut Memories<'_>, index: usize) {
        let set = std::mem::take(&mut self.rows[index].set).reverse_bits();
        if set == 0 {
            return;
        }
        let row = self.rows[index];
        let place = self.tile_line(row.place);
        let accesses = if set == 0xff { 1 } else { 2 };
        let depth = self.depth();
        for plane in 0..depth {
            let address = place + plane_offset(plane);
            let old = memories.read_battery(address).unwrap_or(0);
            memories.write_battery(address, row.plane(plane) & set | old & !set);
        }
        self.now += u64::from(accesses * depth) * self.memory_time();
    }

    /// Reads a pixel, after all that were drawn.
    pub fn read_pixel(&mut self, memories: &mut Memories<'_>, x: u8, y: u8) -> u8 {
        self.finish_row(memories, 1);
        self.finish_row(memories, 0);
        let place = self.tile_line(Row::place_of(x, y));
        let depth = self.depth();
        self.now += u64::from(depth) * self.memory_time();
        (0..depth).fold(0, |color, plane| {
            let byte = memories.read_battery(place + plane_offset(plane));
            color | (byte.unwrap_or(0) >> (7 - (x & 7)) & 1) << plane
        })
    }

    /// Where the pixels of a row are in the RAM.
    fn tile_line(&self, place: u16) -> u32 {
        let place = u32::from(place);
        let (column, row, line) = (place & 31, place >> 8, place >> 5 & 7);
        let height = self.screen_mode >> 4 & 2 | self.screen_mode >> 2 & 1;
        let tile = if self.plot_options & AS_SPRITES != 0 || height == 3 {
            (row & 16) << 5 | (column & 16) << 4 | (row & 15) << 4 | column & 15
        } else {
            // Columns of 16, 20 or 24 tiles.
            column * (16 + 4 * u32::from(height)) + row
        };
        let start = u32::from(self.screen_base) << 10;
        start + tile * 8 * self.depth() + 2 * line
    }
}

/// Planes come in pairs, 16 bytes apart.
const fn plane_offset(plane: u32) -> u32 {
    (plane >> 1) * 16 + (plane & 1)
}

impl Field for Row {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.place, &mut self.set]);
        state.bytes(&mut self.pixels);
    }
}
