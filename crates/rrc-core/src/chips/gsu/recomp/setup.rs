//! What a piece of compiled code is made for, besides its place.

use super::super::status::{ALT1, WITH};
use super::super::{FAST_MULTIPLY, Gsu};
use super::graph::Prefix;
use crate::bits::{low_byte, low_word};
use crate::recomp::key::{Key, Mode};

/// Everything outside the program that decides what it does and how long it takes: where the cache
/// begins (in units of 16 bytes), then the bits below, then the plot options and the depth of pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup(u32);

const BASE: u32 = 0xfff;
const FAST: u32 = 1 << 12;
const MULTIPLIES_FAST: u32 = 1 << 13;
const OPTIONS_SHIFT: u32 = 14;
const DEPTH_SHIFT: u32 = 19;
/// Above these come what `ALT` and `WITH` said, and the register of `FROM` or `WITH`.
const BITS: u32 = 21;
const FROM_SHIFT: u32 = BITS + 3;

impl Setup {
    pub fn now(chip: &Gsu) -> Self {
        let bit = |bit: u32, on: bool| if on { bit } else { 0 };
        Self(
            u32::from(chip.cache_base >> 4)
                | bit(FAST, chip.is_fast)
                | bit(MULTIPLIES_FAST, chip.config & FAST_MULTIPLY != 0)
                | u32::from(chip.plot_options) << OPTIONS_SHIFT
                | u32::from(chip.screen_mode & 3) << DEPTH_SHIFT,
        )
    }

    pub const fn of(key: Key) -> Self {
        Self(key.mode().0 & ((1 << BITS) - 1))
    }

    /// The key for a place without a prefix.
    pub const fn plain_key(self, bank: u8, pc: u16) -> Key {
        Key::of_chip(bank, pc, Mode(self.0))
    }

    /// `None` when there is no room for the prefix: `TO` came before, and not only `WITH`.
    pub fn key(self, bank: u8, pc: u16, prefix: Prefix) -> Option<Key> {
        let flags = prefix.flags / ALT1;
        let flags = u32::from(flags & 3 | u16::from(prefix.has(WITH)) << 2);
        let mode = self.0 | flags << BITS | u32::from(prefix.from) << FROM_SHIFT;
        let key = Key::of_chip(bank, pc, Mode(mode));
        (Self::prefix(key) == prefix).then_some(key)
    }

    /// What came before the first instruction.
    pub fn prefix(key: Key) -> Prefix {
        let [from, bits] = [FROM_SHIFT, BITS].map(|shift| key.mode().0 >> shift);
        let from = low_byte(low_word(from)) & 0x0f;
        let is_with = bits & 4 != 0;
        Prefix {
            from,
            to: if is_with { from } else { 0 },
            flags: (low_word(bits & 3) * ALT1) | if is_with { WITH } else { 0 },
        }
    }

    pub const fn base(self) -> u16 {
        crate::bits::low_word(self.0 & BASE) << 4
    }

    pub fn with_base(self, base: u16) -> Self {
        Self(self.0 & !BASE | u32::from(base >> 4))
    }

    /// Clocks to reach the ROM or the RAM, and the cache.
    pub const fn times(self) -> (u32, u32) {
        if self.0 & FAST != 0 { (5, 1) } else { (6, 2) }
    }

    pub const fn multiplies_fast(self) -> bool {
        self.0 & MULTIPLIES_FAST != 0
    }

    pub const fn options(self) -> u8 {
        self.0.to_le_bytes()[1] >> 6 | self.0.to_le_bytes()[2] << 2 & 0x1f
    }

    /// Pixels have 8 bits.
    pub const fn is_deep(self) -> bool {
        self.0 >> DEPTH_SHIFT & 3 == 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_keeps_everything_apart() {
        for options in 0..32 {
            let chip = Gsu {
                cache_base: 0xabc0,
                plot_options: options,
                screen_mode: 3,
                is_fast: true,
                ..Gsu::default()
            };
            let from = options % 16;
            let prefix = match options % 3 {
                0 => Prefix::default(),
                1 => Prefix {
                    from,
                    to: 0,
                    flags: 2 * ALT1,
                },
                _ => Prefix {
                    from,
                    to: from,
                    flags: WITH | ALT1,
                },
            };
            let key = Setup::now(&chip).key(0x5f, 0x1234, prefix).unwrap();
            assert_eq!(Setup::prefix(key), prefix);
            assert_eq!((key.bank(), key.pc()), (0x5f, 0x1234));
            let no_room = Prefix {
                to: 3,
                ..Prefix::default()
            };
            assert_eq!(Setup::now(&chip).key(0x5f, 0x1234, no_room), None);
            let setup = Setup::of(key);
            assert_eq!((setup.base(), setup.options()), (0xabc0, options));
            assert!(setup.is_deep() && !setup.multiplies_fast());
            assert_eq!(setup.times(), (5, 1));
            assert_eq!(setup.with_base(0x10).base(), 0x10);
        }
    }
}
