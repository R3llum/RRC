//! Lines of Mode 7 that run along one row or one column of the background, and skip at most every second pixel.
//! Games that only scale the picture have no others, and racing games have them while the road goes straight on.
//!
//! Such a line first takes the colors of all its tiles, eight at a time, and then picks its own from them.

use super::look_up::Vram;
use crate::bits::{byte, high_byte};

/// Pixels that one pass picks, and the neighbors that they come from.
const STEP: usize = 16;
const NEAR: usize = 2 * STEP;
/// Bits after the point of a place.
const POINT: u32 = 8;
/// The largest step: two pixels.
const LARGEST: u32 = 2 << POINT;
/// The steps across a tile.
const TILE: u32 = 8 << POINT;
/// A line reaches into so many tiles at most, and the last pass reads up to pixel 519 of them.
const TILES: usize = 65;

/// Draws a line from a place on if it is one of these. Outside of the background, it comes again.
pub fn draw(vram: &Vram, [x, y]: [i32; 2], step: [i32; 2], colors: &mut [u8; 256]) -> bool {
    let (is_row, start, beside, step) = match step {
        [step, 0] => (true, x, y, step),
        [0, step] => (false, y, x, step),
        _ => return false,
    };
    let size = step.unsigned_abs();
    if size > LARGEST {
        return false;
    }
    // The other way, the same pixels come in the other order.
    let first = if step < 0 { start + 255 * step } else { start }.cast_unsigned();
    let beside = beside.cast_unsigned() >> POINT;
    let inside = first % TILE;
    let mut near = [[0; 8]; TILES];
    let count = ((inside + 255 * size) / TILE + 1) as usize;
    let tiles = near[..count].iter_mut().zip(first / TILE..);
    if is_row {
        tiles.for_each(|(colors, x)| *colors = row(vram, x, beside));
    } else {
        tiles.for_each(|(colors, y)| *colors = column(vram, beside, y));
    }
    pick_all(near.as_flattened(), inside, size, colors);
    if step < 0 {
        colors.reverse();
    }
    true
}

/// The words of a tile.
#[inline]
fn tile(vram: &Vram, x: u32, y: u32) -> &[u16; 64] {
    let [tile, _] = vram[((y & 0x7f) << 7 | x & 0x7f) as usize].to_le_bytes();
    &vram.as_chunks().0[usize::from(tile)]
}

/// The colors in row `y` of the background in tile `x`.
#[inline]
fn row(vram: &Vram, x: u32, y: u32) -> [u8; 8] {
    let words = &tile(vram, x, y >> 3).as_chunks().0[(y & 7) as usize];
    #[cfg(target_arch = "aarch64")]
    // SAFETY: every ARM64 processor has NEON.
    return unsafe { high_bytes(words) };
    #[cfg(not(target_arch = "aarch64"))]
    words.map(high_byte)
}

/// The colors in column `x` of the background in tile `y`.
#[inline]
fn column(vram: &Vram, x: u32, y: u32) -> [u8; 8] {
    let rows = tile(vram, x >> 3, y).as_chunks::<8>().0;
    let color = |at: usize| u64::from(high_byte(rows[at][(x & 7) as usize])) << (8 * at);
    (0..8).fold(0, |all, at| all | color(at)).to_le_bytes()
}

/// The compiler needs seven times as many instructions for this.
#[cfg(target_arch = "aarch64")]
#[inline]
#[target_feature(enable = "neon")]
fn high_bytes(words: &[u16; 8]) -> [u8; 8] {
    use std::arch::aarch64::{vget_lane_u64, vld1q_u16, vreinterpret_u64_u8, vshrn_n_u16};
    // SAFETY: a reference to eight numbers.
    let words = unsafe { vld1q_u16(words.as_ptr()) };
    vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<8>(words))).to_le_bytes()
}

