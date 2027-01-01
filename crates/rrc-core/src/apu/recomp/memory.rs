//! Addresses, loads and stores.

use super::super::decode::Mode;
use super::super::memory::{Frame, Shared};
use super::emit::{Emitter, Reg};
use super::graph::is_active;
use super::{in_frame, in_shared};
use crate::apu::dsp::fast::reach::{ECHO, FIRST, place_of};
use crate::bits::low_byte;
use crate::recomp::backend::Backend;
use crate::recomp::cpu::memory::flags;
use crate::recomp::ops::Ops;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, InstBuilder, Value, types};
use cranelift_codegen::isa::CallConv;
use std::mem::offset_of;

/// Compiled code runs only while the echo is not in the first two pages, and never comes from there.
pub const SAFE: u16 = 0x200;

/// Where a byte is.
#[derive(Clone, Copy)]
pub enum Spot {
    Fixed(u16),
    /// In page 0. It may be a register.
    Low(Value),
    /// In page 1.
    High(Value),
    Anywhere(Value),
}

/// Whether a call belongs to the usual way through a region.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Always,
    /// Then the call keeps all registers. It takes longer, but the region does not have to save any.
    Rarely,
}

impl Emitter<'_> {
    pub fn load(&mut self, mode: Mode, operand: u16) -> Value {
        if mode == Mode::Immediate {
            return self.number(low_byte(operand).into());
        }
        let spot = self.spot(mode, operand);
        self.byte(spot)
    }

    /// Works out where the operand is.
    pub fn spot(&mut self, mode: Mode, operand: u16) -> Spot {
        let place = self.step.place;
        let low = low_byte(operand);
        match mode {
            Mode::Immediate | Mode::Absolute => Spot::Fixed(operand),
            Mode::Direct => Spot::Fixed(place.direct(low)),
            Mode::DirectX => self.direct(low, Reg::X),
            Mode::DirectY => self.direct(low, Reg::Y),
            Mode::AtX => self.direct(0, Reg::X),
            Mode::AbsoluteX | Mode::AbsoluteY if self.step.is_loose => {
                let offset = i32::from(place.pc) + 1;
                let base = self.b.ins().uload16(types::I32, flags(), self.base, offset);
                self.sum(
                    base,
                    if mode == Mode::AbsoluteX {
                        Reg::X
                    } else {
                        Reg::Y
                    },
                )
            }
            Mode::AbsoluteX => self.indexed(operand, Reg::X),
            Mode::AbsoluteY => self.indexed(operand, Reg::Y),
            Mode::PointerX => {
                let first = self.direct(low, Reg::X);
                let second = self.direct(low.wrapping_add(1), Reg::X);
                Spot::Anywhere(self.word_at(first, second))
            }
            Mode::PointerY => {
                let [first, second] =
                    [low, low.wrapping_add(1)].map(|offset| Spot::Fixed(place.direct(offset)));
                let pointer = self.word_at(first, second);
                self.sum(pointer, Reg::Y)
            }
        }
    }

    /// A place in the direct page, where addresses wrap.
    fn direct(&mut self, offset: u8, index: Reg) -> Spot {
        let index = self.get(index);
        let sum = self.plus(index, offset.into());
        let low = self.and(sum, 0xff);
        if self.step.place.high_page {
            Spot::High(self.plus(low, 0x100))
        } else {
            Spot::Low(low)
        }
    }

    fn indexed(&mut self, base: u16, index: Reg) -> Spot {
        let index = self.get(index);
        let sum = self.b.ins().iadd_imm_u(index, i64::from(base));
        Spot::Anywhere(self.and(sum, 0xffff))
    }

    fn sum(&mut self, base: Value, index: Reg) -> Spot {
        let index = self.get(index);
        let sum = self.b.ins().iadd(base, index);
        Spot::Anywhere(self.and(sum, 0xffff))
    }

    fn word_at(&mut self, first: Spot, second: Spot) -> Value {
        let low = self.byte(first);
        let high = self.byte(second);
        let high = self.left(high, 8);
        self.b.ins().bor(low, high)
    }

    /// The target of `jmp [!abs+x]`.
    pub fn jump_table(&mut self, operand: u16) -> Value {
        let first = self.indexed(operand, Reg::X);
        let second = self.indexed(operand.wrapping_add(1), Reg::X);
        self.word_at(first, second)
    }

    /// A word in the table at the end of memory.
    pub fn fixed_word(&mut self, address: u16) -> Value {
        self.word_at(Spot::Fixed(address), Spot::Fixed(address + 1))
    }

    pub fn byte(&mut self, spot: Spot) -> Value {
        match spot {
            Spot::Fixed(address) => self.fixed_byte(address),
            Spot::Low(address) => {
                let register = self.is(IntCC::UnsignedGreaterThanOrEqual, address, 0xf0);
                self.byte_or_ask(register, spot)
            }
            Spot::High(address) => self.plain_byte(address),
            Spot::Anywhere(address) => {
                let echo = self.marks(address);
                let echo = self.and(echo, ECHO.into());
                let odd = self.or_register(echo, address);
                self.byte_or_ask(odd, spot)
            }
        }
    }

    fn fixed_byte(&mut self, address: u16) -> Value {
        let offset = match address {
            0xf2 => in_shared(offset_of!(Shared, dsp_register)),
            0xf4..=0xf7 => return self.port(address),
            0xf0 | 0xf1 | 0xfa..=0xfc => return self.number(0),
            0xf3 | 0xfd..=0xff => {
                let address = self.number(address.into());
                return self.ask(address, How::Always);
            }
            SAFE.. => {
                let marks = self.fixed_marks(address);
                let echo = self.and(marks, ECHO.into());
                return self.byte_or_ask(echo, Spot::Fixed(address));
            }
            _ => address.into(),
        };
        self.b.ins().uload8(types::I32, flags(), self.base, offset)
    }

    /// Reads a port, or asks for it when a byte has arrived there before this instruction.
    fn port(&mut self, address: u16) -> Value {
        let arrival = in_shared(offset_of!(Shared, arrival));
        let arrival = self.b.ins().load(types::I32, flags(), self.base, arrival);
        let left = self.left_after();
        let left = self.plus(left, self.step.instr.cycles.into());
        let has_arrived = self
            .b
            .ins()
            .icmp(IntCC::SignedLessThanOrEqual, left, arrival);
        let (ask, on) = self.rarely(has_arrived);
        self.b.append_block_param(on, types::I32);
        let port = in_shared(offset_of!(Shared, to_spc)) + i32::from(address - 0xf4);
        let value = self.b.ins().uload8(types::I32, flags(), self.base, port);
        self.join(value, ask, on, Spot::Fixed(address))
    }

    /// Reads plain memory, or asks for the byte when `odd` is not 0.
    fn byte_or_ask(&mut self, odd: Value, spot: Spot) -> Value {
        let (ask, on) = self.rarely(odd);
        self.b.append_block_param(on, types::I32);
        let address = self.address(spot);
        let value = self.plain_byte(address);
        self.join(value, ask, on, spot)
    }

    /// Goes to `on` with this value, and in the block `ask` with one that is asked for.
    fn join(&mut self, value: Value, ask: Block, on: Block, spot: Spot) -> Value {
        self.b.ins().jump(on, &[value.into()]);
        self.b.switch_to_block(ask);
        let address = self.address(spot);
        let value = self.ask(address, How::Rarely);
        self.b.ins().jump(on, &[value.into()]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
        self.b.block_params(on)[0]
    }

    fn address(&mut self, spot: Spot) -> Value {
        match spot {
            Spot::Fixed(address) => self.number(address.into()),
            Spot::Low(address) | Spot::High(address) | Spot::Anywhere(address) => address,
        }
    }

    fn plain_byte(&mut self, address: Value) -> Value {
        let place = self.pointer(address);
        self.b.ins().uload8(types::I32, flags(), place, 0)
    }

    pub fn put(&mut self, spot: Spot, value: Value) {
        let odd = match spot {
            Spot::Fixed(address) if is_active(address) => {
                let address = self.number(address.into());
                let stop = self.tell(address, value, How::Always);
                return self.stop_if(stop);
            }
            Spot::Fixed(address) => {
                if address == 0xf2 {
                    let register = in_shared(offset_of!(Shared, dsp_register));
                    self.b.ins().istore8(flags(), value, self.base, register);
                }
                self.fixed_marks(address)
            }
            Spot::Low(address) => {
                let part = self.right(address, 2);
                let part = self.pointer(part);
                let marks = self.marks_at(part, FIRST);
                self.or_register(marks, address)
            }
            Spot::High(_) => self.fixed_marks(SAFE - 1),
            Spot::Anywhere(address) => {
                let marks = self.marks(address);
                self.or_register(marks, address)
            }
        };
        self.put_or_tell(odd, spot, value);
    }

    /// Writes plain memory, or lets `calls::write` do it when `odd` is not 0.
    fn put_or_tell(&mut self, odd: Value, spot: Spot, value: Value) {
        let (tell, on) = self.rarely(odd);
        let stop = self.b.append_block_param(on, types::I32);
        let address = self.address(spot);
        let place = self.pointer(address);
        self.b.ins().istore8(flags(), value, place, 0);
        let zero = self.number(0);
        self.b.ins().jump(on, &[zero.into()]);
        self.b.switch_to_block(tell);
        let address = self.address(spot);
        let result = self.tell(address, value, How::Rarely);
        self.b.ins().jump(on, &[result.into()]);
        self.b.seal_block(on);
        self.b.switch_to_block(on);
        // There is no code in the first two pages, and no register at a known address gets here.
        if !matches!(spot, Spot::Fixed(..SAFE) | Spot::High(_)) {
            self.stop_if(stop);
        }
    }

    /// Goes on in a new block, or in the first of these when `condition` is not 0. The second one is
    /// where both should meet.
    fn rarely(&mut self, condition: Value) -> (Block, Block) {
        let [rare, usual, on] = [(); 3].map(|()| self.b.create_block());
        self.b.set_cold_block(rare);
        self.b.ins().brif(condition, rare, &[], usual, &[]);
        self.b.seal_block(rare);
        self.b.seal_block(usual);
        self.b.switch_to_block(usual);
        (rare, on)
    }

    /// `odd`, or not 0 when the address is that of a register.
    fn or_register(&mut self, odd: Value, address: Value) -> Value {
        let offset = self.plus(address, -0xf0);
        let register = self.is(IntCC::UnsignedLessThan, offset, 0x10);
        let register = self.widen(register, types::I32);
        self.b.ins().bor(odd, register)
    }

    /// The marks in `Shared::pages` for an address.
    fn marks(&mut self, address: Value) -> Value {
        let page = self.right(address, 8);
        let page = self.pointer(page);
        self.marks_at(page, 0)
    }

    fn fixed_marks(&mut self, address: u16) -> Value {
        self.marks_at(self.base, place_of(address))
    }

    fn marks_at(&mut self, base: Value, place: usize) -> Value {
        let offset = in_shared(offset_of!(Shared, pages) + place);
        self.b.ins().uload8(types::I32, flags(), base, offset)
    }

    fn pointer(&mut self, address: Value) -> Value {
        let address = self.widen(address, types::I64);
        self.b.ins().iadd(self.base, address)
    }

    /// The stack is at `$0100`.
    pub fn push(&mut self, value: Value) {
        let s = self.get(Reg::S);
        let place = self.plus(s, 0x100);
        self.put(Spot::High(place), value);
        let s = self.plus(s, -1);
        let s = self.and(s, 0xff);
        self.set(Reg::S, s);
    }

    pub fn pull(&mut self) -> Value {
        let s = self.get(Reg::S);
        let s = self.plus(s, 1);
        let s = self.and(s, 0xff);
        self.set(Reg::S, s);
        let place = self.pointer(s);
        self.b.ins().uload8(types::I32, flags(), place, 0x100)
    }

    fn ask(&mut self, address: Value, how: How) -> Value {
        let function = match how {
            How::Always => offset_of!(Frame, read),
            How::Rarely => offset_of!(Frame, read_kept),
        };
        self.call(function, &[address], how)
    }

    /// Not 0 when compiled code has to stop after this instruction.
    fn tell(&mut self, address: Value, value: Value, how: How) -> Value {
        let function = match how {
            How::Always => offset_of!(Frame, write),
            How::Rarely => offset_of!(Frame, write_kept),
        };
        self.call(function, &[address, value], how)
    }

    fn stop_if(&mut self, stop: Value) {
        self.stop = Some(match self.stop {
            Some(before) => self.b.ins().bor(before, stop),
            None => stop,
        });
    }

    /// Calls a function of `calls`. The time comes after the other parameters.
    fn call(&mut self, function: usize, params: &[Value], how: How) -> Value {
        let mut signature = Backend::bridge_signature(params.len() + 2);
        if how == How::Always {
            signature.call_conv = CallConv::SystemV;
            signature.returns.push(AbiParam::new(types::I32));
        }
        let signature = self.b.import_signature(signature);
        let function = self.load_frame(in_frame(function), types::I64);
        let memory = in_frame(offset_of!(Frame, memory));
        let mut all = vec![self.load_frame(memory, types::I64)];
        all.extend(params);
        all.push(self.left_after());
        all.push(self.number(self.step.instr.cycles.into()));
        let call = self.b.ins().call_indirect(signature, function, &all);
        match how {
            How::Always => self.b.inst_results(call)[0],
            How::Rarely => self.load_frame(in_frame(offset_of!(Frame, answer)), types::I32),
        }
    }
}
