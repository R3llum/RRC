//! The instructions that use the RAM, the ROM and pixels.

use super::super::pixels::{DITHER, HIGH_NIBBLE, KEEP_HIGH, ZERO_TOO};
use super::super::status::{ALT1, ALT2};
use super::super::{Frame, Gsu};
use super::emit::{Busy, Emitter, PIXELS, PLACE, Reg, SET, Start, in_row};
use super::graph::Step;
use super::{in_chip, in_frame};
use crate::bits::{low_byte, sign_extend};
use crate::recomp::cpu::memory::flags;
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use std::mem::offset_of;

impl Emitter<'_> {
    /// Lets the time pass until `ready`, if that is later.
    fn wait_until(&mut self, busy: Busy, ready: Reg) {
        match busy {
            Busy::AtMost(0) => {}
            Busy::Exactly(clocks) => self.pass(clocks),
            Busy::AtMost(_) | Busy::Unknown => {
                self.settle();
                let (left, ready) = (self.get(Reg::Left), self.get(ready));
                let left = self.b.ins().smin(left, ready);
                self.set_left(left);
            }
        }
    }

    pub fn wait_for_rom(&mut self) {
        self.wait_until(self.rom, Reg::RomLeft);
        self.rom = Busy::READY;
    }

    fn wait_for_ram(&mut self) {
        self.wait_until(self.ram, Reg::RamLeft);
        self.ram = Busy::READY;
    }

    /// Notes that the ROM or the RAM is busy from now on, for this many clocks.
    fn begin(&mut self, clocks: u32, ready: Reg) -> Busy {
        self.settle();
        let left = self.get(Reg::Left);
        let left = self.plus(left, -clocks.cast_signed());
        self.set(ready, left);
        Busy::Exactly(clocks)
    }

    /// R14 has changed: the byte there is loaded in advance.
    pub fn load_rom(&mut self) {
        let address = self.get(Reg::R(14));
        let (start, mask) = (self.start(Start::Rom), self.start(Start::RomMask));
        let offset = self.b.ins().band(address, mask);
        let offset = self.widen(offset, types::I64);
        let place = self.b.ins().iadd(start, offset);
        let value = self.b.ins().uload8(types::I32, flags(), place, 0);
        self.set(Reg::RomData, value);
        self.rom = self.begin(self.region.setup.times().0, Reg::RomLeft);
    }

    /// Where something in the RAM is in the memory of this computer: an address, and how far behind it.
    fn in_ram(&mut self, address: Value) -> (Value, i32) {
        let start = self.start(Start::Ram);
        if let Some(address) = self.known(address) {
            return (start, (address & self.ram_mask).cast_signed());
        }
        let offset = if self.ram_mask == 0xffff {
            address
        } else {
            let address = self.longer(address);
            self.and(address, self.ram_mask)
        };
        let offset = self.widen(offset, types::I64);
        (self.b.ins().iadd(start, offset), 0)
    }

    fn load_byte(&mut self, address: Value) -> Value {
        let (place, offset) = self.in_ram(address);
        self.b.ins().uload8(types::I32, flags(), place, offset)
    }

    fn store_byte(&mut self, address: Value, value: Value) {
        let (place, offset) = self.in_ram(address);
        self.b.ins().istore8(flags(), value, place, offset);
    }

    /// Emits both ways to reach a word. At an even address, which is the usual one, it lies as in the memory of
    /// this computer. At an odd one the upper byte is before the lower one: always at the address with the lowest
    /// bit turned.
    fn reach_word(&mut self, address: Value, mut way: impl FnMut(&mut Self, bool)) {
        if let Some(address) = self.known(address) {
            return way(self, address & 1 == 0);
        }
        let (odd, even) = (self.b.create_block(), self.b.create_block());
        let on = self.b.create_block();
        self.b.set_cold_block(odd);
        let is_odd = self.and(address, 1);
        self.b.ins().brif(is_odd, odd, &[], even, &[]);
        for (block, is_even) in [(odd, false), (even, true)] {
            self.b.seal_block(block);
            self.b.switch_to_block(block);
            way(self, is_even);
            self.b.ins().jump(on, &[]);
        }
        self.b.seal_block(on);
        self.b.switch_to_block(on);
    }

    fn load(&mut self, address: Value, is_word: bool) -> Value {
        self.wait_for_ram();
        if !is_word {
            return self.load_byte(address);
        }
        let result = self.b.declare_var(types::I32);
        self.reach_word(address, |emitter, is_even| {
            let value = if is_even {
                let (place, offset) = emitter.in_ram(address);
                let ins = emitter.b.ins();
                ins.uload16(types::I32, flags(), place, offset)
            } else {
                let low = emitter.load_byte(address);
                let address = emitter.b.ins().bxor_imm_u(address, 1);
                let high = emitter.load_byte(address);
                let high = emitter.left(high, 8);
                emitter.b.ins().bor(low, high)
            };
            emitter.b.def_var(result, value);
        });
        self.b.use_var(result)
    }

    fn store(&mut self, address: Value, value: Value, is_word: bool) {
        let time = self.region.setup.times().0;
        self.wait_for_ram();
        if is_word {
            self.reach_word(address, |emitter, is_even| {
                if is_even {
                    let (place, offset) = emitter.in_ram(address);
                    emitter.b.ins().istore16(flags(), value, place, offset);
                } else {
                    emitter.store_byte(address, value);
                    let address = emitter.b.ins().bxor_imm_u(address, 1);
                    let high = emitter.right(value, 8);
                    emitter.store_byte(address, high);
                }
            });
            // The second byte waits for the first.
            self.pass(time);
        } else {
            self.store_byte(address, value);
        }
        self.ram = self.begin(time, Reg::RamLeft);
    }

    pub fn use_ram(&mut self, op: u8) {
        let is_word = !self.has(ALT1);
        match op {
            0x90 => {
                let (address, value) = (self.get(Reg::LastRam), self.source());
                self.store(address, value, true);
            }
            0x30..=0x3b => {
                let (address, value) = (self.register(op), self.source());
                self.set(Reg::LastRam, address);
                self.store(address, value, is_word);
            }
            _ => {
                let address = self.register(op);
                self.set(Reg::LastRam, address);
                let value = self.load(address, is_word);
                self.set_target(value);
            }
        }
    }

    /// `IBT` and `IWT` load what follows the opcode. The others use it as an address in the RAM.
    pub fn use_operand(&mut self, step: &Step) {
        let is_short = step.op < 0xf0;
        if !self.has(ALT1 | ALT2) {
            let value = if is_short {
                sign_extend(low_byte(step.operand))
            } else {
                step.operand
            };
            let value = self.number(value.into());
            return self.set_register(step.op, value);
        }
        let address = if is_short {
            step.operand << 1
        } else {
            step.operand
        };
        let address = self.number(address.into());
        self.set(Reg::LastRam, address);
        if self.has(ALT1) {
            let value = self.load(address, true);
            self.set_register(step.op, value);
        } else {
            let value = self.register(step.op);
            self.store(address, value, true);
        }
    }

    pub fn use_color_and_rom(&mut self, op: u8) {
        let source = self.source();
        if op == 0x4e {
            return self.set_color(source);
        }
        if op == 0xdf && self.has(ALT2) {
            return if self.has(ALT1) {
                self.set_rom_bank(source)
            } else {
                self.set_ram_bank(source)
            };
        }
        self.wait_for_rom();
        let data = self.get(Reg::RomData);
        if op == 0xdf {
            return self.set_color(data);
        }
        let value = match (self.has(ALT2), self.has(ALT1)) {
            (false, false) => data,
            (false, true) => {
                let (low, high) = (self.and(source, 0xff), self.left(data, 8));
                self.b.ins().bor(low, high)
            }
            (true, false) => {
                let high = self.and(source, 0xff00);
                self.b.ins().bor(high, data)
            }
            (true, true) => {
                let low = self.b.ins().ireduce(types::I8, data);
                let value = self.b.ins().sextend(types::I32, low);
                self.and(value, 0xffff)
            }
        };
        self.set_target(value);
    }

    /// `RAMB`. Without a second bank it changes nothing.
    fn set_ram_bank(&mut self, value: Value) {
        self.wait_for_ram();
        let bank = self.and(value, 1);
        self.put_field(bank, in_chip(offset_of!(Gsu, ram_bank)), types::I8);
        if self.has_ram_banks {
            let offset = self.left(bank, 16);
            let offset = self.widen(offset, types::I64);
            let all = self.address_in_frame(offset_of!(Frame, all_ram));
            let start = self.b.ins().iadd(all, offset);
            self.set_start(Start::Ram, start);
        }
    }

    /// `ROMB`. The interpreter goes on when nothing is in that bank.
    fn set_rom_bank(&mut self, value: Value) {
        self.wait_for_rom();
        let bank = self.and(value, 0x7f);
        self.put_field(bank, in_chip(offset_of!(Gsu, rom_bank)), types::I8);
        let starts = self.address_in_frame(offset_of!(Frame, rom_starts));
        let place = self.left(bank, 3);
        let place = self.widen(place, types::I64);
        let place = self.b.ins().iadd(starts, place);
        let start = self.b.ins().load(types::I64, flags(), place, 0);
        self.settle();
        let (on, after) = (self.b.create_block(), self.step.after());
        self.split(start, |emitter, is_there| {
            if is_there {
                emitter.b.ins().jump(on, &[]);
            } else {
                emitter.leave(after, 0);
            }
        });
        self.b.seal_block(on);
        self.b.switch_to_block(on);
        self.set_start(Start::Rom, start);
        // From `$40` on, banks have 64 KB.
        let high = self.and(bank, 0x40);
        let high = self.left(high, 9);
        let mask = self.b.ins().bor_imm_u(high, 0x7fff);
        self.set_start(Start::RomMask, mask);
    }

    fn address_in_frame(&mut self, field: usize) -> Value {
        let ins = self.b.ins();
        ins.load(types::I64, flags(), self.base, in_frame(field))
    }

    /// As `new_color` does it.
    fn set_color(&mut self, source: Value) {
        let options = self.region.setup.options();
        let color = if options & (HIGH_NIBBLE | KEEP_HIGH) == 0 {
            self.and(source, 0xff)
        } else {
            let source = if options & HIGH_NIBBLE != 0 {
                self.right(source, 4)
            } else {
                source
            };
            let low = self.and(source, 0x0f);
            let old = self.get(Reg::Color);
            let high = self.and(old, 0xf0);
            self.b.ins().bor(high, low)
        };
        self.set(Reg::Color, color);
    }

    /// The coordinates in R1 and R2.
    pub fn coordinates(&mut self) -> (Value, Value) {
        let (x, y) = (self.get(Reg::R(1)), self.get(Reg::R(2)));
        (self.and(x, 0xff), self.and(y, 0xff))
    }

    pub fn read_pixel(&mut self) {
        let (x, y) = self.coordinates();
        let result = self.call(offset_of!(Frame, read_pixel), x, y);
        let clocks = self.right(result, 8);
        self.pass_some(clocks);
        let color = self.and(result, 0xff);
        self.finish(color);
    }

    pub fn pass_some(&mut self, clocks: Value) {
        let left = self.get(Reg::Left);
        let left = self.b.ins().isub(left, clocks);
        self.set_left(left);
    }

    /// The bits that make a color one that is drawn. `None` if all are.
    pub const fn drawn_colors(&self) -> Option<u32> {
        let setup = self.region.setup;
        match setup.options() {
            options if options & ZERO_TOO != 0 => None,
            options if setup.is_deep() && options & KEEP_HIGH == 0 => Some(0xff),
            _ => Some(0x0f),
        }
    }

    /// As `Row::place_of`.
    pub fn place_of_row(&mut self, x: Value, y: Value) -> Value {
        let (line, column) = (self.left(y, 5), self.right(x, 3));
        self.b.ins().bor(line, column)
    }

    /// A field of the row that is drawn.
    pub fn load_row(&mut self, field: usize, size: Type) -> Value {
        let place = in_row(field);
        if size == types::I8 {
            self.b.ins().uload8(types::I32, flags(), self.base, place)
        } else {
            self.b.ins().uload16(types::I32, flags(), self.base, place)
        }
    }

    pub fn plot(&mut self) {
        let (x, y) = self.coordinates();
        let options = self.region.setup.options();
        let is_deep = self.region.setup.is_deep();
        let color = self.get(Reg::Color);
        let on = self.b.create_block();
        if let Some(mask) = self.drawn_colors() {
            let bits = self.and(color, mask);
            let draw = self.b.create_block();
            self.b.ins().brif(bits, draw, &[], on, &[]);
            self.b.seal_block(draw);
            self.b.switch_to_block(draw);
        }
        let color = if options & DITHER != 0 && !is_deep {
            let differ = self.b.ins().bxor(x, y);
            let is_odd = self.and(differ, 1);
            let (low, high) = (self.and(color, 0x0f), self.right(color, 4));
            self.b.ins().select(is_odd, high, low)
        } else {
            color
        };
        self.draw(x, y, color);
        self.b.ins().jump(on, &[]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
        let next = self.get(Reg::R(1));
        let next = self.count(next, 1);
        self.set_register(1, next);
    }

    /// Puts a pixel in the row that is drawn, and begins another if it is not in that, or full.
    fn draw(&mut self, x: Value, y: Value, color: Value) {
        let place = self.place_of_row(x, y);
        self.find_row(place);
        let index = self.and(x, 7);
        let wide = self.widen(index, types::I64);
        let pixel = self.b.ins().iadd(self.base, wide);
        self.b.ins().istore8(flags(), color, pixel, in_row(PIXELS));
        let one = self.number(1);
        let bit = self.b.ins().ishl(one, index);
        let set = self.load_row(SET, types::I8);
        let set = self.b.ins().bor(set, bit);
        self.b.ins().istore8(flags(), set, self.base, in_row(SET));
        self.start_row_if_full(set, place);
    }

    /// Begins another row, unless the one that is drawn is at this place.
    pub fn find_row(&mut self, place: Value) {
        let old = self.load_row(PLACE, types::I16);
        let is_other = self.b.ins().icmp(IntCC::NotEqual, old, place);
        self.start_row_if(is_other, place);
    }

    pub fn start_row_if_full(&mut self, set: Value, place: Value) {
        let is_full = self.is(IntCC::Equal, set, 0xff);
        self.start_row_if(is_full, place);
    }

    fn start_row_if(&mut self, condition: Value, place: Value) {
        let (start, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(start);
        self.b.ins().brif(condition, start, &[], on, &[]);
        self.b.seal_block(start);
        self.b.switch_to_block(start);
        let clocks = self.call(offset_of!(Frame, start_row), place, place);
        self.pass_some(clocks);
        self.b.ins().jump(on, &[]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
    }
}
