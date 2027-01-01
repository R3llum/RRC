//! The first step of an instruction: where its operand is.

use super::Cpu;
use crate::bits::{high_byte, long, low_byte, word};
use crate::bus::Bus;
use crate::decode::{Instr, Mode, flag};

/// The addresses of both bytes of a value. The second is not always the next one: some modes wrap.
#[derive(Clone, Copy)]
pub struct Place {
    pub low: u32,
    pub high: u32,
}

impl Place {
    /// Goes on into the next bank.
    const fn linear(address: u32) -> Self {
        Self {
            low: address & 0xff_ffff,
            high: (address + 1) & 0xff_ffff,
        }
    }

    /// Stays in bank 0.
    pub const fn bank_zero(address: u16) -> Self {
        Self {
            low: address as u32,
            high: address.wrapping_add(1) as u32,
        }
    }
}

impl Cpu {
    /// An address in the direct page. In emulation mode an aligned page wraps, as on a 6502.
    fn direct_address(&self, offset: u16) -> u32 {
        if self.e && low_byte(self.d) == 0 {
            return u32::from(self.d | offset & 0xff);
        }
        u32::from(self.d.wrapping_add(offset))
    }

    pub(super) fn direct(&self, offset: u16) -> Place {
        Place {
            low: self.direct_address(offset),
            high: self.direct_address(offset.wrapping_add(1)),
        }
    }

    /// The pointer of `(dp,X)`. In emulation mode its second byte stays in the page of the first.
    fn direct_x_pointer(&self, offset: u16) -> Place {
        if !self.e || low_byte(self.d) == 0 {
            return self.direct(offset);
        }
        let low = self.d.wrapping_add(offset);
        let high = low & 0xff00 | low.wrapping_add(1) & 0xff;
        Place {
            low: u32::from(low),
            high: u32::from(high),
        }
    }

    /// An address in the data bank, which may go on into the next one.
    fn data(&self, address: u16, index: u16) -> Place {
        Place::linear(long(self.db, address) + u32::from(index))
    }
}

pub fn read_word<B: Bus>(bus: &mut B, place: Place) -> u16 {
    word(bus.read(place.low), bus.read(place.high))
}

/// A 24-bit pointer in bank 0.
pub fn read_long<B: Bus>(bus: &mut B, address: u16) -> u32 {
    let low = read_word(bus, Place::bank_zero(address));
    long(bus.read(u32::from(address.wrapping_add(2))), low)
}

/// A direct page that does not start at a page costs one more cycle.
pub fn spend_direct<B: Bus>(cpu: &Cpu, bus: &mut B) {
    if low_byte(cpu.d) != 0 {
        bus.idle(1);
    }
}

/// Works out where the operand is, and spends the cycles that depend on it.
pub fn resolve<B: Bus>(cpu: &Cpu, bus: &mut B, instr: &Instr) -> Place {
    if instr.mode.is_direct() {
        spend_direct(cpu, bus);
    }
    let operand = instr.word();
    match instr.mode {
        Mode::Dp => cpu.direct(operand),
        Mode::DpX => cpu.direct(operand.wrapping_add(cpu.x)),
        Mode::DpY => cpu.direct(operand.wrapping_add(cpu.y)),
        Mode::DpInd => cpu.data(read_word(bus, cpu.direct(operand)), 0),
        Mode::DpXInd => {
            let pointer = cpu.direct_x_pointer(operand.wrapping_add(cpu.x));
            cpu.data(read_word(bus, pointer), 0)
        }
        Mode::DpIndY => {
            let base = read_word(bus, cpu.direct(operand));
            indexed(cpu, bus, instr, base, cpu.y)
        }
        Mode::DpLong => Place::linear(read_long(bus, cpu.d.wrapping_add(operand))),
        Mode::DpLongY => {
            let base = read_long(bus, cpu.d.wrapping_add(operand));
            Place::linear(base + u32::from(cpu.y))
        }
        Mode::Abs => cpu.data(operand, 0),
        Mode::AbsX => indexed(cpu, bus, instr, operand, cpu.x),
        Mode::AbsY => indexed(cpu, bus, instr, operand, cpu.y),
        Mode::Long => Place::linear(instr.operand),
        Mode::LongX => Place::linear(instr.operand + u32::from(cpu.x)),
        Mode::Sr => Place::bank_zero(cpu.s.wrapping_add(operand)),
        Mode::SrIndY => {
            let base = read_word(bus, Place::bank_zero(cpu.s.wrapping_add(operand)));
            cpu.data(base, cpu.y)
        }
        // These have no operand in memory, or belong to a jump, which reads its own.
        Mode::None
        | Mode::Accumulator
        | Mode::Immediate
        | Mode::Relative
        | Mode::RelativeLong
        | Mode::AbsInd
        | Mode::AbsXInd
        | Mode::AbsIndLong
        | Mode::Banks => Place::linear(instr.operand),
    }
}

fn indexed<B: Bus>(cpu: &Cpu, bus: &mut B, instr: &Instr, base: u16, index: u16) -> Place {
    let crosses = high_byte(base) != high_byte(base.wrapping_add(index));
    if instr.crossing && (!cpu.has(flag::X) || crosses) {
        bus.idle(1);
    }
    cpu.data(base, index)
}
