//! RRC: a SNES that recompiles its games to ARM64 before they start.
#![deny(unsafe_code)]

pub mod analyze;
pub mod apu;
pub mod bits;
pub mod bus;
pub mod cache;
pub mod cart;
pub mod chips;
pub mod decode;
pub mod interp;
pub mod launch;
pub mod lend;
pub mod machine;
pub mod options;
pub mod parallel;
pub mod player;
pub mod ppu;
pub mod recomp;
pub mod state;

/// The most pixels a line can have (hi-res).
pub const MAX_WIDTH: u32 = 512;
/// The most lines a picture can have (overscan and interlace).
pub const MAX_HEIGHT: u32 = 478;
