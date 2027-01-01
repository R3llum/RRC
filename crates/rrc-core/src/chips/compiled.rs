//! The compiled code of a chip that has a program of its own.

use crate::recomp::Piece;
use crate::recomp::misses::Miss;

/// All compiled code of one kind of chip.
pub trait ChipCode: Sized {
    /// Without any code yet.
    ///
    /// # Errors
    /// When this system cannot run compiled code.
    fn new() -> Result<Self, String>;

    /// Adds compiled regions.
    ///
    /// # Errors
    /// When the system stops allowing executable memory.
    fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str>;

    /// Places without compiled code that nobody has taken yet.
    fn take_misses(&mut self) -> Vec<Miss>;
}

/// The place for it in a chip. Without code, the interpreter runs everything.
pub trait CodePlace {
    /// # Errors
    /// When this system cannot run compiled code.
    fn start(&mut self) -> Result<(), String>;

    fn stop(&mut self);

    /// # Errors
    /// When the system stops allowing executable memory.
    fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str>;

    fn take_misses(&mut self) -> Vec<Miss>;
}

impl<T: ChipCode> CodePlace for Option<Box<T>> {
    fn start(&mut self) -> Result<(), String> {
        *self = Some(Box::new(T::new()?));
        Ok(())
    }

    fn stop(&mut self) {
        *self = None;
    }

    fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str> {
        self.as_mut().map_or(Ok(()), |code| code.add(pieces))
    }

    fn take_misses(&mut self) -> Vec<Miss> {
        self.as_mut()
            .map(|code| code.take_misses())
            .unwrap_or_default()
    }
}
