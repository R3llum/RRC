//! Finds compiled code by its key. Generated code searches it too, see `recomp::stubs::dispatch`.

use crate::recomp::key::Key;

/// The table has two to this power entries.
pub const INDEX_BITS: u32 = 16;
const LENGTH: usize = 1 << INDEX_BITS;
/// Multiplying by this spreads the keys: 2^64 divided by the golden ratio.
pub const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;
/// The key of an unused entry.
pub const EMPTY: u64 = u64::MAX;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Entry {
    pub key: u64,
    /// The address of the code.
    pub code: u64,
}

const NOTHING: Entry = Entry {
    key: EMPTY,
    code: 0,
};

/// A key is at its place, or in the entries right after it, before the first unused one.
pub struct Table {
    /// Longer than `LENGTH`, so that a search never has to wrap.
    entries: Box<[Entry]>,
    used: usize,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            entries: vec![NOTHING; LENGTH + LENGTH / 2 + 1].into_boxed_slice(),
            used: 0,
        }
    }
}

const fn place(key: Key) -> usize {
    (key.0.wrapping_mul(SPREAD) >> (64 - INDEX_BITS)) as usize
}

impl Table {
    fn slot(&self, key: Key) -> usize {
        let mut slot = place(key);
        while self.entries[slot].key != key.0 && self.entries[slot].key != EMPTY {
            slot += 1;
        }
        slot
    }

    /// Adds or replaces an entry. False when the table is full.
    pub fn set(&mut self, key: Key, code: u64) -> bool {
        let slot = self.slot(key);
        let is_new = self.entries[slot].key == EMPTY;
        if is_new && self.used == LENGTH / 2 {
            return false;
        }
        self.used += usize::from(is_new);
        self.entries[slot] = Entry { key: key.0, code };
        true
    }

    #[must_use]
    pub fn find(&self, key: Key) -> Option<u64> {
        let entry = self.entries[self.slot(key)];
        (entry.key != EMPTY).then_some(entry.code)
    }

    /// For the frame. The table never moves.
    #[must_use]
    pub fn address(&self) -> u64 {
        self.entries.as_ptr().expose_provenance() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_found_again() {
        let mut table = Table::default();
        let key = |number: u64| Key(number * 0x1_0001);
        for number in 0..LENGTH as u64 / 2 {
            assert!(table.set(key(number), number + 1));
        }
        assert!(!table.set(Key(5), 1), "it never fills up");
        assert!(table.set(key(7), 99), "replacing is always possible");
        assert_eq!(table.find(key(8)), Some(9));
        assert_eq!(table.find(key(7)), Some(99));
        assert_eq!(table.find(Key(5)), None);
    }
}
