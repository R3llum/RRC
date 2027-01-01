//! Plain memory, and the table that says where each piece of the address space is.
//!
//! The main CPU and the one in an SA-1 have such a table each. Without other numbers, the types here are
//! those of the main CPU.
#![allow(unsafe_code, reason = "the memory fast path, section 9.2 of DESIGN.md")]

use std::ptr::NonNull;

/// Bytes that a 65816 can address.
const ADDRESSES: usize = 0x100_0000;
/// Bytes in a page of the main CPU.
pub const PAGE: usize = 0x2000;
pub const PAGES: usize = ADDRESSES / PAGE;
/// Bytes of work RAM.
pub const WRAM: usize = 0x2_0000;
/// The clock cost is in the top byte of an entry. ARM64 ignores that byte in loads and stores.
pub const COST_SHIFT: u32 = 56;

fn entry(pointer: *mut u8, cost: u8) -> u64 {
    pointer.expose_provenance() as u64 | u64::from(cost) << COST_SHIFT
}

/// A block of memory at an address that never changes, so that page tables can point into it.
pub struct Block(NonNull<[u8]>);

// SAFETY: a `Block` owns its bytes, as a `Box` does.
unsafe impl Send for Block {}
// SAFETY: writing needs `&mut` of the block or of the owner of the page tables, see `bytes`.
unsafe impl Sync for Block {}

impl Block {
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(NonNull::from(Box::leak(bytes.into_boxed_slice())))
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[must_use]
    pub const fn bytes(&self) -> &[u8] {
        // SAFETY: the block lives as long as `self`, and is only written through `&mut self`
        // or through `Pages`, which the same owner never uses while this borrow lives.
        unsafe { self.0.as_ref() }
    }

