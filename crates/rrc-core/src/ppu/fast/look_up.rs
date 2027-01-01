//! Turns the numbers of colors into colors. No other loop runs as often. And says in which parts of a
//! line there is anything to do.

use super::{Row, SEEN};

/// A color for each number.
pub type Table = [u16; 256];

/// Pixels that one pass does.
const STEP: usize = 16;

/// Gives the colors of whole steps of pixels.
pub fn look_up(table: &Table, numbers: &[u8], output: &mut [u16]) {
    let output = output.as_chunks_mut().0.iter_mut();
    for (output, numbers) in output.zip(numbers.as_chunks().0) {
        #[cfg(target_arch = "aarch64")]
        look_up_many(table, numbers, output);
        #[cfg(not(target_arch = "aarch64"))]
        look_up_each(table, numbers, output);
    }
}

#[cfg(any(test, not(target_arch = "aarch64")))]
fn look_up_each(table: &Table, numbers: &[u8; STEP], output: &mut [u16; STEP]) {
    for (output, &number) in output.iter_mut().zip(numbers) {
        *output = table[usize::from(number)];
    }
}

/// The processor waits for each number before it can load the color. The compiler does one pixel after
/// the other, and so waits every time. This always has something else to do meanwhile.
#[cfg(target_arch = "aarch64")]
#[inline]
fn look_up_many(table: &Table, numbers: &[u8; STEP], output: &mut [u16; STEP]) {
    let [first, second] = [0, 8].map(|at| {
        let numbers = numbers[at..].first_chunk().unwrap_or(&[0; 8]);
        u64::from_le_bytes(*numbers)
    });
    // SAFETY: a number has 8 bits, so it is always inside the table, and `output` has 32 bytes.
    unsafe {
        std::arch::asm!(
            "ubfx {a0}, {first}, #0, #8",
            "ubfx {a1}, {first}, #8, #8",
            "ubfx {a2}, {first}, #16, #8",
            "ubfx {a3}, {first}, #24, #8",
            "ubfx {a4}, {first}, #32, #8",
            "ubfx {a5}, {first}, #40, #8",
            "ubfx {a6}, {first}, #48, #8",
            "lsr {first}, {first}, #56",
            "ldrh {a0:w}, [{table}, {a0}, lsl #1]",
            "ubfx {b0}, {second}, #0, #8",
            "ldrh {a1:w}, [{table}, {a1}, lsl #1]",
            "ubfx {b1}, {second}, #8, #8",
            "ldrh {a2:w}, [{table}, {a2}, lsl #1]",
            "ubfx {b2}, {second}, #16, #8",
            "ldrh {a3:w}, [{table}, {a3}, lsl #1]",
            "ubfx {b3}, {second}, #24, #8",
            "ldrh {a4:w}, [{table}, {a4}, lsl #1]",
            "ubfx {b4}, {second}, #32, #8",
            "ldrh {a5:w}, [{table}, {a5}, lsl #1]",
            "ubfx {b5}, {second}, #40, #8",
            "ldrh {a6:w}, [{table}, {a6}, lsl #1]",
            "ubfx {b6}, {second}, #48, #8",
            "ldrh {first:w}, [{table}, {first}, lsl #1]",
            "lsr {second}, {second}, #56",
            "ldrh {b0:w}, [{table}, {b0}, lsl #1]",
            "orr {a0:w}, {a0:w}, {a1:w}, lsl #16",
            "ldrh {b1:w}, [{table}, {b1}, lsl #1]",
            "orr {a2:w}, {a2:w}, {a3:w}, lsl #16",
            "ldrh {b2:w}, [{table}, {b2}, lsl #1]",
            "orr {a4:w}, {a4:w}, {a5:w}, lsl #16",
            "ldrh {b3:w}, [{table}, {b3}, lsl #1]",
            "orr {a6:w}, {a6:w}, {first:w}, lsl #16",
            "ldrh {b4:w}, [{table}, {b4}, lsl #1]",
            "stp {a0:w}, {a2:w}, [{output}]",
            "orr {b0:w}, {b0:w}, {b1:w}, lsl #16",
            "ldrh {b5:w}, [{table}, {b5}, lsl #1]",
            "orr {b2:w}, {b2:w}, {b3:w}, lsl #16",
            "stp {a4:w}, {a6:w}, [{output}, #8]",
            "ldrh {b6:w}, [{table}, {b6}, lsl #1]",
            "ldrh {second:w}, [{table}, {second}, lsl #1]",
            "orr {b4:w}, {b4:w}, {b5:w}, lsl #16",
            "stp {b0:w}, {b2:w}, [{output}, #16]",
            "orr {b6:w}, {b6:w}, {second:w}, lsl #16",
            "stp {b4:w}, {b6:w}, [{output}, #24]",
            table = in(reg) table.as_ptr(),
            output = in(reg) output.as_mut_ptr(),
            first = inout(reg) first => _, second = inout(reg) second => _,
            a0 = out(reg) _, a1 = out(reg) _, a2 = out(reg) _, a3 = out(reg) _,
            a4 = out(reg) _, a5 = out(reg) _, a6 = out(reg) _,
            b0 = out(reg) _, b1 = out(reg) _, b2 = out(reg) _, b3 = out(reg) _,
            b4 = out(reg) _, b5 = out(reg) _, b6 = out(reg) _,
            options(nostack, preserves_flags),
        );
    }
}

