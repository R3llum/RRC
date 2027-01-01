//! Runs one 65816 instruction. The reference for all behavior of the CPU.
//!
//! Each instruction has two steps: work out the address (`address`), then do the operation.
//! Internal cycles are spent before the memory accesses, not between them.
//!
//! Follows ares, `ares/component/processor/wdc65816/` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod address;
mod alu;
mod control;
mod stack;

use crate::bits::{high_byte, long, low_byte, word};
use crate::bus::Bus;
use crate::decode::{Implied, Instr, Mode, Modify, Op, Read, Write, decode, flag};
use crate::state::{Field, State};
use address::Place;
pub use control::interrupt;

/// The registers of a 65816.
#[derive(Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Cpu {
    pub a: u16,
    /// The upper half is 0 while the X flag is set. So is that of `y`.
    pub x: u16,
    pub y: u16,
    pub s: u16,
    pub d: u16,
    pub pc: u16,
    /// Program bank.
    pub pb: u8,
    /// Data bank.
    pub db: u8,
    /// Status: the bits in [`flag`].
    pub p: u8,
    /// Emulation mode.
    pub e: bool,
    /// Stopped by `WAI` until an interrupt.
    pub waiting: bool,
    /// Stopped by `STP` until a reset.
    pub stopped: bool,
}

impl Default for Cpu {
    /// The state after a reset, before the reset vector is read.
    fn default() -> Self {
        Self {
            a: 0,
            x: 0,
            y: 0,
            s: 0x01ff,
            d: 0,
            pc: 0,
            pb: 0,
            db: 0,
            p: flag::M | flag::X | flag::I,
            e: true,
            waiting: false,
            stopped: false,
        }
    }
}

impl Cpu {
    #[must_use]
    pub const fn has(&self, flag: u8) -> bool {
        self.p & flag != 0
    }

    fn put(&mut self, flag: u8, on: bool) {
        self.p = if on { self.p | flag } else { self.p & !flag };
    }

    /// Changes the whole status, and what follows from it.
    fn set_status(&mut self, status: u8) {
        self.p = if self.e {
            status | flag::M | flag::X
        } else {
            status
        };
        if self.has(flag::X) {
            self.x &= 0xff;
            self.y &= 0xff;
        }
    }
}

/// Runs the instruction at `pb:pc` and returns it.
#[inline]
pub fn step<B: Bus>(cpu: &mut Cpu, bus: &mut B) -> Instr {
    let bank = cpu.pb;
    let mut next = cpu.pc;
    let mut fetch = || {
        let byte = bus.read(long(bank, next));
        next = next.wrapping_add(1);
        byte
    };
    let instr = decode(fetch(), cpu.p, fetch);
    cpu.pc = next;
    if instr.idle > 0 {
        bus.idle(instr.idle);
    }
    match instr.op {
        Op::Read(op) => read(cpu, bus, &instr, op),
        Op::Write(op) => write(cpu, bus, &instr, op),
        Op::Modify(op) => modify(cpu, bus, &instr, op),
        Op::Branch(condition) => control::branch(cpu, bus, &instr, condition),
        Op::Implied(op) => implied(cpu, &instr, op),
        Op::Push(op) => stack::push(cpu, bus, &instr, op),
        Op::Pull(op) => stack::pull(cpu, bus, &instr, op),
        Op::Jump(op) => control::jump(cpu, bus, &instr, op),
        Op::Long(op) => control::long_running(cpu, bus, &instr, op),
    }
    instr
}

fn load<B: Bus>(bus: &mut B, place: Place, wide: bool) -> u16 {
    let low = bus.read(place.low);
    let high = if wide { bus.read(place.high) } else { 0 };
    word(low, high)
}

