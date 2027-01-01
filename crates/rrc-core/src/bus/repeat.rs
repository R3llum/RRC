//! Copies and fills plain memory for the loops of compiled code that do nothing else.
//!
//! The result is that of the loop: one byte or word after the other, even where the source is what the
//! loop has just written.
#![allow(unsafe_code, reason = "the memory fast path, section 9.2 of DESIGN.md")]

use super::SnesBus;
use super::memory::{PAGE, Space};
use crate::bits::{low_word, word};

/// Bits of a plan. The number of passes is in the lower half.
pub const CLOCKS_SHIFT: u32 = 16;
/// Clocks of a pass, without those for the memory that it moves.
pub const MOST_CLOCKS: u32 = 0xfff;
/// A pass moves two bytes.
pub const WIDE: u32 = 1 << 28;
/// The addresses go down.
pub const DOWN: u32 = 1 << 29;
/// The value is always the same, and is there in place of the address of the source.
pub const FILL: u32 = 1 << 30;

/// The function below for compiled code, which does not have to keep its registers.
pub mod kept {
    use crate::bus::memory::Frame;
    use crate::recomp::bridge::bridge;
    use crate::recomp::view::in_frame;
    use std::mem::offset_of;

    bridge!(repeat, super::repeat, in_frame(offset_of!(Frame, passes)));
}

/// Runs passes of a loop as long as `left` stays above 0. Gives how many. The new `left` goes to the frame.
///
/// # Safety
/// `bus` is valid, and nothing else uses it during the call.
pub unsafe extern "C" fn repeat(
    bus: *mut SnesBus,
    source: u32,
    to: u32,
    plan: u32,
    left: i32,
) -> u32 {
    // SAFETY: the caller promises it.
    let bus = unsafe { &mut *bus };
    let mut rest = Rest {
        source,
        to,
        plan,
        left,
    };
    while rest.passes() > 0 && rest.run_in_page(&mut bus.space) {}
    bus.space.frame().left = rest.left;
    plan - rest.plan
}

/// What is left of a loop.
struct Rest {
    source: u32,
    to: u32,
    plan: u32,
    left: i32,
}

impl Rest {
    fn passes(&self) -> usize {
        low_word(self.plan).into()
    }

    const fn has(&self, bit: u32) -> bool {
        self.plan & bit != 0
    }

    const fn size(&self) -> usize {
        if self.has(WIDE) { 2 } else { 1 }
    }

    /// Runs the passes up to the end of a page, or of the time. `false` when there is none that it can run.
    fn run_in_page(&mut self, space: &mut Space) -> bool {
        let Some((to, mut cost)) = space.to_write(self.to) else {
            return false;
        };
        let mut most = self.passes().min(self.room(self.to));
        let mut from = None;
        if !self.has(FILL) {
            let Some((place, more)) = space.to_read(self.source) else {
                return false;
            };
            from = Some(place);
            cost += more;
            most = most.min(self.room(self.source));
        }
        let time = i64::from(self.plan >> CLOCKS_SHIFT & MOST_CLOCKS)
            + cost.cast_signed() * if self.has(WIDE) { 2 } else { 1 };
        // One clock is left at least.
        let in_time = (i64::from(self.left) - 1) / time.max(1);
        let count = most.min(usize::try_from(in_time).unwrap_or_default());
        if count == 0 {
            return false;
        }
        // SAFETY: both places are inside live blocks, and `room` keeps all passes in their pages.
        unsafe {
            match from {
                Some(from) => self.copy(from, to, count),
                None => self.fill(to, count),
            }
        }
        self.go_on(count, time);
        true
    }

    /// How many passes stay in the page of this address, with all their bytes.
    const fn room(&self, address: u32) -> usize {
        let offset = address as usize & (PAGE - 1);
        let size = self.size();
        if !self.has(DOWN) {
            (PAGE - offset) / size
        } else if offset + size > PAGE {
            0
        } else {
            offset / size + 1
        }
    }

    fn go_on(&mut self, count: usize, time: i64) {
        // Both fit: `count` is at most the number of passes, and `time` times that is less than `left`.
        let passes = u32::try_from(count).unwrap_or_default();
        let clocks = i32::try_from(i64::from(passes) * time).unwrap_or_default();
        let bytes = passes * if self.has(WIDE) { 2 } else { 1 };
        let bytes = if self.has(DOWN) {
            bytes.wrapping_neg()
        } else {
            bytes
        };
        self.plan -= passes;
        self.left -= clocks;
        self.to = self.to.wrapping_add(bytes);
        if !self.has(FILL) {
            self.source = self.source.wrapping_add(bytes);
        }
    }