pub type Vram = [u16; 0x8000];

/// A number for each pixel of a line.
pub type Line = [u16; 256];

/// Gives the numbers of the colors of a line in Mode 7: the lower byte of a word in `maps` is the number of a
/// tile, and the upper byte of its word in `pixels` the color. Only the lowest 14 and 6 bits count.
pub fn look_up_tiles(vram: &Vram, maps: &Line, pixels: &Line, colors: &mut [u8; 256]) {
    #[cfg(target_arch = "aarch64")]
    look_up_many_tiles(vram, maps, pixels, colors);
    #[cfg(not(target_arch = "aarch64"))]
    look_up_each_tile(vram, maps, pixels, colors);
}

#[cfg(any(test, not(target_arch = "aarch64")))]
fn look_up_each_tile(vram: &Vram, maps: &Line, pixels: &Line, colors: &mut [u8; 256]) {
    for (color, (map, pixel)) in colors.iter_mut().zip(maps.iter().zip(pixels)) {
        let [tile, _] = vram[usize::from(map & 0x3fff)].to_le_bytes();
        [_, *color] = vram[usize::from(tile) << 6 | usize::from(pixel & 63)].to_le_bytes();
    }
}

/// Two loads for each pixel, and the second waits for the first. The others go in between.
/// Eight pixels in a pass. The loop is here because the compiler would repeat all of it 32 times.
#[cfg(target_arch = "aarch64")]
fn look_up_many_tiles(vram: &Vram, maps: &Line, pixels: &Line, colors: &mut [u8; 256]) {
    // SAFETY: 32 passes read 16 bytes of `maps` and `pixels` and write 8 of `colors`, which is all of
    // them. Both places in `vram` have at most 14 bits, so they are inside.
    unsafe {
        std::arch::asm!(
            "2:",
            "ldp {maps_0}, {maps_1}, [{maps}], #16",
            "ldp {pixels_0}, {pixels_1}, [{pixels}], #16",
            "ubfx {a0}, {maps_0}, #0, #14",
            "ubfx {a1}, {maps_0}, #16, #14",
            "ubfx {a2}, {maps_0}, #32, #14",
            "ubfx {maps_0}, {maps_0}, #48, #14",
            "ldrh {a0:w}, [{vram}, {a0}, lsl #1]",
            "ubfx {a4}, {maps_1}, #0, #14",
            "ldrh {a1:w}, [{vram}, {a1}, lsl #1]",
            "ubfx {a5}, {maps_1}, #16, #14",
            "ldrh {a2:w}, [{vram}, {a2}, lsl #1]",
            "ubfx {a6}, {maps_1}, #32, #14",
            "ldrh {maps_0:w}, [{vram}, {maps_0}, lsl #1]",
            "ubfx {maps_1}, {maps_1}, #48, #14",
            "ldrh {a4:w}, [{vram}, {a4}, lsl #1]",
            "ubfx {b0}, {pixels_0}, #0, #6",
            "ldrh {a5:w}, [{vram}, {a5}, lsl #1]",
            "ubfx {b1}, {pixels_0}, #16, #6",
            "ldrh {a6:w}, [{vram}, {a6}, lsl #1]",
            "ubfx {b2}, {pixels_0}, #32, #6",
            "ldrh {maps_1:w}, [{vram}, {maps_1}, lsl #1]",
            "ubfx {pixels_0}, {pixels_0}, #48, #6",
            "bfi {b0}, {a0}, #6, #8",
            "bfi {b1}, {a1}, #6, #8",
            "ubfx {b4}, {pixels_1}, #0, #6",
            "ubfx {b5}, {pixels_1}, #16, #6",
            "ldrh {b0:w}, [{vram}, {b0}, lsl #1]",
            "bfi {b2}, {a2}, #6, #8",
            "ldrh {b1:w}, [{vram}, {b1}, lsl #1]",
            "bfi {pixels_0}, {maps_0}, #6, #8",
            "ubfx {b6}, {pixels_1}, #32, #6",
            "ubfx {pixels_1}, {pixels_1}, #48, #6",
            "ldrh {b2:w}, [{vram}, {b2}, lsl #1]",
            "bfi {b4}, {a4}, #6, #8",
            "ldrh {pixels_0:w}, [{vram}, {pixels_0}, lsl #1]",
            "bfi {b5}, {a5}, #6, #8",
            "bfi {b6}, {a6}, #6, #8",
            "bfi {pixels_1}, {maps_1}, #6, #8",
            "ldrh {b4:w}, [{vram}, {b4}, lsl #1]",
            // The upper bytes of two words become one word.
            "bfxil {b1:w}, {b0:w}, #8, #8",
            "ldrh {b5:w}, [{vram}, {b5}, lsl #1]",
            "bfxil {pixels_0:w}, {b2:w}, #8, #8",
            "ldrh {b6:w}, [{vram}, {b6}, lsl #1]",
            "ldrh {pixels_1:w}, [{vram}, {pixels_1}, lsl #1]",
            "orr {b1}, {b1}, {pixels_0}, lsl #16",
            "bfxil {b5:w}, {b4:w}, #8, #8",
            "orr {b1}, {b1}, {b5}, lsl #32",
            "bfxil {pixels_1:w}, {b6:w}, #8, #8",
            "subs {passes:w}, {passes:w}, #1",
            "orr {b1}, {b1}, {pixels_1}, lsl #48",
            "str {b1}, [{colors}], #8",
            "b.ne 2b",
            passes = inout(reg) 32 => _,
            vram = in(reg) vram.as_ptr(),
            maps = inout(reg) maps.as_ptr() => _, pixels = inout(reg) pixels.as_ptr() => _,
            colors = inout(reg) colors.as_mut_ptr() => _,
            maps_0 = out(reg) _, maps_1 = out(reg) _,
            pixels_0 = out(reg) _, pixels_1 = out(reg) _,
            a0 = out(reg) _, a1 = out(reg) _, a2 = out(reg) _,
            a4 = out(reg) _, a5 = out(reg) _, a6 = out(reg) _,
            b0 = out(reg) _, b1 = out(reg) _, b2 = out(reg) _,
            b4 = out(reg) _, b5 = out(reg) _, b6 = out(reg) _,
            options(nostack),
        );
    }
}

