//! Makes the samples of a voice out of those of its source.

use super::super::gauss::WEIGHTS;
use super::MOST;

/// Samples of the source that a voice keeps.
pub const KEPT: usize = 12;
/// Those, and the most that can be decoded in one go: four for each sample that is made.
pub const DECODED: usize = KEPT + 4 * MOST;

/// How many samples the loops do at a time.
pub const STEP: usize = 8;

/// A sample times a weight or an envelope. Both are below 2,048, so it always fits.
#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline]
pub fn weigh(sample: i16, weight: i16) -> i16 {
    #[allow(clippy::cast_possible_truncation, reason = "see above")]
    let weighed = ((i32::from(sample) * i32::from(weight)) >> 11) as i16;
    weighed
}

/// The first of four samples in the source, and the number of their weights.
#[inline]
const fn parts(position: u32) -> (usize, usize) {
    (position as usize >> 12, position as usize >> 4 & 0xff)
}

/// Joins four samples for each position. A position is where a sample is in the source, in 4096ths: it
/// lies between the second and the third sample from there on. There must be whole steps of them.
#[cfg(not(target_arch = "aarch64"))]
pub fn join(source: &[i16; DECODED], positions: &[u32], joined: &mut [i16]) {
    join_each(source, positions, joined);
}

/// One at a time.
#[cfg(any(test, not(target_arch = "aarch64")))]
fn join_each(source: &[i16; DECODED], positions: &[u32], joined: &mut [i16]) {
    for (joined, &position) in joined.iter_mut().zip(positions) {
        let (first, weights) = parts(position);
        let samples = source[first..].first_chunk().unwrap_or(&[0; 4]);
        let part = |index: usize| weigh(samples[index], WEIGHTS[weights][index]);
        // The chip adds the first three without a limit.
        let sum = part(0).wrapping_add(part(1)).wrapping_add(part(2));
        *joined = sum.saturating_add(part(3)) & !1;
    }
}

/// The same.
#[cfg(target_arch = "aarch64")]
#[allow(
    clippy::inline_always,
    reason = "the compiler decides otherwise when unrelated code changes, and then a call costs 1%"
)]
#[inline(always)]
pub fn join(source: &[i16; DECODED], positions: &[u32], joined: &mut [i16]) {
    // SAFETY: every ARM64 processor has NEON.
    unsafe { join_eight(source, positions, joined) };
}

/// Eight at a time.
#[cfg(target_arch = "aarch64")]
#[allow(
    clippy::inline_always,
    reason = "the compiler decides otherwise when unrelated code changes, and then a call costs 1%"
)]
#[inline(always)]
#[target_feature(enable = "neon")]
fn join_eight(source: &[i16; DECODED], positions: &[u32], joined: &mut [i16]) {
    use std::arch::aarch64::{
        vaddq_s16, vandq_s16, vdupq_n_s16, vqaddq_s16, vst1q_s16, vuzp1q_s16, vuzp2q_s16,
    };
    // Asking once is faster than asking for each position.
    let last = positions
        .iter()
        .fold(0, |last, &position| last.max(position));
    assert!(parts(last).0 + 4 <= DECODED, "a position after the source");
    let output = joined.as_chunks_mut::<STEP>().0.iter_mut();
    for (joined, &[a, b, c, d, e, f, g, h]) in output.zip(positions.as_chunks::<STEP>().0) {
        // Without closures: the compiler sometimes made calls of them.
        // SAFETY: `last` is the largest position, and the source has four samples there.
        let (ab, cd, ef, gh) = unsafe {
            (
                products(source, a, b),
                products(source, c, d),
                products(source, e, f),
                products(source, g, h),
            )
        };
        let [left, right] = [vuzp1q_s16(ab, cd), vuzp1q_s16(ef, gh)];
        let (first, third) = (vuzp1q_s16(left, right), vuzp2q_s16(left, right));
        let [left, right] = [vuzp2q_s16(ab, cd), vuzp2q_s16(ef, gh)];
        let (second, fourth) = (vuzp1q_s16(left, right), vuzp2q_s16(left, right));
        // The chip adds the first three without a limit.
        let sum = vaddq_s16(vaddq_s16(first, second), third);
        let sum = vandq_s16(vqaddq_s16(sum, fourth), vdupq_n_s16(!1));
        // SAFETY: `joined` is a reference to eight numbers.
        unsafe { vst1q_s16(joined.as_mut_ptr(), sum) };
    }
}

/// `WEIGHTS` as `SQDMULH` needs them. It doubles a product and keeps the upper half.
#[cfg(target_arch = "aarch64")]
static FACTORS: [[i16; 4]; 256] = {
    let mut factors = WEIGHTS;
    let mut at = 0;
    while at < 4 * factors.len() {
        factors[at / 4][at % 4] <<= 4;
        at += 1;
    }
    factors
};

/// The four samples at each of two positions, times their weights.
///
/// # Safety
/// The source must have four samples from each position on.
#[cfg(target_arch = "aarch64")]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn products(source: &[i16; DECODED], low: u32, high: u32) -> std::arch::aarch64::int16x8_t {
    use std::arch::aarch64::{vcombine_s16, vld1_s16, vqdmulhq_s16};
    let ((low, low_weights), (high, high_weights)) = (parts(low), parts(high));
    // SAFETY: the caller knows that there are four samples, and there are four weights.
    let (samples, factors) = unsafe {
        let source = source.as_ptr();
        (
            vcombine_s16(vld1_s16(source.add(low)), vld1_s16(source.add(high))),
            vcombine_s16(
                vld1_s16(FACTORS[low_weights].as_ptr()),
                vld1_s16(FACTORS[high_weights].as_ptr()),
            ),
        )
    };
    vqdmulhq_s16(samples, factors)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `check.sh` also runs this for ARM64, where `join` is another function.
    #[test]
    fn neon_joins_like_the_plain_loop() {
        let mut random = 1_u32;
        let mut next = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            random >> 8
        };
        for round in 0..2000 {
            // Some rounds have only the loudest samples, where the sums reach their limits.
            let source = std::array::from_fn(|_| {
                let [low, high, ..] = next().to_le_bytes();
                let sample = i16::from_le_bytes([low, high]);
                let loudest = if sample < 0 { i16::MIN } else { i16::MAX };
                if round % 2 == 0 { sample } else { loudest }
            });
            let last = u32::try_from((DECODED - 3) << 12).unwrap();
            let positions: [u32; MOST] = std::array::from_fn(|_| next() % last);
            let (mut expected, mut got) = ([0; MOST], [0; MOST]);
            join_each(&source, &positions, &mut expected);
            join(&source, &positions, &mut got);
            assert_eq!(got, expected, "round {round}");
        }
    }
}