fn read<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Read) {
    let wide = instr.wide;
    let value = if instr.mode == Mode::Immediate {
        instr.word()
    } else {
        let place = address::resolve(cpu, bus, instr);
        load(bus, place, wide)
    };
    match op {
        Read::Ora => cpu.set_a(cpu.a_of(wide) | value, wide),
        Read::And => cpu.set_a(cpu.a_of(wide) & value, wide),
        Read::Eor => cpu.set_a(cpu.a_of(wide) ^ value, wide),
        Read::Adc => cpu.add(value, wide),
        Read::Sbc => cpu.subtract(value, wide),
        Read::Cmp => cpu.compare(cpu.a_of(wide), value, wide),
        Read::Cpx => cpu.compare(cpu.x, value, wide),
        Read::Cpy => cpu.compare(cpu.y, value, wide),
        Read::Bit => cpu.test_bits(value, wide, instr.mode == Mode::Immediate),
        Read::Lda => cpu.set_a(value, wide),
        Read::Ldx => cpu.set_x(value, wide),
        Read::Ldy => cpu.set_y(value, wide),
    }
}

fn write<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Write) {
    let value = match op {
        Write::Sta => cpu.a,
        Write::Stx => cpu.x,
        Write::Sty => cpu.y,
        Write::Stz => 0,
    };
    let place = address::resolve(cpu, bus, instr);
    bus.write(place.low, low_byte(value));
    if instr.wide {
        bus.write(place.high, high_byte(value));
    }
}

fn modify<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Modify) {
    let wide = instr.wide;
    if instr.mode == Mode::Accumulator {
        let value = cpu.modified(op, cpu.a_of(wide), wide);
        cpu.set_a(value, wide);
        return;
    }
    let place = address::resolve(cpu, bus, instr);
    let value = load(bus, place, wide);
    let value = cpu.modified(op, value, wide);
    if wide {
        bus.write(place.high, high_byte(value));
    }
    bus.write(place.low, low_byte(value));
}

fn implied(cpu: &mut Cpu, instr: &Instr, op: Implied) {
    let wide = instr.wide;
    match op {
        Implied::Tax => cpu.set_x(cpu.a, wide),
        Implied::Tay => cpu.set_y(cpu.a, wide),
        Implied::Tsx => cpu.set_x(cpu.s, wide),
        Implied::Txy => cpu.set_y(cpu.x, wide),
        Implied::Tyx => cpu.set_x(cpu.y, wide),
        Implied::Txa => cpu.set_a(cpu.x, wide),
        Implied::Tya => cpu.set_a(cpu.y, wide),
        Implied::Txs => cpu.set_s(cpu.x),
        Implied::Tcs => cpu.set_s(cpu.a),
        Implied::Tsc => cpu.set_a(cpu.s, true),
        Implied::Tdc => cpu.set_a(cpu.d, true),
        Implied::Tcd => cpu.set_d(cpu.a),
        Implied::Inx => cpu.set_x(cpu.x.wrapping_add(1), wide),
        Implied::Iny => cpu.set_y(cpu.y.wrapping_add(1), wide),
        Implied::Dex => cpu.set_x(cpu.x.wrapping_sub(1), wide),
        Implied::Dey => cpu.set_y(cpu.y.wrapping_sub(1), wide),
        Implied::Xba => cpu.swap_a(),
        Implied::Xce => cpu.swap_mode(),
        Implied::Set(flag) => cpu.put(flag, true),
        Implied::Clear(flag) => cpu.put(flag, false),
        Implied::Rep => cpu.set_status(cpu.p & !low_byte(instr.word())),
        Implied::Sep => cpu.set_status(cpu.p | low_byte(instr.word())),
        Implied::Nop => {}
    }
}

impl Field for Cpu {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.a,
            &mut self.x,
            &mut self.y,
            &mut self.s,
            &mut self.d,
            &mut self.pc,
            &mut self.pb,
            &mut self.db,
            &mut self.p,
            &mut self.e,
            &mut self.waiting,
            &mut self.stopped,
        ]);
    }
}
