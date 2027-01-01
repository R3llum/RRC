//! A finished picture, whatever pixel format the core used.

use rrc_core::machine::Machine;
use rrc_core::ppu::PITCH;
use std::io::{self, Write};
use std::path::Path;

/// Pixels as `0x00RRGGBB`, `width` for each line, with no padding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

/// Widens RGB565 by repeating the top bits, so white stays white.
pub fn from_rgb565(pixel: u16) -> u32 {
    let pixel = u32::from(pixel);
    let (red, green, blue) = (pixel >> 11, pixel >> 5 & 0x3f, pixel & 0x1f);
    (red << 3 | red >> 2) << 16 | (green << 2 | green >> 4) << 8 | (blue << 3 | blue >> 2)
}

impl Picture {
    /// Reads a binary PPM file.
    ///
    /// # Errors
    /// When it cannot be read or is not such a file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut parts = bytes.splitn(4, |&byte| byte == b'\n' || byte == b' ');
        let mut number = || std::str::from_utf8(parts.next()?).ok()?.parse().ok();
        let _ = number();
        let size: Option<(usize, usize)> = number().zip(number());
        let (width, height) = size.ok_or_else(|| format!("{}: no size", path.display()))?;
        let start = bytes
            .len()
            .checked_sub(3 * width * height)
            .ok_or("the file is too short")?;
        let pixel = |part: &[u8; 3]| u32::from_be_bytes([0, part[0], part[1], part[2]]);
        let pixels = bytes[start..].as_chunks().0.iter().map(pixel).collect();
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// The last picture of a machine.
    #[must_use]
    pub fn of(machine: &mut Machine) -> Self {
        let (width, height, pixels) = machine.bus.ppu.finished().picture();
        let (width, height) = (width as usize, height as usize);
        let lines = pixels.as_chunks::<PITCH>().0[..height].iter();
        let pixels = lines
            .flat_map(|line| line[..width].iter().copied().map(from_rgb565))
            .collect();
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Repeats pixels and lines to reach a larger size. Lines beyond a multiple are black.
    #[must_use]
    pub fn enlarged(&self, width: usize, height: usize) -> Self {
        let (across, down) = ((width / self.width).max(1), (height / self.height).max(1));
        let pixel = |index: usize| {
            let (x, y) = (index % width / across, index / width / down);
            let inside = x < self.width && y < self.height;
            if inside {
                self.pixels[y * self.width + x]
            } else {
                0
            }
        };
        Self {
            width,
            height,
            pixels: (0..width * height).map(pixel).collect(),
        }
    }

    /// How many pixels differ by more than one of the 32 steps that the SNES has for each part of
    /// a color. Emulators widen those steps to 8 bits in different ways.
    #[must_use]
    pub fn difference(&self, other: &Self) -> usize {
        debug_assert_eq!((self.width, self.height), (other.width, other.height));
        let differs = |(one, two): &(&u32, &u32)| {
            let parts = one.to_le_bytes().into_iter().zip(two.to_le_bytes());
            parts.into_iter().any(|(one, two)| one.abs_diff(two) > 8)
        };
        self.pixels
            .iter()
            .zip(&other.pixels)
            .filter(differs)
            .count()
    }

    /// A number that stands for this picture (FNV-1a).
    #[must_use]
    pub fn hash(&self) -> u64 {
        self.pixels
            .iter()
            .fold(0xcbf2_9ce4_8422_2325, |hash, &pixel| {
                (hash ^ u64::from(pixel)).wrapping_mul(0x0100_0000_01b3)
            })
    }

    /// Writes a binary PPM file.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(self.pixels.len() * 3 + 16);
        write!(bytes, "P6\n{} {}\n255\n", self.width, self.height)?;
        for pixel in &self.pixels {
            let [_, red, green, blue] = pixel.to_be_bytes();
            bytes.extend_from_slice(&[red, green, blue]);
        }
        std::fs::write(path, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb565_keeps_black_white_and_red() {
        assert_eq!(from_rgb565(0), 0);
        assert_eq!(from_rgb565(0xffff), 0x00ff_ffff);
        assert_eq!(from_rgb565(0xf800), 0x00ff_0000);
    }
}
