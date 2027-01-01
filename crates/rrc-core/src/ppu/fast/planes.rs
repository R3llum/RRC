//! Turns the bit planes of the tiles in a line into pixels.

use super::MARGIN;

/// Tiles that are done together.
pub const STEP: usize = 8;
/// Tiles in a line, with those that are cut off at the sides, in whole steps. What the last ones hold
/// does not matter, because they are not seen.
pub const TILES: usize = 40;
const _: () = assert!(TILES.is_multiple_of(STEP));

const FLIP_X: u16 = 0x4000;
const PRIORITY: u16 = 0x2000;

/// The words of a line, one for each tile.
pub struct Words<const PAIRS: usize> {
    /// Those of the map. They say how a tile looks.
    pub map: [u16; TILES],
    /// Two planes of 8 pixels each, for each pair.
    pub planes: [[u16; TILES]; PAIRS],
}

/// How the bits of a map word become colors and levels.
#[derive(Clone, Copy)]
pub struct Look {
    /// The first color of the background.
    pub first: u8,
    /// Colors in a palette, or 0 when there is only one palette.
    pub colors: u8,
    /// The level without and with the priority bit.
    pub levels: [u8; 2],
}

/// Pixels of the tiles, or their levels.
type Pixels = [u8; 8 * TILES];

/// The part of a row where the tiles go when the picture begins at pixel `x` of the background.
pub fn place(row: &mut [u8; super::WIDTH], x: u16) -> Option<&mut Pixels> {
    row[MARGIN - usize::from(x & 7)..].first_chunk_mut()
}

/// Whether every pixel has the number 0.
#[cfg(not(target_arch = "aarch64"))]
pub fn is_empty<const PAIRS: usize>(words: &Words<PAIRS>) -> bool {
    words.planes.as_flattened().iter().all(|&word| word == 0)
}

#[cfg(target_arch = "aarch64")]
pub fn is_empty<const PAIRS: usize>(words: &Words<PAIRS>) -> bool {
    // SAFETY: every ARM64 processor has NEON.
    unsafe { neon::is_empty(words) }
}

#[cfg(not(target_arch = "aarch64"))]
pub fn draw<const PAIRS: usize>(words: &Words<PAIRS>, look: Look, output: [&mut Pixels; 2]) {
    draw_each(words, look, output);
}

/// One tile at a time.
#[cfg(any(test, not(target_arch = "aarch64")))]
fn draw_each<const PAIRS: usize>(
    words: &Words<PAIRS>,
    look: Look,
    [colors, levels]: [&mut Pixels; 2],
) {
    use super::tiles::{ONES, SPREAD, two_planes};
    let colors = colors.as_chunks_mut::<8>().0.iter_mut();
    let output = colors.zip(levels.as_chunks_mut::<8>().0);
    for (at, (colors, levels)) in output.enumerate() {
        let word = words.map[at];
        let table = &SPREAD[usize::from(word & FLIP_X != 0)];
        let numbers = (0..PAIRS).fold(0, |numbers, pair| {
            numbers | two_planes(table, words.planes[pair][at]) << (2 * pair)
        });
        let palette = u8::try_from(word >> 10 & 7).unwrap_or(0) * look.colors + look.first;
        let level = look.levels[usize::from(word & PRIORITY != 0)];
        *colors = (numbers | (u64::from(palette) * ONES)).to_le_bytes();
        *levels = [level; 8];
    }
}

#[cfg(target_arch = "aarch64")]
pub fn draw<const PAIRS: usize>(words: &Words<PAIRS>, look: Look, output: [&mut Pixels; 2]) {
    // SAFETY: every ARM64 processor has NEON.
    unsafe { neon::draw(words, look, output) };
}

