//! Compiled code against the interpreter, with programs that mean nothing, and some that mean harm.

use super::{Code, PAGE, Sa1};
use crate::cart::Cart;
use crate::chips::Chip;
use crate::chips::compiled::ChipCode;
use crate::decode::flag;
use crate::interp::Cpu;
use crate::parallel;
use crate::recomp::backend::Backend;
use crate::state::{Field, State};

const ROM: usize = 0x8_0000;
const HEADER: usize = 0x7fc0;

struct Noise(u32);

impl Noise {
    fn byte(&mut self) -> u8 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0.to_be_bytes()[0]
    }

    fn word(&mut self) -> u16 {
        u16::from_be_bytes([self.byte(), self.byte()])
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[usize::from(self.byte()) % all.len()]
    }

    /// An address in bank 0 where the chip has something.
    fn place(&mut self) -> u16 {
        let offset = self.word();
        match self.byte() % 8 {
            0 | 1 => offset & 0x7ff,
            2 | 3 => 0x3000 | offset & 0x7ff,
            4 | 5 => 0x6000 | offset & 0x1fff,
            6 => 0x2200 | offset & 0x5f,
            _ => 0x2300 | offset & 0x0f,
        }
    }

    /// One instruction, as bytes.
    fn instruction(&mut self) -> Vec<u8> {
        let [low, high] = self.place().to_le_bytes();
        match self.byte() % 8 {
            // LDA, STA, ADC, CMP, ORA, INC, STZ, BIT, LDX, STX, STY, and with X and Y
            0..=2 => {
                const ABSOLUTE: [u8; 14] = [
                    0xad, 0x8d, 0x6d, 0xcd, 0x0d, 0xee, 0x9c, 0x2c, 0xae, 0x8e, 0x8c, 0xbd, 0x9d,
                    0x99,
                ];
                vec![self.one_of(&ABSOLUTE), low, high]
            }
            // LDA and STA with a whole address, plain and with X
            3 => {
                let bank = self.one_of(&[0x00, 0x40, 0x41, 0x4f, 0x60, 0x68, 0x80, 0xc1]);
                let operation = self.one_of(&[0xaf, 0x8f, 0xbf, 0x9f]);
                vec![operation, self.byte(), self.byte(), bank]
            }
            // The whole range, but not what stops the CPU or hands it to a vector, nor XCE.
            _ => match self.byte() {
                0x00 | 0x02 | 0xcb | 0xdb | 0xfb => vec![0xea],
                byte => vec![byte],
            },
        }
    }
}

/// A cartridge with 32 KB of battery memory and a program that fills the ROM, behind this one.
fn cartridge(seed: u32, first: &[u8]) -> Cart {
    let mut noise = Noise(seed);
    let mut rom = first.to_vec();
    while rom.len() < ROM {
        rom.extend(noise.instruction());
    }
    rom.truncate(ROM);
    // Nothing that looks like the header of another board.
    rom[0xff00..0x1_0000].fill(0);
    rom[HEADER..HEADER + 0x15].fill(b' ');
    rom[HEADER + 0x15..HEADER + 0x20]
        .copy_from_slice(&[0x23, 0x35, 9, 5, 1, 0x33, 0, 0xff, 0xff, 0, 0]);
    // The vectors lead into the ROM.
    rom[HEADER + 0x20..HEADER + 0x40].fill(0x90);
    Cart::new(&rom).unwrap()
}

fn chip(cart: &mut Cart) -> &mut Sa1 {
    let Chip::Sa1(chip) = &mut cart.chip else {
        panic!("the header says that there is one");
    };
    chip
}

/// Starts the chip somewhere.
fn start(cart: &mut Cart, mut noise: Noise) {
    let [bank, first] = [noise.byte() & 0x0f, noise.byte()];
    let banks = [0x00, 0x00, 0x80, 0x40, 0x60, 0xc0];
    let cpu = Cpu {
        a: noise.word(),
        x: noise.word(),
        y: noise.word(),
        s: noise.one_of(&[0x0700, 0x3700, 0x3000, 0x6100, 0x2400]) | u16::from(first),
        d: noise.one_of(&[0x0000, 0x3000, 0x3100, 0x6000, 0x37f0, 0x2200]),
        pc: noise.word() | 0x8000,
        pb: noise.one_of(&[0x00, 0x80, 0xc0]) | bank,
        db: noise.one_of(&banks),
        p: noise.byte(),
        e: false,
        waiting: false,
        stopped: false,
    };
    // The upper halves are 0 while the X flag is set.
    let mask = if cpu.has(flag::X) { 0xff } else { 0xffff };
    let (x, y) = (cpu.x & mask, cpu.y & mask);
    let cpu = Cpu { x, y, ..cpu };
    let registers: [u8; 0x60] = std::array::from_fn(|_| noise.byte());
    let is_usual = noise.byte() & 7 != 0;
    let chip = chip(cart);
    (chip.cpu, chip.waiting_loop, chip.parts.acted) = (cpu, None, true);
    let parts = &mut chip.parts;
    parts.registers.copy_from_slice(&registers);
    // It runs, its vectors are in the ROM, and the ROM and its memory are as always.
    parts.registers[0] = 0;
    parts.registers[0x06] |= 0x80;
    parts.registers[0x08] |= 0x80;
    parts.registers[0x20..0x24].copy_from_slice(&[0, 1, 2, 3]);
    // The timer counts dots, so that it matches in every line, or nothing.
    parts.registers[0x10] = if first & 1 == 0 { 0x01 } else { 0 };
    parts.registers[0x13] = 0;
    if is_usual {
        parts.registers[0x2a] = 0xff;
    }
    (parts.flags, parts.nmi, parts.is_mapped) = (0, false, false);
    let settings = parts.timer_settings();
    parts.timer.restart(parts.now, settings);
}

