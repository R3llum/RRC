//! Compiled code, in memory and in files.

pub mod exec;
pub mod file;
pub mod log;
pub mod table;

use sha2::{Digest, Sha256};

/// What a game is known by, without a copier header: the SHA-256 of its ROM.
pub type GameHash = [u8; 32];

#[must_use]
pub fn hash_of(rom: &[u8]) -> GameHash {
    Sha256::digest(rom).into()
}