/// Eight tiles at a time.
///
/// To multiply something by itself without carries makes room for another bit next to each of its bits. So
/// four planes become one row of numbers with 4 bits: planes 0 and 2 come together, and 1 and 3, then
/// both of these.
#[cfg(target_arch = "aarch64")]
mod neon {
    use super::{FLIP_X, Look, PRIORITY, Pixels, STEP, TILES, Words};
    use std::arch::aarch64::{
        uint8x8_t, uint8x16_t, uint16x8_t, vaddq_u8, vandq_u8, vandq_u16, vbsl_u8, vbslq_u8,
        vcombine_u8, vdup_n_u8, vdupq_n_u8, vdupq_n_u16, vget_low_u8, vld1q_u8, vld1q_u16,
        vmaxvq_u16, vmlaq_u16, vmovn_u16, vmull_high_p8, vmull_p8, vorrq_u8, vorrq_u16, vqtbl1q_u8,
        vrbitq_u8, vreinterpret_p8_u8, vreinterpretq_p8_u8, vreinterpretq_u8_p16,
        vreinterpretq_u8_u16, vreinterpretq_u16_u8, vshrn_n_u16, vshrq_n_u8, vshrq_n_u16,
        vsliq_n_u8, vst1q_u8, vtstq_u16, vzip1q_u8, vzip2q_u8,
    };