/// A line has so many parts of 32 pixels.
pub const PARTS: usize = 8;

/// Tells for each part of a line whether any pixel has one of `bits` in both `one` and `two`. If none
/// has, the answer is 0.
#[inline]
pub fn parts_with(one: &[u8; 256], two: &[u8; 256], bits: u8) -> [u8; PARTS] {
    parts_where::<false>(one, two, bits)
}

/// Tells for each part of a line whether any pixel lacks one of `bits` in `one` or `two`. If none does, the
/// answer is 0.
#[inline]
pub fn parts_without(one: &[u8; 256], two: &[u8; 256], bits: u8) -> [u8; PARTS] {
    parts_where::<true>(one, two, bits)
}

#[inline]
fn parts_where<const LACKS: bool>(one: &[u8; 256], two: &[u8; 256], bits: u8) -> [u8; PARTS] {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: every ARM64 processor has NEON.
    return unsafe { parts_where_many::<LACKS>(one, two, bits) };
    #[cfg(not(target_arch = "aarch64"))]
    parts_where_each::<LACKS>(one, two, bits)
}

#[cfg(any(test, not(target_arch = "aarch64")))]
fn parts_where_each<const LACKS: bool>(one: &[u8; 256], two: &[u8; 256], bits: u8) -> [u8; PARTS] {
    let mut found = [0; PARTS];
    for (x, (one, two)) in one.iter().zip(two).enumerate() {
        let both = one & two;
        found[x / (256 / PARTS)] |= if LACKS { !both } else { both } & bits;
    }
    found
}

