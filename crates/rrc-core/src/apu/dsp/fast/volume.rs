//! Samples times volumes: the mix of the voices, and the filter of the echo.

/// The filter of the echo looks at so many samples.
pub const TAPS: usize = 8;

/// A sample times a volume. The product of the largest two does not fit and wraps, as in the chip.
#[inline]
pub fn scale(sample: i16, volume: i8) -> i16 {
    #[allow(clippy::cast_possible_truncation, reason = "it wraps, as in the chip")]
    let scaled = ((i32::from(sample) * i32::from(volume)) >> 7) as i16;
    scaled
}

/// Adds the samples of a track. There must be whole steps of them.
pub fn add(sum: &mut [i16], track: &[i16], volume: i8) {
    #[cfg(target_arch = "aarch64")]
    if volume != i8::MIN {
        // SAFETY: every ARM64 processor has NEON.
        return unsafe { neon::add(sum, track, volume) };
    }
    add_each(sum, track, volume);
}

fn add_each(sum: &mut [i16], track: &[i16], volume: i8) {
    for (sum, &sample) in sum.iter_mut().zip(track) {
        *sum = sum.saturating_add(scale(sample, volume));
    }
}

/// Makes whole steps of samples as loud as the envelope says, which is below 2,048 everywhere.
pub fn fade(samples: &mut [i16], envelopes: &[i16]) {
    #[cfg(not(target_arch = "aarch64"))]
    fade_each(samples, envelopes);
    #[cfg(target_arch = "aarch64")]
    // SAFETY: every ARM64 processor has NEON.
    unsafe {
        neon::fade(samples, envelopes);
    }
}

#[cfg(any(test, not(target_arch = "aarch64")))]
fn fade_each(samples: &mut [i16], envelopes: &[i16]) {
    for (sample, &envelope) in samples.iter_mut().zip(envelopes) {
        *sample = super::join::weigh(*sample, envelope) & !1;
    }
}

/// The filter of the echo.
#[derive(Clone, Copy)]
pub struct Filter {
    weights: [i8; TAPS],
    /// The smallest weight is left to the plain loops.
    #[cfg(target_arch = "aarch64")]
    is_usual: bool,
}

impl Filter {
    pub fn new(weights: [i8; TAPS]) -> Self {
        Self {
            weights,
            #[cfg(target_arch = "aarch64")]
            is_usual: !weights.contains(&i8::MIN),
        }
    }

    /// Filters whole steps of samples. Each comes from `TAPS` samples of `history`, which begins with the
    /// oldest one for the first of `heard`.
    pub fn run(&self, history: &[i16], heard: &mut [i16]) {
        #[cfg(target_arch = "aarch64")]
        if self.is_usual {
            // SAFETY: every ARM64 processor has NEON.
            return unsafe { neon::filter(history, self.weights, heard) };
        }
        self.run_each(history, heard);
    }

    fn run_each(&self, history: &[i16], heard: &mut [i16]) {
        for (heard, samples) in heard.iter_mut().zip(history.array_windows()) {
            *heard = self.one_plain(samples);
        }
    }

    /// What is heard after these samples, the oldest first.
    #[inline]
    pub fn one(&self, samples: &[i16; TAPS]) -> i16 {
        #[cfg(target_arch = "aarch64")]
        if self.is_usual {
            // SAFETY: every ARM64 processor has NEON.
            return unsafe { neon::filter_one(samples, self.weights) };
        }
        self.one_plain(samples)
    }

    fn one_plain(&self, samples: &[i16; TAPS]) -> i16 {
        let parts: [i16; TAPS] = std::array::from_fn(|tap| scale(samples[tap], self.weights[tap]));
        let sum = parts[..TAPS - 1]
            .iter()
            .fold(0, |sum: i16, &part| sum.wrapping_add(part));
        // Only the last addition has a limit.
        sum.saturating_add(parts[TAPS - 1]) & !1
    }
}

/// `SQDMULH` doubles a product and keeps the upper half. With the volume in the upper byte that is
/// `scale`, but for the smallest sample times the smallest volume, which must not come here.
#[cfg(target_arch = "aarch64")]
mod neon {
    use super::super::join::STEP;
    use super::TAPS;
    use std::arch::aarch64::{
        int16x8_t, vaddq_s16, vaddvq_s16, vandq_s16, vdupq_n_s16, vgetq_lane_s16, vld1_s8,
        vld1q_s16, vqaddq_s16, vqdmulhq_s16, vshll_n_s8, vshlq_n_s16, vst1q_s16,
    };

