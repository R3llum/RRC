//! Pushing and pulling.
//!
//! In emulation mode the stack stays in page 1. The instructions that the 6502 did not have
//! leave the page while they run, and only then does the pointer return to it.

use super::address::{self, Place, read_word};
use super::{Cpu, alu};
use crate::bits::{high_byte, low_byte, word};
use crate::bus::Bus;
use crate::decode::{Instr, Pull, Push};

/// Moves the pointer inside page 1 in emulation mode.
pub fn push_byte<B: Bus>(cpu: &mut Cpu, bus: &mut B, value: u8) {
    bus.write(u32::from(cpu.s), value);
    cpu.set_s(cpu.s.wrapping_sub(1));
}

pub fn pull_byte<B: Bus>(cpu: &mut Cpu, bus: &mut B) -> u8 {
    cpu.set_s(cpu.s.wrapping_add(1));
    bus.read(u32::from(cpu.s))
}

/// As `push_byte`, for a word.
pub fn push_word<B: Bus>(cpu: &mut Cpu, bus: &mut B, value: u16) {
    push_byte(cpu, bus, high_byte(value));
    push_byte(cpu, bus, low_byte(value));
}

pub fn pull_word<B: Bus>(cpu: &mut Cpu, bus: &mut B) -> u16 {
    let low = pull_byte(cpu, bus);
    word(low, pull_byte(cpu, bus))
}

/// May leave page 1. The caller ends with `cpu.set_s(cpu.s)`.
pub fn push_free<B: Bus>(cpu: &mut Cpu, bus: &mut B, value: u8) {
    bus.write(u32::from(cpu.s), value);
    cpu.s = cpu.s.wrapping_sub(1);
}

pub fn pull_free<B: Bus>(cpu: &mut Cpu, bus: &mut B) -> u8 {
    cpu.s = cpu.s.wrapping_add(1);
    bus.read(u32::from(cpu.s))
}

pub fn push_free_word<B: Bus>(cpu: &mut Cpu, bus: &mut B, value: u16) {
    push_free(cpu, bus, high_byte(value));
    push_free(cpu, bus, low_byte(value));
}

pub fn pull_free_word<B: Bus>(cpu: &mut Cpu, bus: &mut B) -> u16 {
    let low = pull_free(cpu, bus);
    word(low, pull_free(cpu, bus))
}

fn push_sized<B: Bus>(cpu: &mut Cpu, bus: &mut B, value: u16, wide: bool) {
    if wide {
        push_word(cpu, bus, value);
    } else {
        push_byte(cpu, bus, low_byte(value));
    }
}

fn pull_sized<B: Bus>(cpu: &mut Cpu, bus: &mut B, wide: bool) -> u16 {
    if wide {
        pull_word(cpu, bus)
    } else {
        u16::from(pull_byte(cpu, bus))
    }
}

pub fn push<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Push) {
    let free = match op {
        Push::Pha => return push_sized(cpu, bus, cpu.a, instr.wide),
        Push::Phx => return push_sized(cpu, bus, cpu.x, instr.wide),
        Push::Phy => return push_sized(cpu, bus, cpu.y, instr.wide),
        Push::Php => return push_byte(cpu, bus, cpu.p),
        Push::Phb => return push_byte(cpu, bus, cpu.db),
        Push::Phk => return push_byte(cpu, bus, cpu.pb),
        Push::Phd => cpu.d,
        Push::Pea => instr.word(),
        Push::Pei => {
            address::spend_direct(cpu, bus);
            read_word(bus, Place::bank_zero(cpu.d.wrapping_add(instr.word())))
        }
        Push::Per => cpu.pc.wrapping_add(alu::branch_offset(instr.word(), true)),
    };
    push_free_word(cpu, bus, free);
    cpu.set_s(cpu.s);
}

pub fn pull<B: Bus>(cpu: &mut Cpu, bus: &mut B, instr: &Instr, op: Pull) {
    let wide = instr.wide;
    match op {
        Pull::Pla => {
            let value = pull_sized(cpu, bus, wide);
            cpu.set_a(value, wide);
        }
        Pull::Plx => {
            let value = pull_sized(cpu, bus, wide);
            cpu.set_x(value, wide);
        }
        Pull::Ply => {
            let value = pull_sized(cpu, bus, wide);
            cpu.set_y(value, wide);
        }
        Pull::Plp => {
            let value = pull_byte(cpu, bus);
            cpu.set_status(value);
        }
        Pull::Plb => {
            let value = pull_free(cpu, bus);
            cpu.set_db(value);
            cpu.set_s(cpu.s);
        }
        Pull::Pld => {
            let value = pull_free_word(cpu, bus);
            cpu.set_d(value);
            cpu.set_s(cpu.s);
        }
    }
}