/// The way back from a vector is long, so all parts take it together.
#[cfg(target_arch = "aarch64")]
#[inline]
#[target_feature(enable = "neon")]
fn parts_where_many<const LACKS: bool>(one: &[u8; 256], two: &[u8; 256], bits: u8) -> [u8; PARTS] {
    use std::arch::aarch64::{
        uint8x16_t, vandq_u8, vdupq_n_u8, vgetq_lane_u64, vld1q_u8, vmvnq_u8, vorrq_u8, vpmaxq_u8,
        vreinterpretq_u64_u8,
    };
    let (one, two) = (one.as_chunks::<16>().0, two.as_chunks::<16>().0);
    // SAFETY: a reference to 16 numbers.
    let load = |pixels: &[u8; 16]| unsafe { vld1q_u8(pixels.as_ptr()) };
    let both = |at: usize| {
        let both = vandq_u8(load(&one[at]), load(&two[at]));
        if LACKS { vmvnq_u8(both) } else { both }
    };
    let parts: [uint8x16_t; PARTS] =
        std::array::from_fn(|part| vorrq_u8(both(2 * part), both(2 * part + 1)));
    // Without the other bits, the highest value is 0 only if all are.
    let bits = vdupq_n_u8(bits);
    let halves: [uint8x16_t; PARTS / 2] = std::array::from_fn(|at| {
        vpmaxq_u8(
            vandq_u8(parts[2 * at], bits),
            vandq_u8(parts[2 * at + 1], bits),
        )
    });
    let left = vpmaxq_u8(halves[0], halves[1]);
    let all = vpmaxq_u8(left, vpmaxq_u8(halves[2], halves[3]));
    let all = vreinterpretq_u64_u8(vpmaxq_u8(all, all));
    vgetq_lane_u64::<0>(all).to_le_bytes()
}

/// The groups of 16 colors that the seen pixels of a row have, one bit for each.
pub fn groups(colors: &Row) -> u16 {
    let colors = colors[SEEN].as_chunks::<16>().0;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: every ARM64 processor has NEON.
    return unsafe { groups_of_many(colors) };
    #[cfg(not(target_arch = "aarch64"))]
    groups_of_each(colors)
}

