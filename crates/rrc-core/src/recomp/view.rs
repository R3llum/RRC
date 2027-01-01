//! Two CPUs run the same instructions: the main one, and the one in an SA-1. This is what differs for the
//! recompiler: what they find at their addresses, and how long that takes.

use super::cpu::memory::small;
use crate::bus::map::{self, Area, FAST, lasting_area};
use crate::bus::memory::{Layout, PAGE};
use crate::cart::Cart;
use crate::chips::sa1;
use std::mem::offset_of;

/// Where a field of the frame is, from the base register.
#[must_use]
pub const fn in_frame(field: usize) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "the frame is right before the work RAM"
    )]
    let offset = (offset_of!(Layout, frame) + field) as i32 - offset_of!(Layout, wram) as i32;
    offset
}

/// The addresses of one of the CPUs.
#[derive(Clone, Copy)]
pub enum View<'a> {
    Main(&'a Cart),
    /// `battery` is the size of the battery memory.
    Sa1 {
        rom: &'a [u8],
        battery: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Table {
    Read,
    Write,
}

impl<'a> View<'a> {
    /// What is at an address at any time, and not only now. The memory that the base register points to
    /// counts as work RAM.
    #[must_use]
    pub fn area(self, address: u32) -> Area {
        match self {
            Self::Main(cart) => lasting_area(cart, address),
            Self::Sa1 { rom, battery } => sa1::area(rom.len(), battery, address),
        }
    }

    #[must_use]
    pub const fn rom(self) -> &'a [u8] {
        match self {
            Self::Main(cart) => cart.rom.bytes(),
            Self::Sa1 { rom, .. } => rom,
        }
    }

    #[must_use]
    pub const fn is_main(self) -> bool {
        matches!(self, Self::Main(_))
    }

    /// Clocks for one access to the ROM or to work RAM.
    #[must_use]
    pub fn cost(self, address: u32, fast_rom: bool) -> u32 {
        match self {
            Self::Main(_) => map::cost(address, fast_rom),
            Self::Sa1 { .. } => sa1::CYCLE,
        }
        .into()
    }

    /// Clocks for an internal cycle.
    #[must_use]
    pub fn idle(self) -> u32 {
        match self {
            Self::Main(_) => FAST,
            Self::Sa1 { .. } => sa1::CYCLE,
        }
        .into()
    }

    /// Bytes in a page of the page table.
    #[must_use]
    pub const fn page(self) -> usize {
        match self {
            Self::Main(_) => PAGE,
            Self::Sa1 { .. } => sa1::PAGE,
        }
    }

    /// Bytes of work RAM at the start of bank 0.
    #[must_use]
    pub const fn shown(self) -> u32 {
        match self {
            Self::Main(_) => 0x2000,
            Self::Sa1 { .. } => 0x800,
        }
    }

    /// Where a page table is, from the base register.
    #[must_use]
    pub fn table(self, table: Table) -> i64 {
        let (read, write, base) = match self {
            Self::Main(_) => (
                offset_of!(Layout, read),
                offset_of!(Layout, write),
                offset_of!(Layout, wram),
            ),
            Self::Sa1 { .. } => (
                offset_of!(sa1::Layout, read),
                offset_of!(sa1::Layout, write),
                offset_of!(sa1::Layout, wram),
            ),
        };
        let table = match table {
            Table::Read => read,
            Table::Write => write,
        };
        small(table) - small(base)
    }
}
