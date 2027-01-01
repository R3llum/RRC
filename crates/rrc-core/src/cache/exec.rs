//! Memory that holds compiled code. It is never writable and executable at once.
#![allow(unsafe_code, reason = "executable memory, section 9.2 of DESIGN.md")]

use crate::recomp::backend::Link;
use std::ptr::{NonNull, null_mut};

/// Direct branches on ARM64 reach 128 MB. This is far more than any game needs.
const SIZE: usize = 32 << 20;
/// Regions start at a cache line.
const LINE: usize = 64;

/// Compiled code, one piece after another.
pub struct Arena {
    memory: NonNull<u8>,
    used: usize,
}

// SAFETY: an `Arena` owns its memory, as a `Box` does.
unsafe impl Send for Arena {}
// SAFETY: only `&mut self` changes the memory.
unsafe impl Sync for Arena {}

impl Drop for Arena {
    fn drop(&mut self) {
        // SAFETY: the memory came from `mmap` with this size, and nothing uses it after this.
        unsafe { libc::munmap(self.memory.as_ptr().cast(), SIZE) };
    }
}

impl Arena {
    /// # Errors
    /// When the system does not allow executable memory.
    pub fn new() -> Result<Self, &'static str> {
        let access = libc::PROT_READ | libc::PROT_WRITE;
        let kind = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
        // SAFETY: asks for new memory and touches nothing that exists.
        let memory = unsafe { libc::mmap(null_mut(), SIZE, access, kind, -1, 0) };
        if memory == libc::MAP_FAILED {
            return Err("no memory for compiled code");
        }
        let memory = NonNull::new(memory.cast()).ok_or("no memory for compiled code")?;
        let mut arena = Self { memory, used: 0 };
        arena.allow(libc::PROT_READ | libc::PROT_EXEC)?;
        Ok(arena)
    }

    fn allow(&mut self, access: i32) -> Result<(), &'static str> {
        // SAFETY: the range is the memory that `self` owns, and no code runs while it changes.
        let result = unsafe { libc::mprotect(self.memory.as_ptr().cast(), SIZE, access) };
        if result == 0 {
            Ok(())
        } else {
            Err("the system does not allow executable memory")
        }
    }

    /// The bytes that are left.
    #[must_use]
    pub const fn room(&self) -> usize {
        SIZE - self.used
    }

    /// How much less room there is after so much code.
    #[must_use]
    pub const fn needs(size: usize) -> usize {
        size.next_multiple_of(LINE)
    }

    /// The address of the code at `offset`.
    #[must_use]
    pub fn address(&self, offset: usize) -> u64 {
        self.pointer(offset).expose_provenance() as u64
    }

    fn pointer(&self, offset: usize) -> *const u8 {
        assert!(offset < SIZE);
        // SAFETY: the offset was just checked to be inside.
        unsafe { self.memory.add(offset) }.as_ptr()
    }

    /// Changes the code through `edit`, which works on a writable view of it.
    ///
    /// # Errors
    /// When the system refuses. The code cannot be used after that.
    pub fn change(&mut self, edit: impl FnOnce(&mut Writer)) -> Result<(), &'static str> {
        self.allow(libc::PROT_READ | libc::PROT_WRITE)?;
        // SAFETY: the memory is SIZE bytes long, readable and writable, and `self` is borrowed.
        let bytes = unsafe { std::slice::from_raw_parts_mut(self.memory.as_ptr(), SIZE) };
        let mut writer = Writer {
            bytes,
            used: self.used,
        };
        edit(&mut writer);
        self.used = writer.used;
        clear_instruction_cache(self.memory, SIZE.min(self.used));
        self.allow(libc::PROT_READ | libc::PROT_EXEC)
    }

    /// Another thread may have changed the code. This one forgets what it has already read of it.
    pub fn look_again(&self) {
        #[cfg(target_arch = "aarch64")]
        // SAFETY: this only makes the processor fetch its next instructions again.
        unsafe {
            std::arch::asm!("isb", options(nostack, preserves_flags));
        }
    }

    /// Runs the code at `code` with the base register `base`, by way of the code at `enter`.
    ///
    /// # Safety
    /// `enter` must be the offset of `recomp::stubs::enter`, `code` the address of a region in this
    /// arena, and `base` that of the work RAM of a `Space` whose page tables and frame are filled.
    pub unsafe fn run(&self, enter: usize, base: *mut u8, code: u64) {
        type Enter = extern "C" fn(*mut u8, u64);
        // SAFETY: the caller promises that there is a function of this type.
        let function = unsafe { std::mem::transmute::<*const u8, Enter>(self.pointer(enter)) };
        function(base, code);
    }
}

/// A view of the arena while it can be written.
pub struct Writer<'a> {
    bytes: &'a mut [u8],
    used: usize,
}

impl Writer<'_> {
    /// Adds a piece of code and gives its offset. `None` when there is no room.
    pub fn add(&mut self, code: &[u8]) -> Option<usize> {
        let start = self.used;
        let end = start + Arena::needs(code.len());
        self.bytes.get_mut(start..end)?[..code.len()].copy_from_slice(code);
        self.used = end;
        Some(start)
    }

    /// Fills in the direct branch of a piece that starts at `start`, to the code at `target`.
    pub fn link(&mut self, start: usize, link: Link, target: usize) {
        let at = start + link.offset;
        let Some(place) = self.bytes.get_mut(at..at + 4) else {
            return;
        };
        let distance = target.wrapping_sub(at);
        let mut word = [0; 4];
        word.copy_from_slice(place);
        let word = branch(u32::from_le_bytes(word), distance);
        place.copy_from_slice(&word.to_le_bytes());
    }
}

/// `B`: the distance in words is in the lower 26 bits.
#[cfg(target_arch = "aarch64")]
const fn branch(instruction: u32, distance: usize) -> u32 {
    instruction & 0xfc00_0000 | low(distance >> 2) & 0x03ff_ffff
}

/// `JMP rel32`: the distance counts from the end of the field, which holds nothing else.
#[cfg(target_arch = "x86_64")]
const fn branch(_: u32, distance: usize) -> u32 {
    low(distance.wrapping_sub(4))
}

const fn low(value: usize) -> u32 {
    #[allow(clippy::cast_possible_truncation, reason = "the name says so")]
    let low = value as u32;
    low
}

/// ARM64 has to be told that memory now holds other instructions.
#[cfg(target_arch = "aarch64")]
fn clear_instruction_cache(memory: NonNull<u8>, length: usize) {
    /// No cache line is shorter.
    const STEP: usize = 16;
    let start = memory.as_ptr();
    for offset in (0..length).step_by(STEP) {
        // SAFETY: the address is inside the arena, and cleaning a cache line changes no memory.
        unsafe { std::arch::asm!("dc cvau, {}", in(reg) start.add(offset), options(nostack)) };
    }
    // SAFETY: barriers change no memory.
    unsafe { std::arch::asm!("dsb ish", options(nostack)) };
    for offset in (0..length).step_by(STEP) {
        // SAFETY: as above.
        unsafe { std::arch::asm!("ic ivau, {}", in(reg) start.add(offset), options(nostack)) };
    }
    // SAFETY: as above.
    unsafe { std::arch::asm!("dsb ish", "isb", options(nostack)) };
}

/// Other processors notice it themselves.
#[cfg(not(target_arch = "aarch64"))]
const fn clear_instruction_cache(_: NonNull<u8>, _: usize) {}
