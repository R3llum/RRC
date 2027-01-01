//! What compiled code asks of the bus: everything that is not plain memory.
//!
//! An access ends a node, as it is a boundary for the interpreter. So time is right before and after.
#![allow(
    unsafe_code,
    reason = "called by compiled code, section 9.2 of DESIGN.md"
)]

use super::memory::Frame;
use super::repeat::kept;
use super::snes::READ_ENDS;
use super::words::WORD;
use super::{Bus, SnesBus};
use crate::bits::{byte, high_byte, low_byte, low_word, word};

/// Compiled code stops this long before an exact event, but still runs the nodes that end before it.
/// No node takes longer: it has 16 instructions, and the longest one takes 68 clocks.
pub const LONGEST_TIME: u32 = 1100;

/// Tells compiled code where the functions are.
pub fn connect(frame: &mut Frame) {
    frame.read = read as *const () as u64;
    frame.write = write as *const () as u64;
    frame.write_vram = write_vram as *const () as u64;
    frame.write_half = write_half as *const () as u64;
    frame.repeat = kept::repeat as *const () as u64;
}

/// Reads one or two bytes at the address in the lower 24 bits of `place`. The last byte of the
/// instruction is above them. `left` counts to `SnesBus::stop`. Gives the value, and the new `left`
/// in the upper half.
///
/// # Safety
/// `bus` is valid, and nothing else uses it during the call.
pub unsafe extern "C" fn read(bus: *mut SnesBus, place: u32, wide: u32, left: i32) -> u64 {
    // SAFETY: the caller promises it.
    let bus = unsafe { &mut *bus };
    if bus.has_words() {
        return read_after_words(bus, place, wide, left);
    }
    let [address @ .., last] = place.to_le_bytes();
    let address = u32::from_le_bytes([address[0], address[1], address[2], 0]);
    if let Some(both) = bus.read_port(address, last, wide != 0, left) {
        return both;
    }
    bus.go_to(left);
    bus.open_bus = last;
    let low = bus.read(address);
    let high = if wide == 0 { 0 } else { bus.read(address + 1) };
    let left = bus.stop_again();
    result(word(low, high), left)
}

/// Of its own, so that `read` itself has one thing less to remember.
#[cold]
fn read_after_words(bus: &mut SnesBus, place: u32, wide: u32, left: i32) -> u64 {
    bus.close_words();
    // SAFETY: it is valid, and nothing else uses it.
    unsafe { read(bus, place, wide, left) }
}

/// What `read` gives.
fn result(value: u16, left: i32) -> u64 {
    u64::from(value) | u64::from(left.cast_unsigned()) << 32
}

/// Writes one or two bytes. Gives the new `left`.
///
/// # Safety
/// As for `read`.
pub unsafe extern "C" fn write(
    bus: *mut SnesBus,
    address: u32,
    wide: u32,
    left: i32,
    value: u32,
) -> i32 {
    // SAFETY: the caller promises it.
    let bus = unsafe { &mut *bus };
    let value = low_word(value);
    bus.close_words();
    if let Some(left) = bus.write_picture(address, wide != 0, left, value) {
        return left;
    }
    if let Some(left) = bus.write_port(address, wide != 0, left, value) {
        return left;
    }
    bus.go_to(left);
    bus.write(address, low_byte(value));
    if wide != 0 {
        bus.write(address + 1, high_byte(value));
    }
    bus.stop_again()
}

/// As `write`, for a word to `$2118`.
///
/// # Safety
/// As for `read`.
pub unsafe extern "C" fn write_vram(bus: *mut SnesBus, left: i32, value: u32) -> i32 {
    // SAFETY: the caller promises it.
    let words = unsafe { &mut (*bus).words };
    let after = left - WORD_TIME;
    if words.take(after, low_word(value)) {
        return after;
    }
    // SAFETY: as above.
    unsafe { write(bus, 0x2118, 1, left, value) }
}

/// As `write`, for a byte to `$2118` or `$2119`.
///
/// # Safety
/// As for `read`.
pub unsafe extern "C" fn write_half(bus: *mut SnesBus, left: i32, value: u32, address: u32) -> i32 {
    // SAFETY: the caller promises it.
    let words = unsafe { &mut (*bus).words };
    let after = left - PORT_TIME;
    if words.take_half(after, byte(address, 0), byte(value, 0)) {
        return after;
    }
    // SAFETY: as above.
    unsafe { write(bus, address, 0, left, value) }
}

/// The clocks for an access to `$2100-$21FF`.
pub const PORT_TIME: i32 = 6;
/// The same for a word.
const WORD_TIME: i32 = 2 * PORT_TIME;

/// A difference of two moments that are near each other.
fn clocks(difference: u64) -> i32 {
    i32::try_from(difference.cast_signed()).unwrap_or(i32::MAX)
}

