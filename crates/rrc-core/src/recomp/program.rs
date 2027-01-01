//! The bytes that the recompiler sees: the ROM, and code that a game put in work RAM.

use super::key::Key;
use super::view::View;
use crate::bus::map::Area;

/// Bytes in work RAM, next to each other.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Run {
    pub start: u32,
    pub bytes: Vec<u8>,
}

impl Run {
    #[must_use]
    pub fn get(&self, offset: u32) -> Option<u8> {
        let index = offset.checked_sub(self.start)?;
        self.bytes.get(index as usize).copied()
    }

    /// Whether these bytes are in `wram`.
    #[must_use]
    pub fn is_in(&self, wram: &[u8]) -> bool {
        let start = self.start as usize;
        wram.get(start..start + self.bytes.len()) == Some(&self.bytes)
    }
}

/// What is known of work RAM.
#[derive(Clone, Copy)]
pub enum Ram<'a> {
    /// All of it, as it is now.
    Whole(&'a [u8]),
    /// The code that was there when somebody needed it.
    Runs(&'a [Run]),
}

impl Ram<'_> {
    /// Whether these bytes are in it.
    #[must_use]
    pub fn has(&self, run: &Run) -> bool {
        match self {
            Self::Whole(bytes) => run.is_in(bytes),
            Self::Runs(_) => (run.start..)
                .zip(&run.bytes)
                .all(|(offset, &byte)| self.byte(offset) == Some(byte)),
        }
    }

    #[must_use]
    pub fn byte(&self, offset: u32) -> Option<u8> {
        match self {
            Self::Whole(bytes) => bytes.get(offset as usize).copied(),
            Self::Runs(runs) => runs.iter().find_map(|run| run.get(offset)),
        }
    }
}

/// Everything that a region can be made from.
#[derive(Clone, Copy)]
pub struct Program<'a> {
    pub view: View<'a>,
    pub ram: Ram<'a>,
}

impl Program<'_> {
    /// A byte of code. `None` when it is not known, or not in plain memory.
    #[must_use]
    pub fn byte(&self, address: u32) -> Option<u8> {
        match self.view.area(address) {
            Area::Rom(offset) => Some(self.view.rom()[offset]),
            Area::Wram(offset) => self.ram.byte(offset),
            // Code in the memory of a cartridge is not worth the trouble.
            Area::Sram(_) | Area::Special => None,
        }
    }

    /// The code at this place is in work RAM.
    #[must_use]
    pub fn is_in_ram(&self, key: Key) -> bool {
        matches!(self.view.area(key.address()), Area::Wram(_))
    }
}

/// Joins single bytes to runs.
#[must_use]
pub fn join(mut bytes: Vec<(u32, u8)>) -> Vec<Run> {
    bytes.sort_unstable();
    bytes.dedup();
    let mut runs: Vec<Run> = Vec::new();
    for (offset, byte) in bytes {
        match runs.last_mut() {
            Some(run) if run.start as usize + run.bytes.len() == offset as usize => {
                run.bytes.push(byte);
            }
            _ => runs.push(Run {
                start: offset,
                bytes: vec![byte],
            }),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_next_to_each_other_become_one_run() {
        let runs = join(vec![(7, 3), (5, 1), (6, 2), (5, 1), (9, 4)]);
        let run = |start, bytes: &[u8]| Run {
            start,
            bytes: bytes.to_vec(),
        };
        assert_eq!(runs, [run(5, &[1, 2, 3]), run(9, &[4])]);
        assert_eq!((runs[0].get(4), runs[0].get(6)), (None, Some(2)));
        assert!(runs[1].is_in(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 4]));
        assert!(!runs[0].is_in(&[0; 6]), "past the end");
    }
}
