//! What compiled code asks of the sound memory: registers, and pages that somebody else uses.
#![allow(
    unsafe_code,
    reason = "called by compiled code, section 9.2 of DESIGN.md"
)]

use super::memory::{Frame, Memory};
use super::spc::Bus;
use crate::bits::{low_byte, low_word};

/// The functions below for compiled code, which does not have to keep its registers.
pub mod kept {
    use super::super::memory::Frame;
    use super::super::recomp::in_frame;
    use crate::recomp::bridge::bridge;
    use std::mem::offset_of;

    const ANSWER: i32 = in_frame(offset_of!(Frame, answer));
    bridge!(read, super::read, ANSWER);
    bridge!(write, super::write, ANSWER);
}

/// The registers before any code ran, and where compiled code finds the functions.
pub fn frame() -> Frame {
    Frame {
        read: read as *const () as u64,
        write: write as *const () as u64,
        read_kept: kept::read as *const () as u64,
        write_kept: kept::write as *const () as u64,
        ..Frame::default()
    }
}

impl Memory {
    /// Goes to the end of the running instruction. `left` is the time after it.
    fn go_to(&mut self, left: i32, cycles: u32) {
        self.cycle = self.stop.wrapping_add_signed(-i64::from(left));
        self.began = self.cycle - u64::from(cycles);
    }
}

/// Reads a byte, in an instruction that takes `cycles`.
///
/// # Safety
/// `memory` is valid, and nothing else uses it during the call.
pub unsafe extern "C" fn read(memory: *mut Memory, address: u32, left: i32, cycles: u32) -> u32 {
    // SAFETY: the caller promises it.
    let memory = unsafe { &mut *memory };
    memory.go_to(left, cycles);
    memory.read(low_word(address)).into()
}

/// Writes a byte. Not 0 when compiled code has to stop after this instruction.
///
/// # Safety
/// As for `read`.
pub unsafe extern "C" fn write(
    memory: *mut Memory,
    address: u32,
    value: u32,
    left: i32,
    cycles: u32,
) -> u32 {
    // SAFETY: the caller promises it.
    let memory = unsafe { &mut *memory };
    memory.go_to(left, cycles);
    let answered = memory.answered;
    memory.write(low_word(address), low_byte(low_word(value)));
    let goes_on = memory.answered == answered && memory.suits_code && memory.changed.is_empty();
    (!goes_on).into()
}
