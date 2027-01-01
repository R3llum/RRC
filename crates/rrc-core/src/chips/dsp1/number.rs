//! How the DSP-1 calculates: fractions of 15 bits, numbers with an exponent, angles and roots.
//!
//! All values are 16 bits wide on the chip, and `i32` here. An angle of 32768 is half a turn.

use crate::state::{Field, State};
use std::sync::LazyLock;

/// 1, or as near as 15 bits come to it.
pub const ONE: i32 = 0x7fff;
/// Entries of the sine table in a quarter of a turn.
const QUARTER: usize = 64;

static SINES: LazyLock<[i32; 3 * QUARTER]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let angle = f64::from(small(index)) / 128.0 * std::f64::consts::PI;
        whole(angle.sin() * 32768.0).clamp(-ONE, ONE)
    })
});
/// The part of an angle that is between two entries, in radians. The chip has 710 for 226 * pi,
/// which is 709.9999.
static STEPS: LazyLock<[i32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|index| whole(f64::from(small(index)) * std::f64::consts::PI + 0.001))
});
/// First guesses of `1 / x` for x from 0.5 to 1.
static INVERSES: LazyLock<[i32; 128]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let x = 0x4000 + 128 * small(index);
        (((1 << 29) + x / 2) / x).min(ONE)
    })
});
/// Square roots of 0 to 1.
static ROOTS: LazyLock<[i32; 65]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        whole(f64::from(ONE) * (f64::from(small(index)) / 64.0).sqrt() + 0.001)
    })
});

/// Table indexes are small.
fn small(index: usize) -> i32 {
    i32::try_from(index).unwrap_or(i32::MAX)
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the tables hold the whole part of numbers of 16 bits"
)]
const fn whole(value: f64) -> i32 {
    value as i32
}

/// What is left of a value in 16 bits.
#[allow(clippy::cast_possible_truncation, reason = "that is its purpose")]
#[must_use]
pub const fn wrap(value: i32) -> i32 {
    value as i16 as i32
}

/// The product of two fractions. -1 * -1 becomes -1.
#[must_use]
pub const fn times(a: i32, b: i32) -> i32 {
    wrap((a * b) >> 15)
}

/// The sum of the products, each rounded for itself.
#[must_use]
pub fn dot(a: [i32; 3], b: [i32; 3]) -> i32 {
    a.iter().zip(b).map(|(&a, b)| times(a, b)).sum()
}

/// `value` * 2^`exponent`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scaled {
    pub value: i32,
    pub exponent: i32,
}

impl Scaled {
    /// The same number with all 16 bits in use.
    #[must_use]
    pub const fn new(mut value: i32, mut exponent: i32) -> Self {
        if value == 0 {
            exponent -= 15;
            return Self { value, exponent };
        }
        while wrap(value) != value {
            value >>= 1;
            exponent += 1;
        }
        while value >= -0x4000 && value < 0x4000 {
            value <<= 1;
            exponent -= 1;
        }
        Self { value, exponent }
    }

    /// From the sum of products of two fractions.
    #[must_use]
    pub const fn from_products(sum: i32) -> Self {
        let mut value = sum << 1;
        if value == 0 {
            return Self {
                value,
                exponent: -31,
            };
        }
        let mut exponent = 0;
        while value >= -0x4000_0000 && value < 0x4000_0000 {
            value <<= 1;
            exponent -= 1;
        }
        Self {
            value: value >> 16,
            exponent,
        }
    }

    #[must_use]
    pub const fn times(self, other: Self) -> Self {
        Self::new(
            times(self.value, other.value),
            self.exponent + other.exponent,
        )
    }

    /// As a whole number, or the largest one there is.
    #[must_use]
    pub const fn limited(self) -> i32 {
        match self.exponent {
            1.. => self.value.signum() * ONE,
            -15..=0 => self.value >> -self.exponent,
            _ => 0,
        }
    }

    #[must_use]
    pub fn inverse(self) -> Self {
        if self.value == 0 {
            return Self {
                value: ONE,
                exponent: 47,
            };
        }
        let mut x = self.value.abs().min(ONE);
        let mut exponent = 1 - self.exponent;
        while x < 0x4000 {
            x <<= 1;
            exponent += 1;
        }
        let is_negative = self.value < 0;
        if x == 0x4000 {
            // 1 is just too large, but -1 is not.
            return if is_negative {
                Self {
                    value: -0x4000,
                    exponent: exponent + 1,
                }
            } else {
                Self {
                    value: ONE,
                    exponent,
                }
            };
        }
        let mut guess = INVERSES[(x.unsigned_abs() as usize - 0x4000) >> 7];
        for _ in 0..2 {
            guess = wrap((guess + times(-guess, times(x, guess))) << 1);
        }
        let value = if is_negative { -guess } else { guess };
        Self {
            value,
            exponent: wrap(exponent),
        }
    }
}

impl Field for Scaled {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.value, &mut self.exponent]);
    }
}

/// The entry of an angle in the sine table, and the rest in radians.
fn split(angle: i32) -> (usize, i32) {
    let angle = angle.unsigned_abs() as usize;
    (angle >> 8, STEPS[angle & 0xff])
}

#[must_use]
pub fn sin(angle: i32) -> i32 {
    if angle == -0x8000 {
        return 0;
    }
    let (at, rest) = split(angle);
    let value = SINES[at] + times(rest, SINES[at + QUARTER]);
    angle.signum() * value.min(ONE)
}

#[must_use]
pub fn cos(angle: i32) -> i32 {
    if angle == -0x8000 {
        return angle;
    }
    let (at, rest) = split(angle);
    let value = SINES[at + QUARTER] - times(rest, SINES[at]);
    if value < -0x8000 { -ONE } else { value }
}

/// Turns a point by an angle whose sine and cosine are given.
#[must_use]
pub const fn turn(x: i32, y: i32, sin: i32, cos: i32) -> (i32, i32) {
    (
        wrap(times(y, sin) + times(x, cos)),
        wrap(times(y, cos) - times(x, sin)),
    )
}

/// The square of the length of a vector, in 32 bits.
#[must_use]
pub const fn square([x, y, z]: [i32; 3]) -> i32 {
    (x * x).wrapping_add(y * y).wrapping_add(z * z)
}

#[must_use]
pub fn length(vector: [i32; 3]) -> i32 {
    let sum = square(vector);
    if sum == 0 {
        return 0;
    }
    let Scaled { value, exponent } = Scaled::from_products(sum);
    let value = value >> (exponent & 1);
    let root = |index: i32| {
        // The roots from 16 on are stored behind the inverses. A length that does not fit in 15 bits
        // is taken for negative, and finds those.
        let inverse = usize::try_from(index + 112).unwrap_or_default();
        match usize::try_from(index) {
            Ok(index) if index >= 16 => ROOTS[index],
            _ => INVERSES[inverse],
        }
    };
    let (index, rest) = (value >> 9, value & 0x1ff);
    let (low, high) = (root(index), root(index + 1));
    let between = low + (((high - low) * rest) >> 9);
    between >> (-exponent >> 1)
}
