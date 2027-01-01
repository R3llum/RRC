//! The SA-1 multiplies, divides, adds up products, and takes numbers of any length out of a stream
//! of bits.

use crate::state::{Field, State};

/// Products add up in 40 bits.
const SUM_BITS: u32 = 40;

#[derive(Default)]
pub struct Math {
    pub result: u64,
    pub overflow: bool,
    /// The bit inside the byte where the stream goes on.
    pub bit: u8,
}

/// What `$2250` asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Multiply,
    Divide,
    AddUp,
}

impl Task {
    pub const fn new(control: u8) -> Self {
        match control & 3 {
            0 => Self::Multiply,
            1 => Self::Divide,
            _ => Self::AddUp,
        }
    }
}

impl Math {
    pub fn calculate(&mut self, task: Task, a: u16, b: u16) {
        let product = i32::from(a.cast_signed()) * i32::from(b.cast_signed());
        match task {
            Task::Multiply => self.result = product.cast_unsigned().into(),
            Task::Divide => self.result = divide(a.cast_signed(), b).into(),
            Task::AddUp => {
                let sum = self.result.wrapping_add_signed(product.into());
                self.overflow = sum >> SUM_BITS != 0;
                self.result = sum & ((1 << SUM_BITS) - 1);
            }
        }
    }

    /// Goes on in the stream, and gives the bytes that are done.
    pub const fn skip_bits(&mut self, count: u8) -> u8 {
        let bit = self.bit + count;
        self.bit = bit & 7;
        bit >> 3
    }
}

/// The quotient, and above it the remainder, which is never negative.
fn divide(dividend: i16, divisor: u16) -> u32 {
    let (dividend, divisor) = (i32::from(dividend), i32::from(divisor));
    if divisor == 0 {
        return 0;
    }
    let (quotient, remainder) = (dividend.div_euclid(divisor), dividend.rem_euclid(divisor));
    quotient.cast_unsigned() & 0xffff | remainder.cast_unsigned() << 16
}

impl Field for Math {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.result, &mut self.overflow, &mut self.bit]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_division_rounds_down_and_leaves_a_positive_rest() {
        assert_eq!(divide(7, 2), 1 << 16 | 3);
        assert_eq!(divide(-7, 2), 1 << 16 | 0xfffc);
        assert_eq!(divide(-1, 0xffff), 0xfffe << 16 | 0xffff);
        assert_eq!(divide(5, 0), 0);
    }

    #[test]
    fn products_add_up_in_40_bits() {
        let mut math = Math::default();
        math.calculate(Task::AddUp, 100, 200);
        math.calculate(Task::AddUp, 100, 200);
        assert_eq!((math.result, math.overflow), (40_000, false));
        math.calculate(Task::AddUp, 0x8000, 0x7fff);
        assert_eq!(math.result, (1 << 40) + 40_000 - 0x8000 * 0x7fff);
        assert!(math.overflow);
    }
}
