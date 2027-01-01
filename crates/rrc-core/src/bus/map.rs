//! What is at each address of the main CPU, and how long an access takes.

use super::memory::PAGE;
use crate::cart::{Cart, Place};

/// Clocks of one internal cycle, and of an access to fast, slow and very slow memory.
pub const FAST: u8 = 6;
const SLOW: u8 = 8;
const VERY_SLOW: u8 = 12;

/// What is at an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    /// Work RAM, at this offset.
    Wram(u32),
    Rom(usize),
    Sram(usize),
    /// Registers, chips, nothing, or memory smaller than a page.
    Special,
}

#[must_use]
pub fn area(cart: &Cart, address: u32) -> Area {
    if address & 0xfe_0000 == 0x7e_0000 {
        return Area::Wram(address & 0x1_ffff);
    }
    if address & 0x40_e000 == 0 {
        return Area::Wram(address & 0x1fff);
    }
    match cart.place(address) {
        Place::Rom(offset) => Area::Rom(offset),
        // Less than a page repeats inside it, which a page table cannot show.
        Place::Sram(offset) if cart.sram.len() >= PAGE => Area::Sram(offset),
        Place::Sram(_) | Place::Chip(_) | Place::Nothing => Area::Special,
    }
}

/// The same for the recompiler, which must know what is there at any time and not only now.
#[must_use]
pub fn lasting_area(cart: &Cart, address: u32) -> Area {
    let area = area(cart, address);
    if matches!(area, Area::Rom(_) | Area::Sram(_)) && cart.may_change(address) {
        return Area::Special;
    }
    area
}

/// Clocks for one access. `fast_rom` is bit 0 of `$420D`.
#[must_use]
pub const fn cost(address: u32, fast_rom: bool) -> u8 {
    if address & 0x40_8000 != 0 {
        return if address & 0x80_0000 != 0 && fast_rom {
            FAST
        } else {
            SLOW
        };
    }
    match address & 0xffff {
        0x0000..=0x1fff | 0x6000.. => SLOW,
        0x4000..=0x41ff => VERY_SLOW,
        0x2000..=0x5fff => FAST,
    }
}
