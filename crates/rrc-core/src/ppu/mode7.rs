//! Mode 7: one large background that turns and scales.
//!
//! Follows ares, `ares/sfc/ppu-performance/mode7.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::line::{BACKGROUNDS, Line, Pixel, direct_color};
use super::memory::Memory;
use crate::bits::low_byte;

/// Numbers with 13 bits and a sign.
const fn signed13(value: u16) -> i32 {
    ((value << 3).cast_signed() >> 3) as i32
}

/// Keeps ten bits and the sign, as the multiplier of the hardware does.
const fn clip(value: i32) -> i32 {
    if value & 0x2000 != 0 {
        value | !0x3ff
    } else {
        value & 0x3ff
    }
}

/// Drops the six lowest bits, as the hardware does before it adds.
const fn fraction(value: i32) -> i32 {
    value & !63
}

/// The place in the background of the left end of a line, and the step to the next pixel.
/// All have 8 bits after the point.
pub struct Path {
    pub start: [i32; 2],
    pub step: [i32; 2],
}

fn path(memory: &Memory, y: i32) -> Path {
    let [a, b, c, d] = memory
        .mode7
        .matrix
        .map(|value| i32::from(value.cast_signed()));
    let [center_x, center_y] = memory.mode7.center.map(signed13);
    let [scroll_x, scroll_y] = memory.mode7.scroll.map(signed13);
    let (right, down) = (clip(scroll_x - center_x), clip(scroll_y - center_y));
    let start = |across: i32, along: i32, center: i32| {
        fraction(across * right) + fraction(along * down) + fraction(along * y) + (center << 8)
    };
    Path {
        start: [start(a, b, center_x), start(c, d, center_y)],
        step: [a, c],
    }
}

/// The path of line `y`, for background `index`.
pub fn line_path(memory: &Memory, y: u16, index: usize) -> Path {
    // The mosaic of the first background also counts for the lines of the second.
    let mosaic = memory.registers[0x06] & (1 | 1 << index) != 0;
    let mut y = i32::from(y);
    if mosaic {
        y -= memory.mosaic_offset().cast_signed();
    }
    let flipped = memory.registers[0x1a] & 2 != 0;
    path(memory, if flipped { 255 - y } else { y })
}

/// The pixel at a place in the background. `$211A` says what is outside of its 1,024 pixels.
pub fn pixel_at(memory: &Memory, x: i32, y: i32) -> u8 {
    let outside = (x | y) & !0x3ff != 0;
    let repeat = if outside {
        memory.registers[0x1a] >> 6
    } else {
        0
    };
    if repeat == 2 {
        return 0;
    }
    let place = |value: i32, shift: u32, mask: i32| (value >> shift & mask).unsigned_abs();
    let tile = if repeat == 3 {
        0
    } else {
        memory.vram_at(place(y, 3, 0x7f) << 7 | place(x, 3, 0x7f)) & 0xff
    };
    let word = memory.vram_at(u32::from(tile) << 6 | place(y, 0, 7) << 3 | place(x, 0, 7));
    low_byte(word >> 8)
}

/// Draws background `index`: 0 is the usual one, 1 the extra one with a priority for each pixel.
pub fn draw(line: &mut Line, index: usize) {
    let Some(screens) = line.screens(index) else {
        return;
    };
    let memory = line.memory;
    let settings = memory.registers[0x1a];
    let path = line_path(memory, line.y, index);
    let block = if memory.registers[0x06] >> index & 1 != 0 {
        memory.mosaic_size().cast_signed()
    } else {
        1
    };
    let direct = memory.registers[0x30] & 1 != 0 && index == 0;
    let source = BACKGROUNDS[index];
    for (x, along) in (0..256).zip(0..) {
        let along = along - along % block;
        let along = if settings & 1 != 0 {
            255 - along
        } else {
            along
        };
        let [from_x, from_y] = [0, 1].map(|axis| (path.start[axis] + path.step[axis] * along) >> 8);
        let value = pixel_at(memory, from_x, from_y);
        let (number, front) = if index == 0 {
            (value, false)
        } else {
            (value & 0x7f, value > 0x7f)
        };
        if number == 0 {
            continue;
        }
        let priority = line.mode.backgrounds[index][usize::from(front)];
        let color = if direct {
            direct_color(number, 0)
        } else {
            memory.palette[usize::from(number)]
        };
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
}
