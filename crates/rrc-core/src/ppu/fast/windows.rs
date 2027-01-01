//! What the windows hide. `ppu::window` is the reference.

use crate::ppu::memory::Memory;
use crate::ppu::window::COLOR;

/// For each pixel, all bits set where the window covers it.
pub type Mask = [u8; 256];

/// The registers that decide where the windows are: `$2123` to `$212B`.
type Settings = [u8; 9];
const FIRST: usize = 0x23;
pub static NOTHING: Mask = [0; 256];
/// Every pixel.
pub static FULL: Mask = [0xff; 256];

/// The windows of all layers, made again only when a register changes.
pub struct Windows {
    settings: Settings,
    /// 0 to 3 are the backgrounds, then the sprites and the color window. `None`: no window.
    masks: [Option<Mask>; 6],
    /// Where the color window is not.
    outside: Mask,
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            masks: [None; 6],
            outside: FULL,
        }
    }
}

/// The pixels from `left` to `right`, or all others.
fn window(left: u8, right: u8, inverted: bool) -> Mask {
    let mut mask = [if inverted { 0xff } else { 0 }; 256];
    if let Some(inside) = mask.get_mut(usize::from(left)..=usize::from(right)) {
        inside.fill(if inverted { 0 } else { 0xff });
    }
    mask
}

fn both(one: &Mask, two: &Mask, join: impl Fn(u8, u8) -> u8) -> Mask {
    let mut mask = [0; 256];
    for ((place, &one), &two) in mask.iter_mut().zip(one).zip(two) {
        *place = join(one, two);
    }
    mask
}

fn cover(settings: &Settings, layer: usize) -> Option<Mask> {
    let select = settings[layer / 2] >> (4 * (layer % 2)) & 0x0f;
    let logic = settings[7 + layer / 4] >> (2 * (layer % 4)) & 3;
    let one = || window(settings[3], settings[4], select & 1 != 0);
    let two = || window(settings[5], settings[6], select & 4 != 0);
    match (select & 2 != 0, select & 8 != 0) {
        (false, false) => None,
        (true, false) => Some(one()),
        (false, true) => Some(two()),
        (true, true) => Some(match logic {
            0 => both(&one(), &two(), |one, two| one | two),
            1 => both(&one(), &two(), |one, two| one & two),
            2 => both(&one(), &two(), |one, two| one ^ two),
            _ => both(&one(), &two(), |one, two| !(one ^ two)),
        }),
    }
}

impl Windows {
    pub fn update(&mut self, memory: &Memory) {
        let Some(settings) = memory.registers[FIRST..].first_chunk() else {
            return;
        };
        if self.settings != *settings {
            self.settings = *settings;
            for (layer, mask) in self.masks.iter_mut().enumerate() {
                *mask = cover(settings, layer);
            }
            self.outside = self.masks[COLOR].map_or(FULL, |mask| mask.map(|byte| !byte));
        }
    }

    /// What is hidden of `layer` on the main screen (0) or the sub screen (1), if anything is.
    pub fn hidden(&self, memory: &Memory, layer: usize, screen: usize) -> Option<&Mask> {
        let is_on = memory.registers[0x2e + screen] >> layer & 1 != 0;
        self.masks[layer].as_ref().filter(|_| is_on)
    }

    /// The pixels where `$2130` says yes: 0 always, 1 inside the color window, 2 outside, 3 never.
    pub fn color_region(&self, when: u8) -> &Mask {
        match when & 3 {
            0 => &FULL,
            1 => self.masks[COLOR].as_ref().unwrap_or(&NOTHING),
            2 => &self.outside,
            _ => &NOTHING,
        }
    }
}
