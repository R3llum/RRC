//! The 1,024 words of mathematical tables inside the CX4.
//!
//! What is where comes from the Super Famicom Development Wiki, "Capcom Cx4 - Hitachi HG51B169". The
//! scales come from cochimbo (plumemu), who found that every entry is rounded down.

use std::f64::consts::PI;

pub const WORDS: usize = 1024;
/// The largest number of 24 bits, where the true value does not fit.
const MOST: u32 = 0xff_ffff;
/// Steps of an angle in half a turn.
const HALF_TURN: f64 = 256.0;

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rounding down is the point, and every value is positive and fits"
)]
fn floor(value: f64) -> u32 {
    // Those that should be whole come out a little smaller. No other one is that near to the next.
    (value + 1e-6) as u32
}

fn entry(index: u32) -> u32 {
    let x = index & 0x7f;
    let part = f64::from(x) / 128.0;
    let angle = f64::from(x) * PI / HALF_TURN;
    let one = f64::from(MOST + 1);
    match index {
        // One divided by a number from 0 to 255.
        0x000 | 0x380 => MOST,
        0x001..=0x0ff => 0x80_0000 / index,
        0x100..=0x1ff => floor(f64::from(index & 0xff).sqrt() * f64::from(1 << 20)),
        0x200..=0x27f => floor(angle.sin() * one),
        0x280..=0x2ff => floor(part.asin() / PI * one),
        0x300..=0x37f => floor(angle.tan() * f64::from(1 << 16)),
        _ => floor(angle.cos() * one),
    }
}

pub fn tables() -> [u32; WORDS] {
    let mut index = 0;
    [(); WORDS].map(|()| {
        index += 1;
        entry(index - 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checksum of the words in a real chip, as the same author gives it.
    #[test]
    fn the_tables_are_those_of_the_chip() {
        let words = tables();
        let bytes: Vec<u8> = words
            .iter()
            .flat_map(|word| word.to_le_bytes()[..3].to_vec())
            .collect();
        assert_eq!(crc32fast::hash(&bytes), 0xb6e7_6a6a);
    }
}
