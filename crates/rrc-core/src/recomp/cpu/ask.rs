//! Calls to the bus, for everything that is not plain memory. See `bus::calls`.
//!
//! Only instructions that `graph` lets through get here: the access is all that is left of the
//! instruction, and the node ends after it.

use super::memory::flags;
use super::{Emitter, Ops, Reg};
use crate::bus::map::Area;
use crate::bus::memory::Frame;
use crate::decode::Instr;
use crate::recomp::view::{View, in_frame};
use cranelift_codegen::ir::{AbiParam, InstBuilder, Signature, Type, Value, types};
use cranelift_codegen::isa::CallConv;
use std::mem::offset_of;

impl Emitter<'_> {
    pub fn is_special(&self, address: u32) -> bool {
        self.view.area(address) == Area::Special
    }

    /// Not even the ROM can be written.
    pub fn cannot_store(&self, address: u32) -> bool {
        matches!(self.view.area(address), Area::Special | Area::Rom(_))
    }

    pub fn ask_to_read(&mut self, address: u32, wide: bool) -> Value {
        let last = last_byte(&self.step.instr);
        let place = self.number(address | u32::from(last) << 24);
        let params = [place, self.number(wide.into()), self.left_now()];
        let answer = self.call(offset_of!(Frame, read), &params, types::I64);
        let left = self.b.ins().ushr_imm_u(answer, 32);
        let left = self.b.ins().ireduce(types::I32, left);
        self.start_again(left);
        let value = self.b.ins().ireduce(types::I32, answer);
        self.and(value, Self::mask(wide))
    }

    pub fn ask_to_write(&mut self, address: u32, value: Value, wide: bool) {
        let is_main = matches!(self.view, View::Main(_));
        let left = match (address & 0x40_ffff, wide) {
            (0x2118, true) if is_main => {
                let params = [self.left_now(), value];
                self.call(offset_of!(Frame, write_vram), &params, types::I32)
            }
            (0x2118 | 0x2119, false) if is_main => {
                let params = [self.left_now(), value, self.number(address)];
                self.call(offset_of!(Frame, write_half), &params, types::I32)
            }
            _ => {
                let address = self.number(address);
                let params = [address, self.number(wide.into()), self.left_now(), value];
                self.call(offset_of!(Frame, write), &params, types::I32)
            }
        };
        self.start_again(left);
    }

    /// The clocks that are left right before the access.
    fn left_now(&mut self) -> Value {
        let left = self.get(Reg::Left);
        self.minus(left, self.clocks + self.now)
    }

    /// The bus has counted everything up to here.
    fn start_again(&mut self, left: Value) {
        self.set(Reg::Left, left);
        self.clocks = 0;
        self.now = 0;
    }

    /// Calls a function whose address is in the frame. Its first parameter is the bus.
    fn call(&mut self, function: usize, params: &[Value], result: Type) -> Value {
        let mut signature = Signature::new(CallConv::SystemV);
        let sizes = params.iter().map(|_| types::I32);
        let sizes = [types::I64].into_iter().chain(sizes);
        signature.params.extend(sizes.map(AbiParam::new));
        signature.returns.push(AbiParam::new(result));
        let signature = self.b.import_signature(signature);
        let function = self.load_frame(function, types::I64);
        let mut all = vec![self.load_frame(offset_of!(Frame, bus), types::I64)];
        all.extend(params);
        let call = self.b.ins().call_indirect(signature, function, &all);
        self.b.inst_results(call)[0]
    }

    pub fn load_frame(&mut self, field: usize, size: Type) -> Value {
        self.b.ins().load(size, flags(), self.base, in_frame(field))
    }
}

/// The byte that the instruction leaves on the bus: its last one.
fn last_byte(instr: &Instr) -> u8 {
    let operand = instr.operand.to_le_bytes();
    operand[usize::from(instr.length).saturating_sub(2).min(3)]
}
