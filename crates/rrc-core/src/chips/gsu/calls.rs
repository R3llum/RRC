//! What compiled code leaves to Rust: filling the cache, and moving rows of pixels.
#![allow(
    unsafe_code,
    reason = "called by compiled code, section 9.2 of DESIGN.md"
)]

use super::Gsu;
use crate::bits::{low_byte, low_word};
use crate::chips::Memories;

/// The memories that `Gsu::enter` put in the frame.
///
/// # Safety
/// The chip runs compiled code, and nothing else uses the memories during the call.
unsafe fn memories<'a>(chip: &Gsu) -> &'a mut Memories<'a> {
    let address = usize::try_from(chip.frame.memories).unwrap_or_default();
    // SAFETY: the caller promises it.
    unsafe { &mut *std::ptr::with_exposed_provenance_mut(address) }
}

/// Copies a line of the program into the cache.
///
/// # Safety
/// `chip` is valid and runs compiled code, and nothing else uses it during the call.
pub unsafe extern "C" fn copy_line(chip: *mut Gsu, line: u32, _: u32) -> u32 {
    // SAFETY: the caller promises it.
    let (chip, memories) = unsafe { (&mut *chip, memories(&*chip)) };
    chip.copy_line(memories, low_word(line));
    0
}

/// Begins to draw another row of pixels. Gives the clocks that takes.
///
/// # Safety
/// As for `copy_line`.
pub unsafe extern "C" fn start_row(chip: *mut Gsu, place: u32, _: u32) -> u32 {
    // SAFETY: the caller promises it.
    let (chip, memories) = unsafe { (&mut *chip, memories(&*chip)) };
    let before = chip.now;
    chip.start_row(memories);
    chip.rows[0].place = low_word(place);
    clocks_since(chip, before)
}

/// Reads a pixel: the color in the lowest byte, and above it the clocks that takes.
///
/// # Safety
/// As for `copy_line`.
pub unsafe extern "C" fn read_pixel(chip: *mut Gsu, x: u32, y: u32) -> u32 {
    // SAFETY: the caller promises it.
    let (chip, memories) = unsafe { (&mut *chip, memories(&*chip)) };
    let before = chip.now;
    let [x, y] = [x, y].map(|value| low_byte(low_word(value)));
    let color = chip.read_pixel(memories, x, y);
    clocks_since(chip, before) << 8 | u32::from(color)
}

/// Stores a word again and again. `place` has where in the bank of the RAM, and above that how often.
///
/// # Safety
/// As for `copy_line`, and all of it is in the RAM.
pub unsafe extern "C" fn fill_words(chip: *mut Gsu, place: u32, word: u32) -> u32 {
    // SAFETY: the caller promises it.
    let (chip, memories) = unsafe { (&*chip, memories(&*chip)) };
    let start = chip.ram_start(memories) + usize::from(low_word(place));
    let words = place as usize >> 16;
    let bytes = &mut memories.battery.bytes_mut()[start..][..2 * words];
    bytes.as_chunks_mut().0.fill(low_word(word).to_le_bytes());
    0
}

/// `now` stands still while compiled code runs.
fn clocks_since(chip: &mut Gsu, before: u64) -> u32 {
    let clocks = chip.now - before;
    chip.now = before;
    u32::try_from(clocks).unwrap_or_default()
}