#[cfg(any(test, not(target_arch = "aarch64")))]
fn groups_of_each(colors: &[[u8; 16]]) -> u16 {
    let groups = colors.as_flattened().iter().map(|color| 1 << (color >> 4));
    groups.fold(0, |all, group: u16| all | group)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
fn groups_of_many(colors: &[[u8; 16]]) -> u16 {
    use std::arch::aarch64::{
        uint8x16_t, vdupq_n_u8, vgetq_lane_u64, vld1q_u8, vorrq_u8, vqtbl1q_u8,
        vreinterpretq_u64_u8, vshrq_n_u8,
    };
    // The bits of the first eight groups, and those of the others.
    const BITS: [[u8; 16]; 2] = [
        [1, 2, 4, 8, 16, 32, 64, 128, 0, 0, 0, 0, 0, 0, 0, 0],
        [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 4, 8, 16, 32, 64, 128],
    ];
    // SAFETY: a reference to 16 numbers.
    let load = |numbers: &[u8; 16]| unsafe { vld1q_u8(numbers.as_ptr()) };
    let bits = [load(&BITS[0]), load(&BITS[1])];
    let mut found = [vdupq_n_u8(0); 2];
    for colors in colors {
        let groups = vshrq_n_u8::<4>(load(colors));
        for half in 0..2 {
            found[half] = vorrq_u8(found[half], vqtbl1q_u8(bits[half], groups));
        }
    }
    let together = |found: uint8x16_t| {
        let found = vreinterpretq_u64_u8(found);
        let all = vgetq_lane_u64::<0>(found) | vgetq_lane_u64::<1>(found);
        all.to_le_bytes().into_iter().fold(0, |all, one| all | one)
    };
    u16::from_le_bytes(found.map(together))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ppu::fast::WIDTH;

    #[test]
    fn neon_finds_the_same_pixels_of_mode_7() {
        let mut random = 1_u32;
        let mut next = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            u16::try_from(random >> 16).unwrap()
        };
        let vram = std::array::from_fn(|_| next());
        for _ in 0..100 {
            let [maps, pixels] = [(); 2].map(|()| std::array::from_fn(|_| next()));
            let (mut got, mut expected) = ([0; 256], [0; 256]);
            look_up_tiles(&vram, &maps, &pixels, &mut got);
            look_up_each_tile(&vram, &maps, &pixels, &mut expected);
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn neon_finds_the_same_parts() {
        for x in 0..256 {
            for bits in [1, 0xfe] {
                for (one, two) in [(0xff, 1), (2, 0xff), (0x80, 0x80), (1, 2)] {
                    let (mut left, mut right) = ([0; 256], [0; 256]);
                    (left[x], right[x]) = (one, two);
                    let found = parts_with(&left, &right, bits).map(|part| part != 0);
                    let expected =
                        std::array::from_fn(|part| part == x / 32 && one & two & bits != 0);
                    assert_eq!(found, expected);
                    let each = parts_where_each::<false>(&left, &right, bits).map(|part| part != 0);
                    assert_eq!(each, expected);
                    // The same place lacks what the others have.
                    let (mut left, mut right) = ([0xff; 256], [0xff; 256]);
                    (left[x], right[x]) = (one, two);
                    let found = parts_without(&left, &right, bits).map(|part| part != 0);
                    let expected =
                        std::array::from_fn(|part| part == x / 32 && one & two & bits != bits);
                    assert_eq!(found, expected);
                    let each = parts_where_each::<true>(&left, &right, bits).map(|part| part != 0);
                    assert_eq!(each, expected);
                }
            }
        }
    }

    #[test]
    fn neon_finds_the_same_groups_of_colors() {
        for color in 0..=255 {
            for (x, other) in [(0, 0), (7, 0xff), (8, 0x7f), (255, 0x80)] {
                let mut row = [other; WIDTH];
                // What is not seen does not count.
                (row[SEEN.start - 1], row[SEEN.end]) = (0x30, 0xc0);
                row[SEEN][x] = color;
                let expected = 1_u16 << (color >> 4) | 1 << (other >> 4);
                assert_eq!(groups(&row), expected);
                assert_eq!(groups_of_each(row[SEEN].as_chunks().0), expected);
            }
        }
    }

    /// `check.sh` also runs this for ARM64, where `look_up` is another function.
    #[test]
    fn neon_looks_up_like_the_plain_loop() {
        let mut random = 1_u32;
        let mut next = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            u16::try_from(random >> 16).unwrap()
        };
        let table = std::array::from_fn(|_| next());
        for _ in 0..1000 {
            let numbers: [u8; 32] = std::array::from_fn(|_| next().to_le_bytes()[0]);
            let mut got = [0; 32];
            look_up(&table, &numbers, &mut got);
            let (numbers, _) = numbers.as_chunks();
            for (numbers, got) in numbers.iter().zip(got.as_chunks().0) {
                let mut expected = [0; STEP];
                look_up_each(&table, numbers, &mut expected);
                assert_eq!(*got, expected);
            }
        }
    }
}