fn state(cart: &mut Cart) -> Vec<u8> {
    let mut measure = State::measure();
    cart.chip.transfer(&mut measure);
    let mut bytes = vec![0; measure.size()];
    cart.chip.transfer(&mut State::save(&mut bytes));
    bytes
}

/// Lets the fast chip go on by itself, and checks that the main CPU would not have seen any change until the
/// time that it gives. Gives whether it went anywhere.
fn run_ahead(plain: &mut Cart, fast: &mut Cart, time: u64, watched: [(u32, u8); 2]) -> bool {
    let before = chip(fast).parts.now;
    let is_same = |cart: &mut Cart| {
        let memory = chip(cart).parts.space.wram();
        watched
            .iter()
            .all(|&(address, value)| memory[address as usize & 0x7ff] == value)
    };
    let same_until = fast.run_sa1_ahead(time, watched);
    assert_eq!(same_until.is_some(), is_same(plain));
    let same_until = same_until.unwrap_or_default();
    assert!(same_until < time.max(before + 1));
    if same_until > before {
        plain.catch_up_chip(same_until);
        assert_eq!(chip(plain).parts.now, same_until);
        assert!(is_same(plain));
        // The next look comes soon.
        let [plain, fast] = [plain, fast].map(|cart| {
            cart.catch_up_chip(time.min(same_until + 1));
            let chip = chip(cart);
            (chip.parts.now, chip.cpu.clone())
        });
        assert_eq!(plain, fast);
    }
    same_until > before
}

/// A byte to watch in the memory of the chip. Often something that the program changes.
fn pick(cart: &mut Cart, noise: &mut Noise, changes: &[u16]) -> (u32, u8) {
    let address = if changes.is_empty() {
        noise.word() & 0x7ff
    } else {
        changes[usize::from(noise.word()) % changes.len()]
    };
    let address = 0x3000 | u32::from(address);
    (address, cart.read_chip(address, 0))
}

fn changed(before: &[u8], after: &[u8]) -> Vec<u16> {
    let bytes = (0..).zip(before.iter().zip(after));
    let changes = bytes.filter(|(_, (before, after))| before != after);
    changes.map(|(place, _)| place).collect()
}

fn assert_same(plain: &mut Cart, fast: &mut Cart, place: &str) {
    let states = [&mut *plain, &mut *fast].map(state);
    let differ: Vec<usize> = (0..states[0].len())
        .filter(|&at| states[0][at] != states[1][at])
        .collect();
    let shown = states.map(|state| format!("{:02x?}", &state[..72]));
    assert!(
        differ.is_empty(),
        "{place}: {differ:?}\n{}",
        shown.join("\n")
    );
    assert!(plain.sram.bytes() == fast.sram.bytes(), "{place}: the RAM");
}

/// Gives how many instructions the interpreter ran in the plain chip, and in the fast one.
fn compare(backend: &Backend, seed: u32) -> [u64; 3] {
    let (mut plain, mut fast) = (cartridge(seed, &[]), cartridge(seed, &[]));
    assert!(plain.sram.len() > 0x7000 && plain.sram.len() > PAGE);
    chip(&mut fast).code = Some(Box::new(Code::new().unwrap()));
    let mut noise = Noise(seed);
    let mut time = 0;
    let mut ahead = 0;
    let mut changes: Vec<u16> = Vec::new();
    for round in 0..96 {
        // The same start again and again, so that there is code for it.
        let first = seed ^ (round / 8) << 8;
        let writes: Vec<(u32, u8)> = (0..4)
            .map(|_| (u32::from(noise.place()), noise.byte()))
            .collect();
        let lengths: [u64; 5] = std::array::from_fn(|_| 20 + 8 * u64::from(noise.byte()));
        let mut watched = [(); 2].map(|()| pick(&mut plain, &mut noise, &changes));
        let before = chip(&mut plain).parts.space.wram().to_vec();
        for cart in [&mut plain, &mut fast] {
            start(cart, Noise(first));
        }
        let mut now = time;
        for (index, length) in lengths.into_iter().enumerate() {
            now += length;
            ahead += u64::from(run_ahead(&mut plain, &mut fast, now, watched));
            for cart in [&mut plain, &mut fast] {
                cart.catch_up_chip(now);
                // The main CPU sees only one of the bytes, so the other one may have changed before.
                let (address, value) = &mut watched[index % 2];
                *value = cart.read_chip(*address, 0);
                // The main CPU writes something, which may interrupt this one.
                if let Some(&(address, value)) = writes.get(index) {
                    let value = if address == 0x2200 {
                        value & 0x9f
                    } else {
                        value
                    };
                    cart.write_chip(address, value);
                }
            }
        }
        time += lengths.iter().sum::<u64>();
        changes = changed(&before, chip(&mut plain).parts.space.wram());
        assert_same(
            &mut plain,
            &mut fast,
            &format!("seed {seed}, round {round}"),
        );
        let code = chip(&mut fast).code.as_mut().unwrap();
        let misses = code.take_misses().into_iter();
        let pieces: Vec<_> = misses.map(|miss| backend.translate(&plain, miss)).collect();
        code.add(&pieces).unwrap();
    }
    let [plain, fast] = [&mut plain, &mut fast].map(|cart| chip(cart).interpreted);
    [plain, fast, ahead]
}

