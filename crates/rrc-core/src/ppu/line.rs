//! One line of the picture while it is drawn, and the last step: color math and brightness.
//!
//! Follows ares, `ares/sfc/ppu-performance/dac.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::memory::Memory;
use super::mode::{self, Mode};
use super::window::{self, Mask, SPRITES};

/// What a pixel shows. Bit n of `$2131` turns color math on for source n.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source(u8);

/// Sprites with the first four palettes never take part in color math.
pub const PLAIN_SPRITE: Source = Source(6);
pub const BACKDROP: Source = Source(5);
pub const SPRITE: Source = Source(4);
pub const BACKGROUNDS: [Source; 4] = [Source(0), Source(1), Source(2), Source(3)];

#[derive(Clone, Copy)]
pub struct Pixel {
    pub source: Source,
    /// 0 for the backdrop. A higher one covers a lower one.
    pub priority: u8,
    pub color: u16,
}

pub struct Line<'a> {
    pub memory: &'a Memory,
    pub mode: &'static Mode,
    /// The number of this line. The first one is 1.
    pub y: u16,
    pub field: bool,
    main: [Pixel; 256],
    sub: [Pixel; 256],
}

/// Where a layer may draw.
pub struct Screens {
    main: Option<Mask>,
    sub: Option<Mask>,
}

impl<'a> Line<'a> {
    pub fn new(memory: &'a Memory, y: u16, field: bool) -> Self {
        let mode = mode::current(memory.registers[0x05], memory.registers[0x33]);
        let backdrop = |color| Pixel {
            source: BACKDROP,
            priority: 0,
            color,
        };
        let sub = if is_hires(memory, mode) {
            memory.palette[0]
        } else {
            memory.fixed_color()
        };
        Self {
            memory,
            mode,
            y,
            field,
            main: [backdrop(memory.palette[0]); 256],
            sub: [backdrop(sub); 256],
        }
    }

    /// Where `layer` is on and not behind a window. `None` when it is off on both screens.
    pub fn screens(&self, layer: usize) -> Option<Screens> {
        debug_assert!(layer <= SPRITES);
        let on = |register: usize| self.memory.registers[register] >> layer & 1 != 0;
        let screen = |sub: bool| {
            let register = 0x2c + usize::from(sub);
            on(register).then(|| window::hidden(self.memory, layer, sub))
        };
        let screens = Screens {
            main: screen(false),
            sub: screen(true),
        };
        (screens.main.is_some() || screens.sub.is_some()).then_some(screens)
    }

    pub fn plot(&mut self, screens: &Screens, x: usize, pixel: Pixel) {
        self.plot_main(screens, x, pixel);
        self.plot_sub(screens, x, pixel);
    }

    pub fn plot_main(&mut self, screens: &Screens, x: usize, pixel: Pixel) {
        let hidden = screens.main.as_ref().is_none_or(|mask| mask[x]);
        if !hidden && pixel.priority > self.main[x].priority {
            self.main[x] = pixel;
        }
    }

    pub fn plot_sub(&mut self, screens: &Screens, x: usize, pixel: Pixel) {
        let hidden = screens.sub.as_ref().is_none_or(|mask| mask[x]);
        if !hidden && pixel.priority > self.sub[x].priority {
            self.sub[x] = pixel;
        }
    }

    /// Writes the finished line, and gives its width.
    pub fn finish(&self, output: &mut [u16; 512]) -> usize {
        let control = self.memory.registers[0x30];
        let visible = window::color_region(self.memory, control >> 6);
        let math = window::color_region(self.memory, control >> 4 & 3);
        let brightness = self.memory.registers[0] & 0x0f;
        let finish = |x: usize, front: Pixel, back: Pixel| {
            let color = if visible[x] { front.color } else { 0 };
            let color = if math[x] {
                self.mix(color, front, back, visible[x])
            } else {
                color
            };
            to_rgb565(color, brightness)
        };
        if is_hires(self.memory, self.mode) {
            for x in 0..256 {
                output[2 * x] = finish(x, self.sub[x], self.main[x]);
                output[2 * x + 1] = finish(x, self.main[x], self.sub[x]);
            }
            return 512;
        }
        for x in 0..256 {
            output[x] = finish(x, self.main[x], self.sub[x]);
        }
        256
    }

    /// Color math, if the source of the pixel takes part in it.
    fn mix(&self, color: u16, front: Pixel, back: Pixel, visible: bool) -> u16 {
        let control = self.memory.registers[0x31];
        if front.source == PLAIN_SPRITE || control >> front.source.0 & 1 == 0 {
            return color;
        }
        let with_sub = self.memory.registers[0x30] & 0x02 != 0;
        let other = if with_sub {
            back.color
        } else {
            self.memory.fixed_color()
        };
        let halve = control & 0x40 != 0 && visible && !(with_sub && back.source == BACKDROP);
        blend(color, other, control & 0x80 != 0, halve)
    }
}

fn is_hires(memory: &Memory, mode: &Mode) -> bool {
    mode.hires || memory.registers[0x33] & 0x08 != 0
}

/// Adds or subtracts the three parts of two colors.
fn blend(color: u16, other: u16, subtract: bool, halve: bool) -> u16 {
    let part = |shift: u32| {
        let (one, two) = (color >> shift & 0x1f, other >> shift & 0x1f);
        let result = if subtract {
            one.saturating_sub(two)
        } else {
            one + two
        };
        let result = if halve { result >> 1 } else { result };
        result.min(0x1f) << shift
    };
    part(0) | part(5) | part(10)
}

/// How many sixteenths of a color are left. Level 0 is black.
pub fn brightness_scale(brightness: u8) -> u16 {
    if brightness == 0 {
        0
    } else {
        u16::from(brightness) + 1
    }
}

/// Applies the brightness. The sixth bit of green repeats the first.
fn to_rgb565(color: u16, brightness: u8) -> u16 {
    let scale = brightness_scale(brightness);
    let part = |shift: u32| (color >> shift & 0x1f) * scale / 16;
    let (red, green, blue) = (part(0), part(5), part(10));
    red << 11 | green << 6 | (green >> 4) << 5 | blue
}

/// The color that a pixel of 8 bits gives by itself, with the palette number as extra bits.
pub fn direct_color(pixel: u8, palette: u8) -> u16 {
    let (pixel, palette) = (u16::from(pixel), u16::from(palette));
    let red = pixel << 2 & 0x001c | palette << 1 & 0x0002;
    let green = pixel << 4 & 0x0380 | palette << 5 & 0x0040;
    let blue = pixel << 7 & 0x6000 | palette << 10 & 0x1000;
    red | green | blue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_math_stops_at_the_ends_of_each_part() {
        let (gray, red) = (0x4210, 0x001f);
        assert_eq!(blend(gray, red, false, false), 0x421f);
        assert_eq!(blend(gray, red, true, false), 0x4200);
        assert_eq!(blend(gray, red, false, true), 0x2117);
    }

    #[test]
    fn brightness_goes_from_black_to_the_full_color() {
        assert_eq!(to_rgb565(0x7fff, 0), 0);
        assert_eq!(to_rgb565(0x7fff, 15), 0xffff);
        assert_eq!(to_rgb565(0x001f, 15), 0xf800);
    }
}