    pub const fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `bytes`, and `&mut self` rules out any other borrow.
        unsafe { self.0.as_mut() }
    }

    /// The entry for the page of `size` bytes at `offset`, or 0 when it is not inside the block.
    #[must_use]
    pub fn entry(&self, offset: usize, size: usize, cost: u8) -> u64 {
        if offset + size > self.len() {
            return 0;
        }
        // SAFETY: `offset` was just checked to be inside the block.
        let pointer = unsafe { self.0.cast::<u8>().add(offset) };
        entry(pointer.as_ptr(), cost)
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a leaked box, and nothing uses it after this.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

/// The registers of a CPU while compiled code runs. Section 5.3 of DESIGN.md.
#[derive(Default)]
#[repr(C, align(64))]
pub struct Frame {
    /// Clocks until the CPU must stop.
    pub left: i32,
    pub a: u32,
    pub x: u32,
    pub y: u32,
    pub s: u32,
    /// The I flag, in its place in the status. Compiled code never changes it.
    pub masked: u32,
    /// Flags, place, mode and count. See `recomp::key`.
    pub status: u64,
    /// The table that finds compiled code.
    pub table: u64,
    /// How far `left` may fall below 0 before the time of the next event itself.
    pub slack: i32,
    /// The address of what the CPU is connected to, and of the functions that use it: `SnesBus` and those
    /// in `bus::calls`, or their twins for an SA-1.
    pub bus: u64,
    pub read: u64,
    pub write: u64,
    /// Only the main CPU has these.
    pub write_vram: u64,
    pub write_half: u64,
    pub repeat: u64,
    /// What `repeat` answers.
    pub passes: u32,
    pub ahead: Ahead,
}

/// Lets compiled code of an SA-1 go on by itself while the main CPU only asks for the same bytes again and again.
/// `stubs::leave` uses it.
#[derive(Default)]
#[repr(C)]
pub struct Ahead {
    /// The clocks from where it stops now to where it must stop. 0 when it may not go on by itself.
    pub rest: i32,
    /// Where these bytes are in work RAM, and what they are as long as it goes on.
    pub places: [u32; 2],
    pub values: [u8; 2],
}

/// Everything that compiled code reaches from its one base register, which points at `wram`.
/// An entry of a page table says where a page is and what an access costs. 0 is not plain memory.
/// `P` is the number of pages, and `R` that of the bytes of work RAM.
#[repr(C)]
pub struct Layout<const P: usize = PAGES, const R: usize = WRAM> {
    pub read: [u64; P],
    pub write: [u64; P],
    /// So that both tables are a multiple of 4 KB away from the base: ARM64 subtracts that at once.
    gap: [u8; 0x1000 - size_of::<Frame>()],
    pub frame: Frame,
    pub wram: [u8; R],
}

/// Owns a [`Layout`] at an address that never changes.
pub struct Space<const P: usize = PAGES, const R: usize = WRAM>(NonNull<Layout<P, R>>);

// SAFETY: a `Space` owns its memory, as a `Box` does.
unsafe impl<const P: usize, const R: usize> Send for Space<P, R> {}
// SAFETY: as for a `Block`, writing needs `&mut`.
unsafe impl<const P: usize, const R: usize> Sync for Space<P, R> {}

impl<const P: usize, const R: usize> Default for Space<P, R> {
    fn default() -> Self {
        let layout = Box::new(Layout {
            read: [0; P],
            write: [0; P],
            gap: [0; _],
            frame: Frame::default(),
            wram: [0x55; R],
        });
        Self(NonNull::from(Box::leak(layout)))
    }
}

impl<const P: usize, const R: usize> Drop for Space<P, R> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a leaked box, and nothing uses it after this.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

impl<const P: usize, const R: usize> Space<P, R> {
    /// Bytes in a page.
    pub const PAGE: usize = ADDRESSES / P;

    const fn pointer(entry: u64, address: u32) -> *mut u8 {
        let base = entry & ((1 << COST_SHIFT) - 1);
        std::ptr::with_exposed_provenance_mut(base as usize + (address as usize & (Self::PAGE - 1)))
    }

    const fn page(address: u32) -> usize {
        (address as usize / Self::PAGE) & (P - 1)
    }

    const fn layout(&self) -> &Layout<P, R> {
        // SAFETY: the memory lives as long as `self`. It is only written through `&mut self`.
        unsafe { self.0.as_ref() }
    }

    const fn layout_mut(&mut self) -> &mut Layout<P, R> {
        // SAFETY: as in `layout`, and `&mut self` rules out any other borrow.
        unsafe { self.0.as_mut() }
    }

    #[must_use]
    pub const fn wram(&self) -> &[u8] {
        &self.layout().wram
    }

    pub const fn wram_mut(&mut self) -> &mut [u8] {
        &mut self.layout_mut().wram
    }

    pub const fn frame(&mut self) -> &mut Frame {
        &mut self.layout_mut().frame
    }

    /// What the base register of compiled code holds.
    #[must_use]
    pub const fn base(&self) -> *mut u8 {
        // SAFETY: the field is inside the memory that `self` owns.
        unsafe { (&raw mut (*self.0.as_ptr()).wram).cast() }
    }

    /// The entry for the page of work RAM at `offset`.
    #[must_use]
    pub fn wram_entry(&self, offset: usize, cost: u8) -> u64 {
        assert!(offset + Self::PAGE <= R);
        // SAFETY: the page was just checked to be inside work RAM.
        let pointer = unsafe { self.base().add(offset) };
        entry(pointer, cost)
    }

    /// Sets one page. The entries come from blocks that live as long as this table.
    pub const fn set(&mut self, page: usize, read: u64, write: u64) {
        let layout = self.layout_mut();
        layout.read[page] = read;
        layout.write[page] = write;
    }

    /// Where the byte at `address` is and the clocks it takes, if it is in plain memory. It is valid up to the end
    /// of the page.
    #[inline]
    #[must_use]
    pub fn to_read(&self, address: u32) -> Option<(*mut u8, u64)> {
        let entry = self.layout().read[Self::page(address)];
        (entry != 0).then(|| (Self::pointer(entry, address), entry >> COST_SHIFT))
    }

    /// The same for a byte to write.
    #[inline]
    #[must_use]
    pub fn to_write(&mut self, address: u32) -> Option<(*mut u8, u64)> {
        let entry = self.layout().write[Self::page(address)];
        (entry != 0).then(|| (Self::pointer(entry, address), entry >> COST_SHIFT))
    }

    /// The byte at `address` and the clocks it takes, if it is in plain memory.
    #[inline]
    #[must_use]
    pub fn read(&self, address: u32) -> Option<(u8, u64)> {
        let (place, clocks) = self.to_read(address)?;
        // SAFETY: an entry other than 0 points to a whole page inside a live block.
        Some((unsafe { place.read() }, clocks))
    }

    /// The bytes from `address` to the end of its page, if they are in plain memory.
    #[must_use]
    pub fn rest_of_page(&self, address: u32) -> Option<&[u8]> {
        let entry = self.layout().read[Self::page(address)];
        let length = Self::PAGE - (address as usize & (Self::PAGE - 1));
        // SAFETY: as in `read`. Only `&mut self` writes there, or a chip that has no thread.
        (entry != 0)
            .then(|| unsafe { std::slice::from_raw_parts(Self::pointer(entry, address), length) })
    }

    /// The bytes from the beginning of its page up to the one at `address`, if they are in plain memory.
    #[must_use]
    pub fn page_up_to(&self, address: u32) -> Option<&[u8]> {
        let last = address as usize & (Self::PAGE - 1);
        let page = self.rest_of_page(address - u32::try_from(last).ok()?)?;
        page.get(..=last)
    }

    /// Stores a byte and gives the clocks it takes, if `address` is in plain memory.
    #[inline]
    pub fn write(&mut self, address: u32, value: u8) -> Option<u64> {
        let (place, clocks) = self.to_write(address)?;
        // SAFETY: as in `read`. Entries for writing only point into blocks that may change.
        unsafe { place.write(value) };
        Some(clocks)
    }
}