    /// The words of eight tiles.
    #[inline]
    #[target_feature(enable = "neon")]
    fn some(line: &[u16; TILES], at: usize) -> uint16x8_t {
        let words: &[u16; STEP] = &line.as_chunks().0[at];
        // SAFETY: these are eight numbers.
        unsafe { vld1q_u16(words.as_ptr()) }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn spread(bits: uint8x8_t) -> uint8x16_t {
        let bits = vreinterpret_p8_u8(bits);
        vreinterpretq_u8_p16(vmull_p8(bits, bits))
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn spread_high(bits: uint8x16_t) -> uint8x16_t {
        let bits = vreinterpretq_p8_u8(bits);
        vreinterpretq_u8_p16(vmull_high_p8(bits, bits))
    }

    /// Puts the bits of `upper` in the room next to those of `lower`.
    #[inline]
    #[target_feature(enable = "neon")]
    fn join(lower: uint8x16_t, upper: uint8x16_t) -> uint8x16_t {
        vorrq_u8(lower, vaddq_u8(upper, upper))
    }

    /// Two planes from their words, with the leftmost pixel in the lowest bit.
    #[inline]
    #[target_feature(enable = "neon")]
    fn two_planes(words: uint16x8_t, is_flipped: uint8x16_t) -> [uint8x8_t; 2] {
        let bytes = vreinterpretq_u8_u16(words);
        let words = vreinterpretq_u16_u8(vbslq_u8(is_flipped, bytes, vrbitq_u8(bytes)));
        [vmovn_u16(words), vshrn_n_u16::<8>(words)]
    }

    /// The pixels of eight tiles, from one or two words for each.
    #[inline]
    #[target_feature(enable = "neon")]
    fn pixels(
        words: uint16x8_t,
        more: Option<uint16x8_t>,
        is_flipped: uint8x16_t,
    ) -> [uint8x16_t; 4] {
        let [mut even, mut odd] = two_planes(words, is_flipped).map(|plane| spread(plane));
        if let Some(words) = more {
            let [second, third] = two_planes(words, is_flipped).map(|plane| spread(plane));
            (even, odd) = (join(even, second), join(odd, third));
        }
        let first = join(spread(vget_low_u8(even)), spread(vget_low_u8(odd)));
        let last = join(spread_high(even), spread_high(odd));
        let [a, b] = [first, last].map(|numbers| {
            let left = vandq_u8(numbers, vdupq_n_u8(0x0f));
            let right = vshrq_n_u8::<4>(numbers);
            [vzip1q_u8(left, right), vzip2q_u8(left, right)]
        });
        [a[0], a[1], b[0], b[1]]
    }

    /// Each byte eight times: those of two tiles in each part.
    #[inline]
    #[target_feature(enable = "neon")]
    fn for_pixels(bytes: uint8x8_t) -> [uint8x16_t; 4] {
        const PLACES: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1];
        let bytes = vcombine_u8(bytes, bytes);
        // SAFETY: these are 16 bytes.
        let first = unsafe { vld1q_u8(PLACES.as_ptr()) };
        [0, 2, 4, 6].map(|tile| vqtbl1q_u8(bytes, vorrq_u8(first, vdupq_n_u8(tile))))
    }

    /// The compiler would keep the words of the plain loop in registers, where `draw` cannot use them.
    #[inline]
    #[target_feature(enable = "neon")]
    pub fn is_empty<const PAIRS: usize>(words: &Words<PAIRS>) -> bool {
        let mut all = vdupq_n_u16(0);
        for line in &words.planes {
            for at in 0..TILES / STEP {
                all = vorrq_u16(all, some(line, at));
            }
        }
        vmaxvq_u16(all) == 0
    }

    #[target_feature(enable = "neon")]
    pub fn draw<const PAIRS: usize>(
        words: &Words<PAIRS>,
        look: Look,
        [colors, levels]: [&mut Pixels; 2],
    ) {
        let [normal, front] = look.levels.map(|level| vdup_n_u8(level));
        let output = colors.as_chunks_mut::<{ 8 * STEP }>().0.iter_mut();
        let output = output.zip(levels.as_chunks_mut::<{ 8 * STEP }>().0);
        for (at, (colors, levels)) in output.enumerate() {
            let map = some(&words.map, at);
            let number = vandq_u16(vshrq_n_u16::<10>(map), vdupq_n_u16(7));
            let first = vdupq_n_u16(look.first.into());
            let palette = vmlaq_u16(first, number, vdupq_n_u16(look.colors.into()));
            let palette = for_pixels(vmovn_u16(palette));
            let has_priority = vmovn_u16(vtstq_u16(map, vdupq_n_u16(PRIORITY)));
            let level = for_pixels(vbsl_u8(has_priority, front, normal));
            let is_flipped = vreinterpretq_u8_u16(vtstq_u16(map, vdupq_n_u16(FLIP_X)));
            let pair = |index: usize| words.planes.get(index).map(|line| some(line, at));
            let mut numbers = [vdupq_n_u8(0); 4];
            if let Some(planes) = pair(0) {
                numbers = pixels(planes, pair(1), is_flipped);
            }
            if let Some(planes) = pair(2) {
                let upper = pixels(planes, pair(3), is_flipped);
                for (numbers, upper) in numbers.iter_mut().zip(upper) {
                    *numbers = vsliq_n_u8::<4>(*numbers, upper);
                }
            }
            for part in 0..4 {
                // SAFETY: there are 64 bytes, and each part gets 16 of them.
                unsafe {
                    let color = vorrq_u8(numbers[part], palette[part]);
                    vst1q_u8(colors.as_mut_ptr().add(16 * part), color);
                    vst1q_u8(levels.as_mut_ptr().add(16 * part), level[part]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare<const PAIRS: usize>(next: &mut impl FnMut() -> u16) {
        let words = Words::<PAIRS> {
            map: std::array::from_fn(|_| next()),
            planes: std::array::from_fn(|_| std::array::from_fn(|_| next())),
        };
        let [level, other, ..] = next().to_le_bytes();
        let look = Look {
            first: if PAIRS == 1 { 96 } else { 0 },
            colors: [0, 4, 16, 0, 0][PAIRS],
            levels: [level & 15, other & 15],
        };
        let mut expected = [[0; 8 * TILES]; 2];
        let mut got = expected;
        draw_each(&words, look, expected.each_mut());
        draw(&words, look, got.each_mut());
        assert_eq!(got, expected);
        assert!(!is_empty(&words));
        let mut planes = [[0; TILES]; PAIRS];
        assert!(is_empty(&Words {
            map: words.map,
            planes
        }));
        let word = planes.as_flattened_mut();
        word[usize::from(next()) % (PAIRS * TILES)] = 1 << (next() % 16);
        assert!(!is_empty(&Words {
            map: words.map,
            planes
        }));
    }

    /// `check.sh` also runs this for ARM64, where `draw` is another function.
    #[test]
    fn neon_draws_tiles_like_the_plain_loop() {
        let mut random = 1_u32;
        let mut next = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, _, low, high] = random.to_le_bytes();
            u16::from_le_bytes([low, high])
        };
        for _ in 0..500 {
            compare::<1>(&mut next);
            compare::<2>(&mut next);
            compare::<4>(&mut next);
        }
    }
}