impl SnesBus {
    /// Decides when compiled code must stop, and gives the clocks until then. `masked` is the I flag.
    /// `None` when an event is due already: the CPU still runs one instruction before it.
    pub fn plan_stop(&mut self, masked: bool, single_blocks: bool) -> Option<i32> {
        self.masked = masked;
        self.single_blocks = single_blocks;
        let is_due = self.clock.now >= self.late.min(self.exact(masked));
        (!is_due).then(|| self.stop_again())
    }

    /// The usual case of a read from the picture or the sound unit: nothing is due before its end, and reading
    /// changes nothing about that. Gives the result of `read`. `None` leaves everything as it is.
    #[inline]
    fn read_port(&mut self, address: u32, last: u8, wide: bool, left: i32) -> Option<u64> {
        let place = address & 0x40_ffff;
        let after = left - PORT_TIME * (1 + i32::from(wide));
        // Nothing is due before `stop`.
        if !(0x2134..=0x217f - u32::from(wide)).contains(&place) || after <= 0 {
            return None;
        }
        self.go_to(left);
        self.open_bus = last;
        let register = low_byte(low_word(place));
        let low = self.read_byte(register);
        let high = if wide {
            self.read_byte(register + 1)
        } else {
            0
        };
        self.note_port_use();
        Some(result(word(low, high), after))
    }

    #[inline]
    fn read_byte(&mut self, register: u8) -> u8 {
        self.clock.now += u64::from(PORT_TIME.unsigned_abs()) - READ_ENDS;
        self.open_bus = self.read_b(register);
        self.clock.now += READ_ENDS;
        self.open_bus
    }

    /// The new `left` after one or two bytes to the picture, if nothing is due before their end, and the line
    /// that they change is known.
    #[inline]
    fn left_after(&self, left: i32, wide: bool) -> Option<i32> {
        let left = left - PORT_TIME * (1 + i32::from(wide));
        // Nothing is due before `stop`. That is always later than the clocks that are left, so nothing wraps.
        let end = self.stop.wrapping_sub(u64::from(left.cast_unsigned()));
        (left > 0 && end < self.picture_line_until).then_some(left)
    }

    /// The usual case of a write to the picture: nothing is due before its end, and the line that it changes is
    /// known. Gives the new `left`. `None` leaves everything as it is.
    #[inline]
    fn write_picture(&mut self, address: u32, wide: bool, left: i32, value: u16) -> Option<i32> {
        // `$2133` changes when things are due.
        const LAST: u32 = 0x2132;
        let place = address & 0x40_ffff;
        if !(0x2100..=LAST - u32::from(wide)).contains(&place) {
            return None;
        }
        let left = self.left_after(left, wide)?;
        let register = low_byte(low_word(place));
        let line = self.picture_line;
        if wide && register == 0x18 {
            self.open_bus = high_byte(value);
            self.ppu.fill_vram(line, WORD, &value.to_le_bytes());
            self.open_words(left, WORD);
            return Some(left);
        }
        for (register, value) in (register..=register + u8::from(wide)).zip(value.to_le_bytes()) {
            self.watch_picture(register, value);
            self.ppu.write(line, register, value);
            self.open_bus = value;
        }
        if !wide
            && WORD.contains(&register)
            && let Some(next) = self.ppu.next_registers(line)
        {
            self.open_words(left, next);
        }
        Some(left)
    }

    /// The same for a write to the sound unit, or to work RAM through its port.
    #[inline]
    fn write_port(&mut self, address: u32, wide: bool, left: i32, value: u16) -> Option<i32> {
        let place = address & 0x40_ffff;
        let after = left - PORT_TIME * (1 + i32::from(wide));
        // Nothing is due before `stop`.
        if !(0x2140..=0x2183 - u32::from(wide)).contains(&place) || after <= 0 {
            return None;
        }
        self.go_to(left);
        let register = low_byte(low_word(place));
        for (register, value) in (register..=register + u8::from(wide)).zip(value.to_le_bytes()) {
            self.clock.now += u64::from(PORT_TIME.unsigned_abs());
            self.write_b(register, value);
            self.open_bus = value;
        }
        Some(after)
    }

    fn stop_again(&mut self) -> i32 {
        let now = self.clock.now;
        // Compiled code has the same boundary after this access.
        self.take_special();
        let margin = u64::from(LONGEST_TIME);
        let exact = self.exact(self.masked).saturating_sub(margin);
        self.stop = self.late.min(exact);
        let slack = (self.late - self.stop).min(margin);
        if self.frame_done || self.rom_moved {
            self.stop = now;
        } else if self.single_blocks {
            self.stop = self.stop.min(now + 1);
        }
        let is_free = !self.frame_done && !self.single_blocks && !self.rom_moved;
        self.space.frame().slack = if is_free { clocks(slack) } else { 0 };
        // No event is further away than the end of the frame.
        clocks(self.stop.wrapping_sub(now))
    }

    /// Compiled code has come to the moment `left` clocks before it must stop.
    pub fn go_to(&mut self, left: i32) {
        self.clock.now = self.stop.saturating_add_signed(-i64::from(left));
    }
}
