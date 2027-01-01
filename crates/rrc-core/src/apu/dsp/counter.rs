//! The counter that all envelopes and the noise share.
//!
//! Follows ares, `ares/sfc/dsp/counter.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use crate::state::{Field, State};

/// Every rate divides this.
const RANGE: u16 = 2048 * 5 * 3;

/// Samples between two steps, for each rate. Rate 0 never steps.
const PERIODS: [u16; 32] = [
    0, 2048, 1536, 1280, 1024, 768, 640, 512, 384, 320, 256, 192, 160, 128, 96, 80, 64, 48, 40, 32,
    24, 20, 16, 12, 10, 8, 6, 5, 4, 3, 2, 1,
];

/// The rates do not step at the same time. Every third one has the same distance.
const OFFSETS: [u16; 3] = [536, 0, 1040];

#[derive(Clone, Copy, Debug, Default)]
pub struct Counter {
    value: u16,
}

impl Counter {
    pub fn step(&mut self) {
        self.value = self.value.checked_sub(1).unwrap_or(RANGE - 1);
    }

    /// The counter this many samples later.
    pub fn after(self, samples: usize) -> Self {
        let samples = u16::try_from(samples % usize::from(RANGE)).unwrap_or(0);
        Self {
            value: (self.value + RANGE - samples) % RANGE,
        }
    }

    /// Samples from one step at this rate to the next, 0 when it never steps.
    pub fn period(rate: u8) -> usize {
        PERIODS[usize::from(rate)].into()
    }

    /// Samples until something at this rate steps, 0 when it steps now. `None`: never.
    pub fn until(self, rate: u8) -> Option<usize> {
        let rate = usize::from(rate);
        let period = PERIODS[rate];
        (period != 0).then(|| ((self.value + OFFSETS[rate % 3]) % period).into())
    }

    /// Whether something at this rate (0 to 31) steps now.
    pub fn fires(&self, rate: u8) -> bool {
        let rate = usize::from(rate);
        let period = PERIODS[rate];
        period != 0 && (self.value + OFFSETS[rate % 3]).is_multiple_of(period)
    }
}

impl Field for Counter {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.value]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_knows_when_a_rate_steps_next() {
        for value in (0..RANGE).step_by(97) {
            for rate in 0..32 {
                let now = Counter { value };
                let mut then = now;
                let mut samples = 0;
                while !then.fires(rate) && samples < 2048 {
                    then.step();
                    samples += 1;
                }
                assert_eq!(now.after(samples).value, then.value);
                assert_eq!(now.until(rate), (samples < 2048).then_some(samples));
            }
        }
    }
}
