//! Lets painters share the lines of a picture without a fixed plan: who comes to a block of lines first draws it. A
//! painter that has less time comes late, finds its blocks taken, and goes on to the next ones.
//!
//! What is known of a line from the picture before goes from one painter to the next with its block.

use super::repeat::Noted;
use crate::MAX_HEIGHT;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The lines of a block. Each block has to go from core to core.
pub const LINES: usize = 8;
const BLOCKS: usize = (MAX_HEIGHT as usize).div_ceil(LINES);

/// What the painters know of a block.
#[derive(Default)]
pub struct Block {
    pub noted: [Noted; LINES],
    /// Bits 6 and 7 of `$213E` that each line gave.
    pub overflows: [u8; LINES],
    /// The last picture for which somebody had it, and has given it back.
    done: u64,
}

pub struct Board {
    /// The last picture for which somebody took each block.
    taken: [AtomicU64; BLOCKS],
    blocks: [Mutex<Block>; BLOCKS],
}

impl Default for Board {
    fn default() -> Self {
        Self {
            taken: std::array::from_fn(|_| AtomicU64::new(0)),
            blocks: std::array::from_fn(|_| Mutex::default()),
        }
    }
}

impl Board {
    fn block(&self, number: usize) -> MutexGuard<'_, Block> {
        self.blocks[number]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a block of this picture. `None` if another painter has it. Pictures are counted from 1.
    pub fn take(&self, number: usize, picture: u64) -> Option<MutexGuard<'_, Block>> {
        let taken = &self.taken[number];
        if taken.load(Ordering::Relaxed) >= picture {
            return None;
        }
        let before = taken.fetch_max(picture, Ordering::Relaxed);
        if before >= picture {
            return None;
        }
        loop {
            let block = self.block(number);
            // One that took it for an earlier picture may still have it.
            if block.done == before {
                return Some(block);
            }
            drop(block);
            std::thread::yield_now();
        }
    }

    /// The block that the caller took for this picture, to give it back.
    pub fn give_back(&self, number: usize, picture: u64) -> MutexGuard<'_, Block> {
        let mut block = self.block(number);
        block.done = picture;
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_block_of_each_picture_has_one_painter_and_they_come_in_order() {
        const PICTURES: u64 = 2_000;
        let board = Board::default();
        let paint = || {
            let mut count = 0;
            for picture in 1..=PICTURES {
                for number in 0..BLOCKS {
                    let Some(block) = board.take(number, picture) else {
                        continue;
                    };
                    let last = block.overflows[0];
                    drop(block);
                    // Each picture adds one, so none was left out before this one.
                    let mut block = board.give_back(number, picture);
                    block.overflows[0] = last.wrapping_add(1);
                    assert_eq!(u64::from(block.overflows[0]), picture % 256);
                    count += 1;
                }
            }
            count
        };
        let counts: u64 = std::thread::scope(|scope| {
            let painters: Vec<_> = (0..4).map(|_| scope.spawn(paint)).collect();
            let counts = painters.into_iter().map(|painter| painter.join());
            counts.map(|count| count.expect("a painter failed")).sum()
        });
        assert_eq!(counts, PICTURES * BLOCKS as u64);
    }
}