#[test]
fn compiled_code_does_the_same_as_the_interpreter_whatever_the_program() {
    let backend = Backend::new().unwrap();
    // The last one calls through a table on its stack.
    let seeds: Vec<u32> = (1..=15).chain([243]).collect();
    let counts = parallel::map(&seeds, |&seed| compare(&backend, seed));
    let [all, left, ahead] =
        [0, 1, 2].map(|which| counts.iter().map(|count| count[which]).sum::<u64>());
    assert!(ahead > 500, "only {ahead} of 7680 times");
    assert!(left < all * 2 / 3, "{left} of {all} ran in the interpreter");
}

/// Runs a program at `$00:8000` in both ways, with an interrupt handler at `$00:8080`.
fn run_program(program: &[u8]) {
    let backend = Backend::new().unwrap();
    let mut rom = program.to_vec();
    rom.resize(0x80, 0xea);
    // INC $14, LDA #$40, STA $220B, RTI
    rom.extend([0xe6, 0x14, 0xa9, 0x40, 0x8d, 0x0b, 0x22, 0x40]);
    let mut carts = [cartridge(1, &rom), cartridge(1, &rom)];
    chip(&mut carts[1]).code = Some(Box::new(Code::new().unwrap()));
    for cart in &mut carts {
        // The memory inside the chip is free, the interrupt handler, and where to begin.
        for (register, value) in [
            (0x2229, 0xff),
            (0x2207, 0x80),
            (0x2208, 0x80),
            (0x2203, 0x00),
            (0x2204, 0x80),
            (0x2200, 0x00),
        ] {
            cart.write_chip(register, value);
        }
    }
    for round in 1..200 {
        let [plain, fast] = &mut carts;
        for cart in [&mut *plain, &mut *fast] {
            cart.catch_up_chip(round * 1000);
        }
        assert_eq!(chip(plain).cpu, chip(fast).cpu, "round {round}");
        assert!(state(plain) == state(fast), "round {round}");
        let code = chip(fast).code.as_mut().unwrap();
        let misses = code.take_misses().into_iter();
        let pieces: Vec<_> = misses.map(|miss| backend.translate(plain, miss)).collect();
        code.add(&pieces).unwrap();
    }
    let [all, left] = carts.each_mut().map(|cart| chip(cart).interpreted);
    assert!(left < all * 2 / 3, "{left} of {all} ran in the interpreter");
}

/// CLC, XCE, SEP #$30, LDA #$FF, STA $222A.
const START: [u8; 9] = [0x18, 0xfb, 0xe2, 0x30, 0xa9, 0xff, 0x8d, 0x2a, 0x22];

#[test]
fn an_interrupt_comes_right_after_the_store_that_allows_it() {
    let program = [
        &START[..],
        // LDA #1, STA $2210: a match in every line. LDA #$40, CLI.
        &[0xa9, 0x01, 0x8d, 0x10, 0x22, 0xa9, 0x40, 0x58],
        // STA $220A, INC $10, INC $12, STZ $220A, INC $16, BRA to the start of this line
        &[
            0x8d, 0x0a, 0x22, 0xe6, 0x10, 0xe6, 0x12, 0x9c, 0x0a, 0x22, 0xe6, 0x16, 0x80, 0xf2,
        ],
    ];
    run_program(&program.concat());
}

#[test]
fn memory_is_protected_right_after_the_store_that_says_so() {
    let program = [
        &START[..],
        // LDA #$7F, STA $222A, INC $3720, LDA #$FF, STA $222A, INC $3721, BRA to the start
        &[0xa9, 0x7f, 0x8d, 0x2a, 0x22, 0xee, 0x20, 0x37],
        &[0xa9, 0xff, 0x8d, 0x2a, 0x22, 0xee, 0x21, 0x37, 0x80, 0xee],
    ];
    run_program(&program.concat());
}

#[test]
fn a_loop_does_not_wait_when_its_compiled_part_changes_something() {
    let program = [
        &START[..],
        // LDA #0, SED. Then INC $10, BRA to the next, CLC, ADC #0, which only the interpreter does, BRA.
        &[0xa9, 0x00, 0xf8],
        &[0xe6, 0x10, 0x80, 0x00, 0x18, 0x69, 0x00, 0x80, 0xf7],
    ];
    run_program(&program.concat());
}
