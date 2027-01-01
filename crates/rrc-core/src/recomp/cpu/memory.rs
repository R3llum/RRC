//! Addresses, loads and stores.

use super::seen::Found;
use super::{Emitter, Ops, Reg};
use crate::bits::{long, low_word};
use crate::bus::map::Area;
use crate::bus::memory::COST_SHIFT;
use crate::decode::{Instr, Long, Mode as Operand};
use crate::recomp::graph::{fixed_address, step_on};
use crate::recomp::key::{FAST_ROM, X};
use crate::recomp::view::Table;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::immediates::Offset32;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Value, types};
use std::ops::RangeInclusive;

/// Where the bytes of a value are.
#[derive(Clone, Copy)]
pub enum Place {
    /// Known when compiling. `stays` in bank 0 when it goes past the end.
    Fixed { address: u32, stays: bool },
    /// `offset` from `bank`, which is a whole address. The offset is at most `most`.
    At { bank: u32, offset: Value, most: u32 },
}

/// An address in the memory of this computer, and what an access costs.
#[derive(Clone)]
pub struct Pointer {
    pub base: Value,
    offset: i32,
    clocks: Clocks,
    /// The places in work RAM where it can be, for a byte. `None` when that can be anywhere.
    places: Option<RangeInclusive<i32>>,
}

impl Pointer {
    /// The same for an address so many bytes behind. It costs as much.
    pub fn moved(&self, bytes: i32) -> Self {
        Self {
            offset: self.offset + bytes,
            ..self.clone()
        }
    }
}

#[derive(Clone, Copy)]
enum Clocks {
    Known(u32),
    Later(Value),
}

/// Offsets inside `Layout` are small.
pub fn small(value: usize) -> i64 {
    i64::try_from(value).unwrap_or_default()
}

/// Nothing that compiled code reads can fault: every address was checked.
pub const fn flags() -> MemFlagsData {
    MemFlagsData::new().with_notrap()
}

