//! Conversions that drop bits on purpose. Their names say which bits stay.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "dropping bits, or reading them as signed, is the point of these functions"
)]

#[must_use]
pub const fn low_byte(value: u16) -> u8 {
    value as u8
}

#[must_use]
pub const fn high_byte(value: u16) -> u8 {
    (value >> 8) as u8
}

#[must_use]
pub const fn low_word(value: u32) -> u16 {
    value as u16
}

/// Byte `index` of a value, counted from the lowest.
#[must_use]
pub const fn byte(value: u32, index: u32) -> u8 {
    (value >> (8 * index)) as u8
}

/// The byte above the low word: the bank of an address.
#[must_use]
pub const fn bank_byte(value: u32) -> u8 {
    (value >> 16) as u8
}

#[must_use]
pub const fn word(low: u8, high: u8) -> u16 {
    u16::from_le_bytes([low, high])
}

/// Joins a bank and an address inside it.
#[must_use]
pub const fn long(bank: u8, address: u16) -> u32 {
    (bank as u32) << 16 | address as u32
}

/// Repeats the sign of a byte in the upper half of a word.
#[must_use]
pub const fn sign_extend(value: u8) -> u16 {
    value as i8 as i16 as u16
}
