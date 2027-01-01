//! The two windows, and the parts of a line that they hide.
//!
//! Follows ares, `ares/sfc/ppu-performance/window.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::memory::Memory;

/// For each pixel, whether the window covers it.
pub type Mask = [bool; 256];

/// Which windows a layer uses: four bits as in `$2123`, and two bits of logic as in `$212A`.
#[derive(Clone, Copy)]
struct Setting {
    windows: u8,
    logic: u8,
}

/// A layer that windows work on: 0 to 3 are the backgrounds.
pub const SPRITES: usize = 4;
pub const COLOR: usize = 5;

fn setting(memory: &Memory, layer: usize) -> Setting {
    let select = memory.registers[0x23 + layer / 2] >> (4 * (layer % 2)) & 0x0f;
    let logic = memory.registers[0x2a + layer / 4] >> (2 * (layer % 4)) & 3;
    Setting {
        windows: select,
        logic,
    }
}

/// Where the window of `layer` is. A layer without a window has none.
fn cover(memory: &Memory, layer: usize) -> Option<Mask> {
    let Setting { windows, logic } = setting(memory, layer);
    let edges = &memory.registers[0x26..0x2a];
    let inside = |x: u8, window: usize| {
        let invert = windows >> (2 * window) & 1 != 0;
        (edges[2 * window] <= x && x <= edges[2 * window + 1]) != invert
    };
    let covered = |x: u8| match (windows & 0x2 != 0, windows & 0x8 != 0) {
        (true, false) => inside(x, 0),
        (false, true) => inside(x, 1),
        _ => {
            let (one, two) = (inside(x, 0), inside(x, 1));
            match logic {
                0 => one | two,
                1 => one & two,
                2 => one ^ two,
                _ => one == two,
            }
        }
    };
    if windows & 0x0a == 0 {
        return None;
    }
    let mut mask = [false; 256];
    for (x, pixel) in (0..=255).zip(&mut mask) {
        *pixel = covered(x);
    }
    Some(mask)
}

/// The pixels of `layer` that are hidden on the main screen (`$212E`) or the sub screen (`$212F`).
pub fn hidden(memory: &Memory, layer: usize, sub: bool) -> Mask {
    let enabled = memory.registers[0x2e + usize::from(sub)] >> layer & 1 != 0;
    let mask = if enabled { cover(memory, layer) } else { None };
    mask.unwrap_or([false; 256])
}

/// The pixels where `$2130` says yes: 0 always, 1 inside the color window, 2 outside, 3 never.
pub fn color_region(memory: &Memory, when: u8) -> Mask {
    let inside = match when {
        0 => return [true; 256],
        3 => return [false; 256],
        when => when == 1,
    };
    let mut mask = cover(memory, COLOR).unwrap_or([false; 256]);
    for pixel in &mut mask {
        *pixel = *pixel == inside;
    }
    mask
}
