//! Everything that changes the program counter.

use super::Cpu;
use super::address::{Place, read_long, read_word};
use super::alu::branch_offset;
use super::stack::{
    pull_byte, pull_free, pull_free_word, pull_word, push_byte, push_free, push_free_word,
    push_word,
};
use crate::bits::{bank_byte, high_byte, long, low_word};
use crate::bus::Bus;
use crate::decode::{Condition, Instr, Jump, Long, Mode, flag};

/// The vector of `COP` and `BRK` for native and emulation mode.
const COP_VECTORS: [u16; 2] = [0xffe4, 0xfff4];
const BRK_VECTORS: [u16; 2] = [0xffe6, 0xfffe];

pub fn branch<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, condition: Condition) {
    let taken = match condition {
        Condition::Always => true,
        Condition::Set(flag) => cpu.has(flag),
        Condition::Clear(flag) => !cpu.has(flag),
    };
    if !taken {
        return;
    }
    let far = instr.mode == Mode::RelativeLong;
    let target = cpu.pc.wrapping_add(branch_offset(instr.word(), far));
    let crosses = cpu.e && !far && high_byte(cpu.pc) != high_byte(target);
    bus.idle(1 + u8::from(crosses));
    cpu.pc = target;
}

pub fn jump<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Jump) {
    // Calls push the address of their own last byte.
    let last = cpu.pc.wrapping_sub(1);
    match op {
        Jump::Jmp => cpu.pc = near_target(cpu, bus, instr),
        Jump::Jml => {
            let target = far_target(bus, instr);
            jump_far(cpu, target);
        }
        Jump::Jsr if instr.mode == Mode::AbsXInd => {
            push_free_word(cpu, bus, last);
            cpu.pc = near_target(cpu, bus, instr);
            cpu.set_s(cpu.s);
        }
        Jump::Jsr => {
            push_word(cpu, bus, last);
            cpu.pc = instr.word();
        }
        Jump::Jsl => {
            push_free(cpu, bus, cpu.pb);
            push_free_word(cpu, bus, last);
            jump_far(cpu, instr.operand);
            cpu.set_s(cpu.s);
        }
        Jump::Rts => cpu.pc = pull_word(cpu, bus).wrapping_add(1),
        Jump::Rtl => {
            cpu.pc = pull_free_word(cpu, bus).wrapping_add(1);
            cpu.pb = pull_free(cpu, bus);
            cpu.set_s(cpu.s);
        }
        Jump::Rti => return_from_interrupt(cpu, bus),
        Jump::Brk => enter(cpu, bus, BRK_VECTORS[usize::from(cpu.e)], cpu.p),
        Jump::Cop => enter(cpu, bus, COP_VECTORS[usize::from(cpu.e)], cpu.p),
    }
}

fn jump_far(cpu: &mut Cpu, target: u32) {
    cpu.pb = bank_byte(target);
    cpu.pc = low_word(target);
}

fn near_target<B: Bus>(cpu: &Cpu, bus: &mut B, instr: &Instr) -> u16 {
    let operand = instr.word();
    if instr.mode == Mode::AbsInd {
        return read_word(bus, Place::bank_zero(operand));
    }
    if instr.mode == Mode::AbsXInd {
        let pointer = operand.wrapping_add(cpu.x);
        let low = long(cpu.pb, pointer);
        return read_word(
            bus,
            Place {
                low,
                high: long(cpu.pb, pointer.wrapping_add(1)),
            },
        );
    }
    operand
}

fn far_target<B: Bus>(bus: &mut B, instr: &Instr) -> u32 {
    if instr.mode == Mode::AbsIndLong {
        read_long(bus, instr.word())
    } else {
        instr.operand
    }
}

fn return_from_interrupt<B: Bus>(cpu: &mut Cpu, bus: &mut B) {
    let status = pull_byte(cpu, bus);
    cpu.set_status(status);
    cpu.pc = pull_word(cpu, bus);
    if !cpu.e {
        cpu.pb = pull_byte(cpu, bus);
    }
}

/// Takes an interrupt from outside, through `vector`.
pub fn interrupt<B: Bus>(cpu: &mut Cpu, bus: &mut B, vector: u16) {
    // The processor reads the next opcode and drops it.
    bus.read(long(cpu.pb, cpu.pc));
    bus.idle(1);
    // Bit 4 tells an interrupt from a BRK in emulation mode.
    let status = if cpu.e { cpu.p & !flag::X } else { cpu.p };
    enter(cpu, bus, vector, status);
}

fn enter<B: Bus>(cpu: &mut Cpu, bus: &mut B, vector: u16, status: u8) {
    if !cpu.e {
        push_byte(cpu, bus, cpu.pb);
    }
    push_word(cpu, bus, cpu.pc);
    push_byte(cpu, bus, status);
    cpu.p = cpu.p & !flag::D | flag::I;
    cpu.pc = read_word(bus, Place::bank_zero(vector));
    cpu.pb = 0;
}

pub fn long_running<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Long) {
    match op {
        Long::Mvn => move_byte(cpu, bus, instr, 1),
        Long::Mvp => move_byte(cpu, bus, instr, 0xffff),
        Long::Wai => cpu.waiting = true,
        Long::Stp => cpu.stopped = true,
    }
}

/// Moves one byte, and stays on the instruction until the count in A runs out.
fn move_byte<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, step: u16) {
    let [to, from] = instr.word().to_le_bytes();
    cpu.db = to;
    let value = bus.read(long(from, cpu.x));
    bus.write(long(to, cpu.y), value);
    let mask = if instr.wide { 0xffff } else { 0x00ff };
    cpu.x = cpu.x.wrapping_add(step) & mask;
    cpu.y = cpu.y.wrapping_add(step) & mask;
    if cpu.a != 0 {
        cpu.pc = cpu.pc.wrapping_sub(3);
    }
    cpu.a = cpu.a.wrapping_sub(1);
}
