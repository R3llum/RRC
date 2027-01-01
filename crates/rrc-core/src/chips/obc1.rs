//! The OBC1, which finds the place of a sprite's data in the RAM of the cartridge. Only Metal Combat
//! has it. All that it remembers is in that RAM, so it has no state of its own.
//!
//! Follows ares, `ares/sfc/coprocessor/obc1/obc1.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

/// Bytes of the RAM.
pub const RAM: usize = 0x2000;
/// Which of two tables is used, and which sprite of it.
const TABLE: usize = 0x1ff5;
const SPRITE: usize = 0x1ff6;

/// Where a sprite has its four bytes, and its two bits of the fifth: the byte, and how far to shift.
fn sprite(ram: &[u8]) -> (usize, usize, u32) {
    let table = if ram[TABLE] & 1 == 0 { 0x1c00 } else { 0x1800 };
    let sprite = usize::from(ram[SPRITE] & 0x7f);
    let shift = u32::from(ram[SPRITE] & 3) * 2;
    (table + sprite * 4, table + 0x200 + sprite / 4, shift)
}

fn place(ram: &[u8], address: usize) -> usize {
    let (bytes, bits, _) = sprite(ram);
    match address {
        0x1ff0..=0x1ff3 => bytes + address - 0x1ff0,
        0x1ff4 => bits,
        _ => address,
    }
}

pub fn read(ram: &[u8], address: usize) -> u8 {
    ram[place(ram, address)]
}

pub fn write(ram: &mut [u8], address: usize, value: u8) {
    let place = place(ram, address);
    let (_, _, shift) = sprite(ram);
    ram[place] = if address == 0x1ff4 {
        ram[place] & !(3 << shift) | (value & 3) << shift
    } else {
        value
    };
}
