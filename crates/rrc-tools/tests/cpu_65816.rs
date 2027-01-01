//! The SingleStepTests of the 65816: registers, memory and the number of cycles.
//!
//! One kind of case is skipped, see `is_wrong_about_the_pointer`. `WAI` and `STP` never end by themselves, so the recording stops them after
//! three cycles and adds an entry with no bus activity, which is not counted here.

use rrc_core::bus::Bus;
use rrc_core::interp::{Cpu, step};
use rrc_tools::single_step::{Case, Memory, run_folder};
use serde::Deserialize;
use std::path::Path;

/// Cases for which `is_wrong_about_the_pointer` is true.
const SKIPPED: usize = 264;

/// 16 MB of plain memory that counts cycles.
struct Flat {
    bytes: Vec<u8>,
    written: Vec<usize>,
    cycles: usize,
}

impl Bus for Flat {
    fn read(&mut self, address: u32) -> u8 {
        self.cycles += 1;
        self.bytes[address as usize]
    }

    fn write(&mut self, address: u32, value: u8) {
        self.cycles += 1;
        self.bytes[address as usize] = value;
        self.written.push(address as usize);
    }

    fn idle(&mut self, cycles: u8) {
        self.cycles += usize::from(cycles);
    }
}

#[derive(Deserialize)]
struct State {
    pc: u16,
    s: u16,
    p: u8,
    a: u16,
    x: u16,
    y: u16,
    dbr: u8,
    d: u16,
    pbr: u8,
    e: u8,
    ram: Memory,
}

impl State {
    fn registers(&self) -> Cpu {
        let e = self.e == 1;
        Cpu {
            a: self.a,
            x: self.x,
            y: self.y,
            // Some recordings start emulation mode with a stack that the hardware cannot have.
            s: if e { 0x0100 | self.s & 0xff } else { self.s },
            d: self.d,
            pc: self.pc,
            pb: self.pbr,
            db: self.dbr,
            p: self.p,
            e,
            waiting: false,
            stopped: false,
        }
    }
}

/// In emulation mode with an unaligned direct page, the pointer of `(dp,X)` wraps in its page:
/// after xxFF comes xx00. The recordings read the next page instead. gilyon's `cputest`, which was
/// checked on a console, shows the wrap (see "undocumented behavior" in its README), and so does ares.
fn is_wrong_about_the_pointer(test: &Case<State>) -> bool {
    const INDEXED_POINTER: u8 = 0x01;
    let start = &test.initial;
    let opcode = test.cycles[0].1;
    let pointer = test.cycles.get(4).and_then(|cycle| cycle.0);
    start.e == 1
        && start.d & 0xff != 0
        && opcode.is_some_and(|opcode| opcode & 0x1f == INDEXED_POINTER)
        && pointer.is_some_and(|address| address & 0xff == 0xff)
}

fn run_case(test: &Case<State>, bus: &mut Flat) -> Result<(), String> {
    let mut cpu = test.initial.registers();
    let expected = test.after.registers();
    let (before, after) = (&test.initial.ram, &test.after.ram);
    let cycles = test
        .cycles
        .iter()
        .filter(|cycle| cycle.2 != "--------")
        .count();
    for &(address, value) in before {
        bus.bytes[address] = value;
    }
    bus.cycles = 0;
    // Block moves are recorded until the last byte. Everything else is one instruction.
    while bus.cycles < cycles {
        step(&mut cpu, bus);
    }
    (cpu.waiting, cpu.stopped) = (false, false);
    let wrong = after
        .iter()
        .find(|&&(address, value)| bus.bytes[address] != value);
    let stray = bus
        .written
        .iter()
        .find(|&&at| !after.iter().any(|&(address, _)| address == at));
    let result = if cpu != expected {
        Err(format!("got {cpu:x?}, not {expected:x?}"))
    } else if bus.cycles != cycles {
        Err(format!("took {} cycles, not {cycles}", bus.cycles))
    } else if let Some((address, value)) = wrong {
        Err(format!(
            "{address:06x} holds {:02x}, not {value:02x}",
            bus.bytes[*address]
        ))
    } else if let Some(address) = stray {
        Err(format!("wrote to {address:06x}"))
    } else {
        Ok(())
    };
    let touched = before
        .iter()
        .map(|pair| pair.0)
        .chain(bus.written.drain(..));
    for address in touched {
        bus.bytes[address] = 0;
    }
    result
}

#[test]
fn every_case_of_the_65816_passes() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ref/tests-65816/v1");
    let (cases, failures) = run_folder::<State>(&folder, |tests| {
        let mut bus = Flat {
            bytes: vec![0; 1 << 24],
            written: Vec::new(),
            cycles: 0,
        };
        let sound: Vec<_> = tests
            .iter()
            .filter(|test| !is_wrong_about_the_pointer(test))
            .collect();
        let failed: Vec<String> = sound
            .iter()
            .filter_map(|test| {
                Some(format!(
                    "{}: {}",
                    test.name,
                    run_case(test, &mut bus).err()?
                ))
            })
            .collect();
        match failed.first() {
            None => Ok(sound.len()),
            Some(first) => Err(format!(
                "{} of {} failed. {first}",
                failed.len(),
                tests.len()
            )),
        }
    })
    .unwrap();
    assert!(
        failures.is_empty(),
        "{} files failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(
        cases,
        254 * 20_000 + 2 * 200 - SKIPPED,
        "every other case must run"
    );
}
