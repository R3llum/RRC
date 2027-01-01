//! The SingleStepTests of the SPC700: registers, memory and the number of cycles.
//!
//! `sleep` and `stop` never end by themselves. Their recordings stop after a few cycles, so only
//! the first cycles are compared.

use rrc_core::apu::spc::{Bus, Spc, step};
use rrc_tools::single_step::{Case, Memory, run_folder};
use serde::Deserialize;
use std::path::Path;

/// 64 KB of plain memory that counts cycles.
struct Flat {
    bytes: Vec<u8>,
    written: Vec<usize>,
    cycles: usize,
}

impl Bus for Flat {
    fn read(&mut self, address: u16) -> u8 {
        self.bytes[usize::from(address)]
    }

    fn write(&mut self, address: u16, value: u8) {
        self.bytes[usize::from(address)] = value;
        self.written.push(usize::from(address));
    }

    fn spend(&mut self, cycles: u8) {
        self.cycles += usize::from(cycles);
    }
}

#[derive(Deserialize)]
struct State {
    pc: u16,
    a: u8,
    x: u8,
    y: u8,
    sp: u8,
    psw: u8,
    ram: Memory,
}

impl State {
    fn registers(&self) -> Spc {
        Spc {
            pc: self.pc,
            a: self.a,
            x: self.x,
            y: self.y,
            s: self.sp,
            p: self.psw,
            halted: false,
        }
    }
}

fn run_case(test: &Case<State>, bus: &mut Flat) -> Result<(), String> {
    let mut spc = test.initial.registers();
    let expected = test.after.registers();
    let (before, after) = (&test.initial.ram, &test.after.ram);
    for &(address, value) in before {
        bus.bytes[address] = value;
    }
    bus.cycles = 0;
    step(&mut spc, bus);
    let endless = std::mem::take(&mut spc.halted);
    let wrong = after
        .iter()
        .find(|&&(address, value)| bus.bytes[address] != value);
    let stray = bus
        .written
        .iter()
        .find(|&&at| !after.iter().any(|&(address, _)| address == at));
    let cycles = test.cycles.len();
    let result = if spc != expected {
        Err(format!("got {spc:x?}, not {expected:x?}"))
    } else if bus.cycles != cycles && !(endless && bus.cycles < cycles) {
        Err(format!("took {} cycles, not {cycles}", bus.cycles))
    } else if let Some((address, value)) = wrong {
        Err(format!(
            "{address:04x} holds {:02x}, not {value:02x}",
            bus.bytes[*address]
        ))
    } else if let Some(address) = stray {
        Err(format!("wrote to {address:04x}"))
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
fn every_case_of_the_spc700_passes() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ref/tests-spc700/v1");
    let (cases, failures) = run_folder::<State>(&folder, |tests| {
        let mut bus = Flat {
            bytes: vec![0; 1 << 16],
            written: Vec::new(),
            cycles: 0,
        };
        let failed: Vec<String> = tests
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
            None => Ok(tests.len()),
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
    assert_eq!(cases, 256 * 1000, "every case must run");
}
