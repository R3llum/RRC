//! What a node has seen of memory in its earlier instructions, so that it does not ask twice.
//!
//! Only within a node: it can be entered from everywhere, but then always at its start.

use super::memory::Pointer;
use super::{Emitter, Ops};
use crate::recomp::view::Table;
use cranelift_codegen::ir::Value;
use cranelift_codegen::ir::condcodes::IntCC;
use std::ops::RangeInclusive;

/// Addresses this far apart are nearly always in the same page.
const NEAR: u32 = 64;

/// An address that only the running code knows: a value, and a number that is added to it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sum {
    value: Option<Value>,
    more: u32,
}

/// Memory that was found in the page table.
pub struct Found {
    pub at: Sum,
    pub table: Table,
    pub pointer: Pointer,
    /// Where in its page the address is.
    pub inside: Value,
    /// The bytes around the address that are in the same page for certain.
    pub checked: RangeInclusive<i32>,
}

/// What is at a fixed place in work RAM.
struct Byte {
    offset: i32,
    wide: bool,
    value: Value,
}

impl Byte {
    const fn last(&self) -> i32 {
        self.offset + self.wide as i32
    }
}

#[derive(Default)]
pub struct Seen {
    ram: Vec<Byte>,
    found: Vec<Found>,
}

impl Seen {
    /// Anything may have changed.
    pub fn forget(&mut self) {
        self.ram.clear();
        self.found.clear();
    }

    /// Something was stored at one of these places in work RAM, or anywhere.
    pub fn overwrite(&mut self, places: Option<RangeInclusive<i32>>) {
        let Some(places) = places else {
            return self.ram.clear();
        };
        self.ram
            .retain(|byte| byte.last() < *places.start() || byte.offset > *places.end());
    }

    pub fn find(&mut self, found: Found) {
        self.found.push(found);
    }

    pub fn note(&mut self, offset: i32, wide: bool, value: Value) {
        self.ram.push(Byte {
            offset,
            wide,
            value,
        });
    }
}

impl Emitter<'_> {
    /// What is at a fixed place in work RAM, if that is known.
    pub fn recall(&mut self, offset: i32, wide: bool) -> Option<Value> {
        let last = offset + i32::from(wide);
        let mut known = self.seen.ram.iter().rev();
        let byte = known.find(|byte| byte.offset <= offset && last <= byte.last())?;
        let (value, is_upper, is_part) = (byte.value, byte.offset != offset, byte.wide && !wide);
        Some(match (is_part, is_upper) {
            (false, _) => value,
            (true, false) => self.and(value, 0xff),
            (true, true) => self.right(value, 8),
        })
    }

    /// Takes an address apart. The page only depends on its lower 24 bits.
    pub fn take_apart(&mut self, address: Value) -> Sum {
        let mut sum = Sum {
            value: Some(address),
            more: 0,
        };
        while let Some(value) = sum.value {
            if let Some(number) = self.known(value) {
                sum.more = sum.more.wrapping_add(number);
                sum.value = None;
            } else if let Some((value, number)) = self.sum_with_number(value) {
                sum.more = sum.more.wrapping_add(number);
                sum.value = Some(value);
            } else if let Some((value, 0xff_ffff)) = self.masked_with_number(value) {
                sum.value = Some(value);
            } else {
                // The same register can have two names.
                sum.value = Some(self.b.func.dfg.resolve_aliases(value));
                break;
            }
        }
        sum
    }

    /// Memory close to what an earlier instruction found, for a byte and as many `more` after it.
    pub fn find_near(&mut self, at: Sum, more: u32, table: Table) -> Option<Pointer> {
        let is_near = |found: &&mut Found| {
            // What can be written can be read.
            let is_suited = found.table == table || found.table == Table::Write;
            is_suited && found.at.value == at.value && distance(found.at, at).unsigned_abs() <= NEAR
        };
        let found = self.seen.found.iter_mut().rev().find(is_near)?;
        let first = distance(found.at, at);
        let last = first + more.cast_signed();
        let (inside, checked) = (found.inside, found.checked.clone());
        let pointer = found.pointer.moved(first);
        found.checked = first.min(*checked.start())..=last.max(*checked.end());
        let end = i32::try_from(self.view.page()).unwrap_or_default();
        if last > *checked.end() {
            let condition = IntCC::UnsignedGreaterThanOrEqual;
            let is_after = self.is(condition, inside, (end - last).cast_unsigned());
            self.leave_if(is_after);
        }
        if first < *checked.start() {
            let is_before = self.is(IntCC::UnsignedLessThan, inside, first.unsigned_abs());
            self.leave_if(is_before);
        }
        Some(pointer)
    }
}

const fn distance(from: Sum, to: Sum) -> i32 {
    to.more.wrapping_sub(from.more).cast_signed()
}
