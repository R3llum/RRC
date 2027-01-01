//! What a processor sees outside itself, and the SNES's own bus.

mod again;
pub mod calls;
pub mod chip;
mod clock;
mod dma;
mod events;
mod hold;
mod joypad;
pub mod map;
pub mod memory;
pub mod quiet;
mod registers;
pub mod repeat;
mod snes;
mod words;

pub use snes::SnesBus;

/// The memory and the clock of a processor. Each call also spends the time it takes.
pub trait Bus {
    fn read(&mut self, address: u32) -> u8;
    fn write(&mut self, address: u32, value: u8);
    /// Internal cycles, in which the processor does not use the bus.
    fn idle(&mut self, cycles: u8);
}