impl Emitter<'_> {
    fn bank_zero(address: u32) -> Place {
        Place::Fixed {
            address,
            stays: true,
        }
    }

    /// The X or Y register, and its largest value.
    fn index(&mut self, reg: Reg) -> (Value, u32) {
        let most = if self.mode().has(X) { 0xff } else { 0xffff };
        (self.get(reg), most)
    }

    /// Works out where the operand is, as `interp::address::resolve` does.
    pub fn resolve(&mut self, instr: &Instr) -> Place {
        let mode = self.mode();
        if instr.mode.is_direct() && mode.d() & 0xff != 0 {
            self.now += self.view.idle();
        }
        let bank = long(mode.db(), 0);
        let direct = mode.d().wrapping_add(instr.word());
        match instr.mode {
            Operand::DpX => self.near(direct, Reg::X),
            Operand::DpY => self.near(direct, Reg::Y),
            Operand::Sr => self.stack_place(instr.word()),
            Operand::DpInd => self.through(Self::bank_zero(direct.into())),
            Operand::DpXInd => {
                let pointer = self.near(direct, Reg::X);
                self.through(pointer)
            }
            Operand::DpIndY => {
                let base = self.load(Self::bank_zero(direct.into()), true);
                self.crossing(instr, base, Reg::Y);
                self.indexed(bank, base, 0xffff, Reg::Y)
            }
            Operand::SrIndY => {
                let pointer = self.stack_place(instr.word());
                let base = self.load(pointer, true);
                self.indexed(bank, base, 0xffff, Reg::Y)
            }
            Operand::DpLong => self.through_long(direct),
            Operand::DpLongY => {
                let Place::At { offset, .. } = self.through_long(direct) else {
                    return Self::bank_zero(direct.into());
                };
                self.indexed(0, offset, 0xff_ffff, Reg::Y)
            }
            Operand::AbsX => self.after_operand(instr, bank, Reg::X),
            Operand::AbsY => self.after_operand(instr, bank, Reg::Y),
            Operand::LongX => self.after_operand(instr, instr.operand & 0xff_0000, Reg::X),
            Operand::Dp
            | Operand::Abs
            | Operand::Long
            | Operand::None
            | Operand::Accumulator
            | Operand::Immediate
            | Operand::Relative
            | Operand::RelativeLong
            | Operand::AbsInd
            | Operand::AbsXInd
            | Operand::AbsIndLong
            | Operand::Banks => Place::Fixed {
                address: fixed_address(mode, instr).unwrap_or_default(),
                stays: instr.mode.is_direct(),
            },
        }
    }

    /// An indexed place in bank 0, where addresses wrap.
    fn near(&mut self, base: u16, index: Reg) -> Place {
        let (index, most) = self.index(index);
        self.wrapped(base, index, most)
    }

    fn wrapped(&mut self, base: u16, index: Value, most: u32) -> Place {
        let sum = self.plus(index, base.into());
        let most = u32::from(base) + most;
        if most < 0x1_0000 {
            return Place::At {
                bank: 0,
                offset: sum,
                most,
            };
        }
        Place::At {
            bank: 0,
            offset: self.and(sum, 0xffff),
            most: 0xffff,
        }
    }

    fn stack_place(&mut self, offset: u16) -> Place {
        let s = self.get(Reg::S);
        self.wrapped(offset, s, 0xffff)
    }

    /// Follows a 16-bit pointer into the data bank.
    fn through(&mut self, pointer: Place) -> Place {
        let offset = self.load(pointer, true);
        Place::At {
            bank: long(self.mode().db(), 0),
            offset,
            most: 0xffff,
        }
    }

    fn through_long(&mut self, pointer: u16) -> Place {
        let low = self.load(Self::bank_zero(pointer.into()), true);
        let third = pointer.wrapping_add(2);
        let bank = self.load(Self::bank_zero(third.into()), false);
        let bank = self.left(bank, 16);
        Place::At {
            bank: 0,
            offset: self.b.ins().bor(low, bank),
            most: 0xff_ffff,
        }
    }

    fn after_operand(&mut self, instr: &Instr, bank: u32, index: Reg) -> Place {
        let base = low_word(instr.operand);
        let start = self.number(base.into());
        self.crossing(instr, start, index);
        self.indexed(bank, start, base.into(), index)
    }

    /// `bank` + `base` + an index, going on into the next bank.
    fn indexed(&mut self, bank: u32, base: Value, most: u32, index: Reg) -> Place {
        let (index, index_most) = self.index(index);
        Place::At {
            bank,
            offset: self.sum(base, index),
            most: most + index_most,
        }
    }

    /// The cycle for an index of 16 bits, or one that takes the address to another page.
    fn crossing(&mut self, instr: &Instr, base: Value, index: Reg) {
        if !instr.crossing {
            return;
        }
        if !self.mode().has(X) {
            self.now += self.view.idle();
            return;
        }
        let index = self.get(index);
        let low = self.and(base, 0xff);
        let sum = self.sum(low, index);
        let crosses = self.right(sum, 8);
        let idle = self.view.idle();
        let clocks = self.times(crosses, idle);
        self.later.push(clocks);
    }

    /// Loads a value with the clocks it takes.
    pub fn load(&mut self, place: Place, wide: bool) -> Value {
        if let Place::Fixed { address, stays } = place {
            let second = step_on(address, 1, stays);
            if self.is_special(address) || wide && self.is_special(second) {
                return self.ask_to_read(address, wide);
            }
            if let Some(value) = self.constant(address, second, wide) {
                return value;
            }
            if wide && !self.are_neighbors(address, second) {
                let low = self.load(place, false);
                let second = Place::Fixed {
                    address: second,
                    stays,
                };
                let high = self.load(second, false);
                let high = self.left(high, 8);
                return self.b.ins().bor(low, high);
            }
        }
        let pointer = self.pointer(place, wide, Table::Read);
        self.spend(&pointer, 1 + u32::from(wide));
        // Only a fixed place in work RAM has the base register itself.
        let is_fixed = pointer.base == self.base;
        if is_fixed && let Some(value) = self.recall(pointer.offset, wide) {
            return value;
        }
        let value = self.load_from(&pointer, wide);
        if is_fixed {
            self.seen.note(pointer.offset, wide, value);
        }
        value
    }

    pub fn load_from(&mut self, pointer: &Pointer, wide: bool) -> Value {
        let (base, offset) = (pointer.base, Offset32::new(pointer.offset));
        if wide {
            self.b.ins().uload16(types::I32, flags(), base, offset)
        } else {
            self.b.ins().uload8(types::I32, flags(), base, offset)
        }
    }

    fn store_to(&mut self, pointer: &Pointer, value: Value, wide: bool) {
        let (base, offset) = (pointer.base, Offset32::new(pointer.offset));
        if wide {
            self.b.ins().istore16(flags(), value, base, offset);
        } else {
            self.b.ins().istore8(flags(), value, base, offset);
        }
        let places = pointer.places.clone();
        let last = |places: RangeInclusive<i32>| *places.end() + i32::from(wide);
        self.seen
            .overwrite(places.map(|places| *places.start()..=last(places)));
        if base == self.base {
            self.seen.note(pointer.offset, wide, value);
        }
    }

    /// Stores a value with the clocks it takes.
    pub fn store(&mut self, place: Place, value: Value, wide: bool) {
        if let Place::Fixed { address, stays } = place {
            let second = step_on(address, 1, stays);
            if self.cannot_store(address) || wide && self.cannot_store(second) {
                return self.ask_to_write(address, value, wide);
            }
            if wide && !self.are_neighbors(address, second) {
                let high = self.right(value, 8);
                self.store(place, value, false);
                let second = Place::Fixed {
                    address: second,
                    stays,
                };
                return self.store(second, high, false);
            }
        }
        let pointer = self.pointer(place, wide, Table::Write);
        self.spend(&pointer, 1 + u32::from(wide));
        self.store_to(&pointer, value, wide);
    }

    /// Loads a value, changes it and stores it again.
    pub fn update(
        &mut self,
        place: Place,
        wide: bool,
        change: impl FnOnce(&mut Self, Value) -> Value,
    ) {
        // Both checks come before the change. Plain memory that can be written can be read.
        let to = self.pointer(place, wide, Table::Write);
        self.spend(&to, 1 + u32::from(wide));
        self.spend(&to, 1 + u32::from(wide));
        let value = self.load_from(&to, wide);
        let value = change(self, value);
        self.store_to(&to, value, wide);
    }

    /// `MVN` and `MVP`: moves one byte. The end of the node repeats it while A was not 0.
    pub fn move_byte(&mut self, instr: &Instr, op: Long) {
        let [to, from] = instr.word().to_le_bytes();
        let (x, most) = self.index(Reg::X);
        let (y, _) = self.index(Reg::Y);
        let place = |bank, offset| Place::At {
            bank: long(bank, 0),
            offset,
            most,
        };
        let value = self.load(place(from, x), false);
        self.store(place(to, y), value, false);
        let step = if op == Long::Mvn { 1 } else { -1 };
        for (reg, value) in [(Reg::X, x), (Reg::Y, y)] {
            let value = self.plus(value, step);
            let value = self.and(value, most);
            self.set(reg, value);
        }
        let mode = self.mode();
        let count = self.whole_a(mode);
        let less = self.plus(count, -1);
        let less = self.and(less, 0xffff);
        self.set_whole_a(less, mode);
        self.pulled = Some(count);
    }

    pub fn spend(&mut self, pointer: &Pointer, bytes: u32) {
        match pointer.clocks {
            Clocks::Known(clocks) => self.now += clocks * bytes,
            Clocks::Later(clocks) => {
                let clocks = self.times(clocks, bytes);
                self.later.push(clocks);
            }
        }
    }

    pub fn cost(&self, address: u32) -> u32 {
        self.view.cost(address, self.mode().has(FAST_ROM))
    }

    /// A value in the ROM.
    fn constant(&mut self, first: u32, second: u32, wide: bool) -> Option<Value> {
        let byte = |address| match self.view.area(address) {
            Area::Rom(offset) => Some(u32::from(self.view.rom()[offset])),
            Area::Wram(_) | Area::Sram(_) | Area::Special => None,
        };
        let mut value = byte(first)?;
        let mut clocks = self.cost(first);
        if wide {
            value |= byte(second)? << 8;
            clocks += self.cost(second);
        }
        self.now += clocks;
        Some(self.number(value))
    }

    /// One access of 16 bits reaches both bytes.
    fn are_neighbors(&self, first: u32, second: u32) -> bool {
        match (self.view.area(first), self.view.area(second)) {
            (Area::Wram(low), Area::Wram(high)) => high == low + 1,
            _ => !self.is_last_in_page(first),
        }
    }

    /// Finds memory. Leaves when it is not plain, when a value is split between two pages, or when a
    /// store would change the code of this region.
    pub fn pointer(&mut self, place: Place, wide: bool, table: Table) -> Pointer {
        let pointer = self.find_memory(place, wide, table);
        if table == Table::Write && !self.own.is_empty() {
            let address = self
                .b
                .ins()
                .iadd_imm_s(pointer.base, i64::from(pointer.offset));
            self.protect_code(address, 1 + u32::from(wide));
        }
        pointer
    }

    /// Leaves before a store of `bytes` bytes at `address`, in this computer's memory, that would
    /// hit the code of this region.
    pub fn protect_code(&mut self, address: Value, bytes: u32) {
        let (Some(first), Some(last)) = (self.own.first(), self.own.last()) else {
            return;
        };
        // Also a store that begins just before the code.
        let start = i64::from(first.start) - i64::from(bytes - 1);
        let end = i64::from(last.start) + small(last.bytes.len());
        // On ARM64 the clocks of a page may still be in the top byte, so only the lower half counts.
        let offset = self.b.ins().isub(address, self.base);
        let offset = self.b.ins().ireduce(types::I32, offset);
        let inside = self.b.ins().iadd_imm_s(offset, -start);
        let hit = self
            .b
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThan, inside, end - start);
        self.leave_if(hit);
    }

    fn find_memory(&mut self, place: Place, wide: bool, table: Table) -> Pointer {
        match place {
            Place::Fixed { address, stays } => {
                if wide && !self.are_neighbors(address, step_on(address, 1, stays)) {
                    let always = self.number(1);
                    self.leave_if(always);
                }
                if let Area::Wram(offset) = self.view.area(address) {
                    let offset = offset.cast_signed();
                    return Pointer {
                        base: self.base,
                        offset,
                        clocks: Clocks::Known(self.cost(address)),
                        places: Some(offset..=offset),
                    };
                }
                let address = self.number(address);
                self.look_up(address, 0, table)
            }
            Place::At { bank, offset, most } => {
                if let Some(pointer) = self.in_wram(bank, offset, most + u32::from(wide)) {
                    return pointer;
                }
                let mut address = if bank == 0 {
                    offset
                } else {
                    self.b.ins().iadd_imm_u(offset, i64::from(bank))
                };
                if bank + most > 0xff_ffff {
                    address = self.and(address, 0xff_ffff);
                }
                self.look_up(address, wide.into(), table)
            }
        }
    }

    /// The place is in work RAM, whatever the offset is.
    fn in_wram(&mut self, bank: u32, offset: Value, most: u32) -> Option<Pointer> {
        // Banks $7E and $7F are all work RAM, the others only show its first 8 KB.
        let size = if self.view.is_main() && bank & 0xfe_0000 == 0x7e_0000 {
            0x2_0000
        } else {
            self.view.shown()
        };
        let start = match self.view.area(bank) {
            Area::Wram(start) if start + most < size => start.cast_signed(),
            Area::Wram(_) | Area::Rom(_) | Area::Sram(_) | Area::Special => return None,
        };
        let offset = self.widen(offset, types::I64);
        Some(Pointer {
            base: self.b.ins().iadd(self.base, offset),
            offset: start,
            clocks: Clocks::Known(self.cost(bank)),
            places: Some(start..=start + most.cast_signed()),
        })
    }

    /// Uses the page table, for a byte and as many `more` after it. Section 5.4 of DESIGN.md.
    pub fn look_up(&mut self, address: Value, more: u32, table: Table) -> Pointer {
        let at = self.take_apart(address);
        if let Some(pointer) = self.find_near(at, more, table) {
            return pointer;
        }
        let size = self.view.page();
        let page = self.right(address, size.trailing_zeros());
        let page = self.widen(page, types::I64);
        let page = self.b.ins().ishl_imm_u(page, 3);
        let table_start = self.b.ins().iadd_imm_s(self.base, self.view.table(table));
        let slot = self.b.ins().iadd(table_start, page);
        let entry = self.b.ins().load(types::I64, flags(), slot, 0);
        let nothing = self.b.ins().icmp_imm_u(IntCC::Equal, entry, 0);
        self.leave_if(nothing);
        let last = u32::try_from(size - 1).unwrap_or_default();
        let inside = self.and(address, last);
        if more > 0 {
            let split = self.is(IntCC::UnsignedGreaterThan, inside, last - more);
            self.leave_if(split);
        }
        let clocks = self.b.ins().ushr_imm_u(entry, i64::from(COST_SHIFT));
        let clocks = self.b.ins().ireduce(types::I32, clocks);
        // Only ARM64 ignores the top byte of an address.
        let page = if cfg!(target_arch = "aarch64") {
            entry
        } else {
            self.b.ins().band_imm_u(entry, (1 << COST_SHIFT) - 1)
        };
        let distance = self.widen(inside, types::I64);
        let pointer = Pointer {
            base: self.b.ins().iadd(page, distance),
            offset: 0,
            clocks: Clocks::Later(clocks),
            places: None,
        };
        self.seen.find(Found {
            at,
            table,
            pointer: pointer.clone(),
            inside,
            checked: 0..=more.cast_signed(),
        });
        pointer
    }

    const fn is_last_in_page(&self, address: u32) -> bool {
        (address as usize + 1).is_multiple_of(self.view.page())
    }
}