/// Picks the pixels of a line. The first is at `place`, counted from the first of `near`.
fn pick_all(near: &[u8], mut place: u32, size: u32, colors: &mut [u8; 256]) {
    for colors in colors.as_chunks_mut::<STEP>().0 {
        if let Some(near) = near[(place >> POINT) as usize..].first_chunk() {
            #[cfg(target_arch = "aarch64")]
            // SAFETY: every ARM64 processor has NEON.
            unsafe {
                pick_many(near, byte(place, 0), size, colors);
            };
            #[cfg(not(target_arch = "aarch64"))]
            pick_each(near, byte(place, 0), size, colors);
        }
        place += size << STEP.trailing_zeros();
    }
}

/// The first place is `part` / 256 behind the first of `near`.
#[cfg(not(target_arch = "aarch64"))]
fn pick_each(near: &[u8; NEAR], part: u8, size: u32, colors: &mut [u8; STEP]) {
    for (at, color) in (0..).zip(colors) {
        *color = near[((u32::from(part) + at * size) >> POINT) as usize];
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
#[target_feature(enable = "neon")]
fn pick_many(near: &[u8; NEAR], part: u8, size: u32, colors: &mut [u8; STEP]) {
    use crate::bits::low_word;
    use std::arch::aarch64::{
        vdupq_n_u16, vld1q_u8_x2, vld1q_u16, vmlaq_n_u16, vqtbl2q_u8, vshrn_high_n_u16,
        vshrn_n_u16, vst1q_u8,
    };
    const COUNTS: [[u16; 8]; 2] = [[0, 1, 2, 3, 4, 5, 6, 7], [8, 9, 10, 11, 12, 13, 14, 15]];
    let part = vdupq_n_u16(u16::from(part));
    let places = COUNTS.map(|counts| {
        // SAFETY: a reference to eight numbers.
        let counts = unsafe { vld1q_u16(counts.as_ptr()) };
        vmlaq_n_u16(part, counts, low_word(size))
    });
    let places = vshrn_high_n_u16::<8>(vshrn_n_u16::<8>(places[0]), places[1]);
    // SAFETY: both are references to as many numbers as are read and written.
    unsafe {
        let near = vld1q_u8_x2(near.as_ptr());
        vst1q_u8(colors.as_mut_ptr(), vqtbl2q_u8(near, places));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::low_word;

    fn random(seed: &mut u32) -> u32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed >> 8
    }

    /// `check.sh` also runs this for ARM64, where other functions do it.
    #[test]
    fn neon_draws_straight_lines_like_the_plain_way() {
        let mut seed = 1;
        let vram = std::array::from_fn(|_| low_word(random(&mut seed)));
        for round in 0..6_000 {
            let mut place = || (random(&mut seed) & 0xf_ffff).cast_signed() - 0x8_0000;
            let (x, y) = (place(), place());
            // The largest steps too, each way.
            let size = match round % 8 {
                0 => 512,
                1 => -512,
                _ => place() % 513,
            };
            let step = if round & 8 == 0 { [size, 0] } else { [0, size] };
            let mut got = [0; 256];
            assert!(draw(&vram, [x, y], step, &mut got));
            let expected = std::array::from_fn(|at| {
                let inside = |from: i32, step: i32| {
                    let place = from + i32::try_from(at).unwrap() * step;
                    usize::try_from(place >> 8 & 0x3ff).unwrap()
                };
                let (x, y) = (inside(x, step[0]), inside(y, step[1]));
                let tile = usize::from(vram[y / 8 * 128 + x / 8] & 0xff);
                high_byte(vram[tile * 64 + y % 8 * 8 + x % 8])
            });
            assert_eq!(got, expected, "{x} {y} {step:?}");
        }
    }

    #[test]
    fn other_lines_are_left_alone() {
        let vram = [0xffff; 0x8000];
        for step in [[513, 0], [0, -513], [256, 1], [-1, -1]] {
            let mut colors = [0; 256];
            assert!(!draw(&vram, [0, 0], step, &mut colors));
            assert_eq!(colors, [0; 256]);
        }
    }
}
