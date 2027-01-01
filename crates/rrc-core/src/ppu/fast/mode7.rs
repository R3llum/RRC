//! Mode 7. `ppu::mode7` is the reference.
//!
//! First come the places of all pixels, which the compiler does with NEON, then the pixels themselves.

use super::look_up::{Line, look_up_tiles};
use super::tiles::spread_blocks;
use super::{Layer, MARGIN, straight};
use crate::bits::low_word;
use crate::ppu::memory::Memory;
use crate::ppu::mode::Mode;
use crate::ppu::mode7::{line_path, pixel_at};

/// Pixels that a loop does in one pass, so that none has to wait for the one before.
const STEP: usize = 16;
/// The background has as many pixels in both directions.
const SIZE: i32 = 0x400;
/// Bits after the point of a place.
const POINT: u32 = 8;

/// The parts of VRAM that Mode 7 uses: the first half.
pub const PARTS: u64 = 0xffff_ffff;

/// Where the pixels of a line are: which word has the number of the tile, and which pixel of it it is.
/// The bits above the lowest 14 and the lowest 6 mean nothing.
struct Places {
    maps: Line,
    pixels: Line,
}

impl Places {
    /// Changes all of them. As the result of a function they would be copied.
    fn find(&mut self, [x, y]: [i32; 2], [step_x, step_y]: [i32; 2]) {
        const COUNTS: [i32; STEP] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let first = |start: i32, step: i32| COUNTS.map(|count| start + count * step);
        let (mut x, mut y) = (first(x, step_x), first(y, step_y));
        let [step_x, step_y] = [step_x, step_y].map(|step| step << STEP.trailing_zeros());
        let maps = self.maps.as_chunks_mut::<STEP>().0;
        for (maps, pixels) in maps.iter_mut().zip(self.pixels.as_chunks_mut::<STEP>().0) {
            for at in 0..STEP {
                // What does not fit is outside of the background.
                let [across, down] =
                    [x[at], y[at]].map(|place| low_word((place >> POINT).cast_unsigned()));
                maps[at] = down << 4 & !0x7f | across << 6 >> 9;
                pixels[at] = down << 3 | across & 7;
                x[at] += step_x;
                y[at] += step_y;
            }
        }
    }
}

/// Whether a line stays inside of the background. It is straight, so both ends say it for all.
fn is_inside(start: [i32; 2], step: [i32; 2]) -> bool {
    let is_in = |place: i32| (0..SIZE << POINT).contains(&place);
    let mut both = start.iter().zip(step);
    both.all(|(&start, step)| is_in(start) && is_in(start + 255 * step))
}

/// Draws background `index`: 0 is the usual one, 1 the extra one with a priority for each pixel.
///
/// Few games come here, so it must not become a part of the caller, where every line would pay for it.
#[inline(never)]
pub fn draw(memory: &Memory, mode: &Mode, y: u16, index: usize, layer: &mut Layer) {
    let path = line_path(memory, y, index);
    let math = memory.registers[0x31] >> index & 1;
    let [back, front] = mode.backgrounds[index].map(|priority| priority << 1 | math);
    let ([mut x, mut y], [mut step_x, mut step_y]) = (path.start, path.step);
    if memory.registers[0x1a] & 1 != 0 {
        (x, y) = (x + 255 * step_x, y + 255 * step_y);
        (step_x, step_y) = (-step_x, -step_y);
    }
    let pixels = &mut layer.pixels;
    let line = MARGIN..MARGIN + 256;
    let Some(colors) = pixels.colors[MARGIN..].first_chunk_mut::<256>() else {
        return;
    };
    // Outside, the background comes again, unless bit 7 is set.
    let repeats = memory.registers[0x1a] & 0x80 == 0;
    if repeats || is_inside([x, y], [step_x, step_y]) {
        if !straight::draw(&memory.vram, [x, y], [step_x, step_y], colors) {
            let mut places = Places {
                maps: [0; 256],
                pixels: [0; 256],
            };
            places.find([x, y], [step_x, step_y]);
            look_up_tiles(&memory.vram, &places.maps, &places.pixels, colors);
        }
    } else {
        for color in colors.iter_mut() {
            *color = pixel_at(memory, x >> POINT, y >> POINT);
            (x, y) = (x + step_x, y + step_y);
        }
    }
    if index == 0 {
        pixels.levels[line].fill(back);
        layer.solid = 0xff;
    } else {
        for (level, &color) in pixels.levels[line].iter_mut().zip(&*colors) {
            *level = if color > 0x7f { front } else { back };
        }
        // Bit 7 is the priority, and no part of the color.
        for color in colors {
            *color &= 0x7f;
        }
        layer.solid = 0x7f;
    }
    if memory.registers[0x06] >> index & 1 != 0 {
        spread_blocks(pixels, memory.mosaic_size() as usize);
    }
}