    /// The lowest address of `count` passes that begin at `first`.
    ///
    /// # Safety
    /// All of them are inside one block.
    const unsafe fn lowest(&self, first: *mut u8, count: usize) -> *mut u8 {
        if self.has(DOWN) {
            // SAFETY: the caller promises it.
            unsafe { first.sub((count - 1) * self.size()) }
        } else {
            first
        }
    }

    /// # Safety
    /// `count` passes from both places on are inside live blocks, and `count` is not 0.
    unsafe fn copy(&self, from: *mut u8, to: *mut u8, count: usize) {
        let bytes = count * self.size();
        // SAFETY: the caller promises it.
        unsafe {
            let (low_from, low_to) = (self.lowest(from, count), self.lowest(to, count));
            let distance = low_to.addr().wrapping_sub(low_from.addr());
            let behind = low_from.addr().wrapping_sub(low_to.addr());
            // No pass reads what another one has written before it.
            let is_apart = if self.has(DOWN) { behind } else { distance } >= bytes;
            if is_apart {
                low_from.copy_to(low_to, bytes);
                return;
            }
            for pass in 0..count {
                let offset = if self.has(DOWN) {
                    count - 1 - pass
                } else {
                    pass
                } * self.size();
                let (from, to) = (low_from.add(offset), low_to.add(offset));
                if self.has(WIDE) {
                    let value = from.cast::<u16>().read_unaligned();
                    to.cast::<u16>().write_unaligned(value);
                } else {
                    to.write(from.read());
                }
            }
        }
    }

    /// # Safety
    /// As for `copy`.
    unsafe fn fill(&self, to: *mut u8, count: usize) {
        let [low, high, ..] = self.source.to_le_bytes();
        // SAFETY: the caller promises it.
        unsafe {
            let to = self.lowest(to, count);
            if !self.has(WIDE) || low == high {
                to.write_bytes(low, count * self.size());
                return;
            }
            for pass in 0..count {
                to.cast::<u16>().add(pass).write_unaligned(word(low, high));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::Player;

    /// What the loop does, pass by pass. Gives the clocks.
    fn pass(space: &mut Space, rest: &Rest, pass: u32) -> Option<u64> {
        let size: u32 = if rest.has(WIDE) { 2 } else { 1 };
        let move_by = pass * size;
        let at = |place: u32| {
            if rest.has(DOWN) {
                place.wrapping_sub(move_by)
            } else {
                place + move_by
            }
        };
        let mut value = rest.source.to_le_bytes();
        let mut clocks = 0;
        for index in 0..size {
            if !rest.has(FILL) {
                let (byte, time) = space.read(at(rest.source) + index)?;
                value[index as usize] = byte;
                clocks += time;
            }
        }
        for index in 0..size {
            clocks += space.write(at(rest.to) + index, value[index as usize])?;
        }
        Some(clocks)
    }

    /// Two pages of work RAM that are neighbors, one that is mirrored, and one that is not plain memory.
    fn space() -> Space {
        let mut space = Space::default();
        for (page, offset) in [(0, 0), (1, PAGE), (2, 0)] {
            let entry = space.wram_entry(offset, 8);
            space.set(page, entry, entry);
        }
        for (index, byte) in space.wram_mut()[..2 * PAGE].iter_mut().enumerate() {
            *byte = (index * 7 + index / 256).to_le_bytes()[0];
        }
        space
    }

    #[test]
    fn the_result_is_that_of_the_loop() {
        let mut player = Player::new(5);
        let mut most = 0;
        for _ in 0..3000 {
            let border = player.pick(&[0x2000, 0x4000, 0x6000]) + player.below(8) - 4;
            let anywhere = player.below(0x8000);
            let place = player.pick(&[anywhere, border]);
            // Often so near that the loop reads what it has written.
            let near = (place + player.below(9)).saturating_sub(4);
            let far = player.below(0x8000);
            let mut plan = 1 + player.below(300) + (50 << CLOCKS_SHIFT);
            for bit in [WIDE, DOWN, FILL] {
                plan |= player.pick(&[0, bit]);
            }
            let mut rest = Rest {
                source: player.pick(&[near, far]),
                to: place,
                plan,
                left: player.below(20_000).cast_signed() - 100,
            };
            let start = Rest { ..rest };
            let mut spaces = [space(), space()];
            while rest.passes() > 0 && rest.run_in_page(&mut spaces[0]) {}
            let done = start.plan - rest.plan;
            let mut left = i64::from(start.left);
            for number in 0..done {
                let clocks = pass(&mut spaces[1], &start, number).expect("plain memory");
                left -= 50 + clocks.cast_signed();
            }
            assert_eq!(left, rest.left.into());
            assert!(done == 0 || left > 0);
            assert!(spaces[0].wram() == spaces[1].wram());
            most = most.max(done);
        }
        assert!(most > 250);
    }
}