    #[inline]
    #[target_feature(enable = "neon")]
    fn factor(volume: i8) -> int16x8_t {
        vdupq_n_s16(i16::from(volume) << 8)
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn load(samples: &[i16; STEP]) -> int16x8_t {
        // SAFETY: a reference to eight numbers.
        unsafe { vld1q_s16(samples.as_ptr()) }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    fn store(samples: &mut [i16; STEP], values: int16x8_t) {
        // SAFETY: a reference to eight numbers.
        unsafe { vst1q_s16(samples.as_mut_ptr(), values) };
    }

    #[target_feature(enable = "neon")]
    pub fn add(sum: &mut [i16], track: &[i16], volume: i8) {
        let volume = factor(volume);
        for (sum, track) in sum.as_chunks_mut().0.iter_mut().zip(track.as_chunks().0) {
            let scaled = vqdmulhq_s16(load(track), volume);
            store(sum, vqaddq_s16(load(sum), scaled));
        }
    }

    #[target_feature(enable = "neon")]
    pub fn fade(samples: &mut [i16], envelopes: &[i16]) {
        let samples = samples.as_chunks_mut().0.iter_mut();
        for (samples, envelopes) in samples.zip(envelopes.as_chunks().0) {
            let faded = vqdmulhq_s16(load(samples), vshlq_n_s16::<4>(load(envelopes)));
            store(samples, vandq_s16(faded, vdupq_n_s16(!1)));
        }
    }

    #[target_feature(enable = "neon")]
    pub fn filter(history: &[i16], weights: [i8; TAPS], heard: &mut [i16]) {
        let weights = weights.map(|weight| factor(weight));
        let samples = history.windows(STEP + TAPS - 1).step_by(STEP);
        for (heard, samples) in heard.as_chunks_mut().0.iter_mut().zip(samples) {
            let part = |tap: usize| {
                let samples = samples[tap..].first_chunk().unwrap_or(&[0; STEP]);
                vqdmulhq_s16(load(samples), weights[tap])
            };
            let first = vaddq_s16(vaddq_s16(part(0), part(1)), vaddq_s16(part(2), part(3)));
            let sum = vaddq_s16(vaddq_s16(first, vaddq_s16(part(4), part(5))), part(6));
            // Only the last addition has a limit.
            store(heard, vandq_s16(vqaddq_s16(sum, part(7)), vdupq_n_s16(!1)));
        }
    }

    #[inline]
    #[target_feature(enable = "neon")]
    pub fn filter_one(samples: &[i16; TAPS], weights: [i8; TAPS]) -> i16 {
        // SAFETY: a reference to eight numbers.
        let weights = vshlq_n_s16::<1>(vshll_n_s8::<7>(unsafe { vld1_s8(weights.as_ptr()) }));
        let parts = vqdmulhq_s16(load(samples), weights);
        let last = vgetq_lane_s16::<7>(parts);
        let sum = vaddvq_s16(parts).wrapping_sub(last);
        // Only the last addition has a limit.
        sum.saturating_add(last) & !1
    }
}

#[cfg(test)]
mod tests {
    use super::super::MOST;
    use super::*;

    /// Random bytes, and often the smallest and the largest.
    struct Random(u32);

    impl Random {
        fn byte(&mut self) -> u8 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, _, choice, byte] = self.0.to_le_bytes();
            match choice {
                0..32 => 0x80,
                32..64 => 0x7f,
                _ => byte,
            }
        }

        fn samples<const COUNT: usize>(&mut self) -> [i16; COUNT] {
            std::array::from_fn(|_| match self.byte() {
                0x80 => i16::MIN,
                0x7f => i16::MAX,
                high => i16::from_be_bytes([high, self.byte()]),
            })
        }
    }

    /// `check.sh` also runs these for ARM64, where the tested functions are others.
    #[test]
    fn neon_adds_like_the_plain_loop() {
        let mut random = Random(1);
        for round in 0..4000 {
            let (sum, track): ([i16; MOST], [i16; MOST]) = (random.samples(), random.samples());
            let volume = random.byte().cast_signed();
            let (mut expected, mut got) = (sum, sum);
            add_each(&mut expected, &track, volume);
            add(&mut got, &track, volume);
            assert_eq!(got, expected, "round {round}, volume {volume}");
        }
    }

    #[test]
    fn neon_fades_like_the_plain_loop() {
        let mut random = Random(3);
        for round in 0..4000 {
            let samples: [i16; MOST] = random.samples();
            let envelopes = random.samples::<MOST>().map(|envelope| envelope & 0x7ff);
            let (mut expected, mut got) = (samples, samples);
            fade_each(&mut expected, &envelopes);
            fade(&mut got, &envelopes);
            assert_eq!(got, expected, "round {round}");
        }
    }

    #[test]
    fn neon_filters_like_the_plain_loop() {
        let mut random = Random(2);
        for round in 0..4000 {
            let history: [i16; MOST + TAPS] = random.samples();
            let mut weights = [0; TAPS].map(|_: i8| random.byte().cast_signed());
            // The smallest weight is left to the plain loop, so most rounds have none.
            if round % 4 != 0 {
                weights = weights.map(|weight| weight.max(-127));
            }
            let filter = Filter::new(weights);
            let (mut expected, mut got) = ([0; MOST], [0; MOST]);
            filter.run_each(&history, &mut expected);
            filter.run(&history, &mut got);
            assert_eq!(got, expected, "round {round}, weights {weights:?}");
            let singles = history.array_windows().map(|samples| filter.one(samples));
            assert!(singles.take(MOST).eq(expected), "round {round}, one by one");
        }
    }
}
