//! Compiled code must do exactly what the interpreter does. Section 11 of DESIGN.md.

use rrc_core::launch::{Effort, Progress, Saved, prepare};
use rrc_core::machine::Machine;
use rrc_core::options::{Options, SuperFxSpeed};
use rrc_core::parallel;
use rrc_core::player::Player;
use rrc_tools::lockstep::Lockstep;
use rrc_tools::options::Chosen;
use rrc_tools::picture::Picture;
use rrc_tools::roms::{find, project_path, start};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn check(roms: &[PathBuf], frames: u32) {
    check_with(roms, frames, Chosen::default());
}

fn check_with(roms: &[PathBuf], frames: u32, chosen: Chosen) {
    let failures: Vec<String> = parallel::map(roms, |rom| {
        let result = Lockstep::new(rom, 1, chosen).and_then(|mut lockstep| lockstep.run(frames));
        result.map_err(|message| format!("{}: {message}", rom.display()))
    })
    .into_iter()
    .filter_map(Result::err)
    .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn test_roms_run_the_same() {
    let mut roms = find(&project_path("ref/built"));
    assert!(!roms.is_empty(), "./setup.sh builds them");
    roms.extend(find(&project_path("ref/PeterLemon/CPUTest/CPU")));
    check(&roms, 100);
}

#[test]
fn picture_roms_run_the_same() {
    check(&find(&project_path("ref/PeterLemon/PPU")), 100);
}

#[test]
fn games_run_the_same() {
    check(&find(&project_path("roms")), 120);
}

#[test]
fn games_run_the_same_with_all_options() {
    let options = Options {
        reduce_slowdown: true,
        reduce_flicker: true,
        super_fx_speed: SuperFxSpeed::Faster,
    };
    let chosen = Chosen {
        options,
        draws_on_all_cores: true,
    };
    check_with(&find(&project_path("roms")), 120, chosen);
}

/// Runs a game with `Reduce flicker` off and on. Gives how many pictures differ, if nothing else does.
fn count_fuller_pictures(rom: &Path) -> Result<u32, String> {
    let bytes = std::fs::read(rom).map_err(|error| error.to_string())?;
    let mut machines = [Machine::new(&bytes)?, Machine::new(&bytes)?];
    machines[1].set_options(Options {
        reduce_flicker: true,
        ..Options::default()
    });
    let mut states = [0; 2].map(|_| vec![0; machines[0].state_size()]);
    for machine in &mut machines {
        machine.start_recompiler()?;
    }
    let mut player = Player::new(3);
    let mut count = 0;
    // The first line with too many sprites that somebody can see is in frame 1704 of Street Fighter Alpha 2.
    for frame in 0..1750 {
        let buttons = player.next_frame();
        for (machine, state) in machines.iter_mut().zip(&mut states) {
            machine.run_frame(buttons);
            machine.bus.apu.unit().memory.samples.clear();
            machine.compile_misses()?;
            machine.save_state(state);
        }
        if states[0] != states[1] {
            return Err(format!("{}, frame {frame}", rom.display()));
        }
        let [off, on] = machines
            .each_mut()
            .map(|machine| Picture::of(machine).hash());
        count += u32::from(off != on);
    }
    Ok(count)
}

#[test]
fn less_flicker_changes_only_the_picture() {
    let roms = find(&project_path("roms"));
    let counts = parallel::map(&roms, |rom| count_fuller_pictures(rom));
    println!("{counts:?}");
    let counts: Result<Vec<u32>, String> = counts.into_iter().collect();
    let sum = counts.map(|counts| counts.iter().sum::<u32>());
    assert!(
        roms.is_empty() || sum.as_ref().is_ok_and(|&sum| sum > 0),
        "{sum:?}"
    );
}

/// A game with this program. All interrupts go to `interrupt`.
fn lorom(code: &[u8], interrupt: &[u8]) -> Vec<u8> {
    let mut rom = vec![0; 0x8000];
    rom[..code.len()].copy_from_slice(code);
    rom[0x100..0x100 + interrupt.len()].copy_from_slice(interrupt);
    rom[0x7fc0..0x7fd5].fill(b' ');
    rom[0x7fd5..0x7fd8].copy_from_slice(&[0x20, 0, 5]);
    rom[0x7fdc..0x7fe0].copy_from_slice(&[0xff, 0xff, 0, 0]);
    rom[0x7fea..0x7ff0].copy_from_slice(&[0, 0x81, 0, 0, 0, 0x81]);
    rom[0x7ffc..0x7ffe].copy_from_slice(&[0, 0x80]);
    rom
}

/// The timer interrupts a loop that waits for vertical blank, while HDMA runs in the middle of its `LDA`.
#[test]
fn a_waiting_loop_takes_an_interrupt_once() {
    for time in (260..300).step_by(2) {
        let mut code = vec![0x78, 0x18, 0xfb, 0xe2, 0x30]; // SEI, CLC, XCE, SEP #$30
        // HDMA of channel 0 to $210D, with the table at $8200, and the timer in line 100.
        for (register, value) in [
            (0x4300, 0x03),
            (0x4301, 0x0d),
            (0x4302, 0x00),
            (0x4303, 0x82),
            (0x4304, 0x00),
            (0x420c, 0x01),
            (0x4207, u16::to_le_bytes(time)[0]),
            (0x4208, u16::to_le_bytes(time)[1]),
            (0x4209, 100),
            (0x420a, 0),
            (0x4200, 0x30),
        ] {
            let [low, high] = u16::to_le_bytes(register);
            code.extend([0xa9, value, 0x8d, low, high]); // LDA #value, STA register
        }
        code.push(0x58); // CLI
        code.extend([0xad, 0x10, 0x42, 0x10, 0xfb]); // LDA $4210, BPL to it
        code.extend([0x80, 0xf9]); // BRA to it
        // PHA, LDA $4211, INC $10, PLA, RTI
        let mut rom = lorom(&code, &[0x48, 0xad, 0x11, 0x42, 0xe6, 0x10, 0x68, 0x40]);
        // The bus holds $42 anyway, so the loop reads the same after HDMA.
        rom[0x200..0x400].fill(0x42);
        rom[0x200] = 0xff; // 127 lines with 4 bytes each
        let result = Lockstep::of(&rom, 1).and_then(|mut lockstep| lockstep.run(60));
        assert_eq!(result, Ok(()), "with the timer at {time}");
    }
}

/// `WAI` ends at once when an interrupt waits that the CPU does not take. In some passes of such a loop
/// it ends exactly when vertical blank begins, and the frame ends there, in the middle of the pass.
#[test]
fn a_frame_can_end_inside_a_waiting_loop() {
    const NOP: u8 = 0xea;
    for nops in 0..6 {
        let mut code = vec![0x78, 0x18, 0xfb, 0xe2, 0x30]; // SEI, CLC, XCE, SEP #$30
        // The timer of line 100, then $4200: NMI and that timer.
        code.extend([0xa9, 100, 0x8d, 0x09, 0x42, 0x9c, 0x0a, 0x42]);
        code.extend([0xa9, 0xa0, 0x8d, 0x00, 0x42]);
        code.push(0xcb); // WAI
        code.extend(std::iter::repeat_n(NOP, nops));
        code.extend([
            0x80,
            0u8.wrapping_sub(3)
                .wrapping_sub(u8::try_from(nops).unwrap()),
        ]); // BRA to WAI
        let rom = lorom(&code, &[0xe6, 0x10, 0x40]); // INC $10, RTI
        let result = Lockstep::of(&rom, 1).and_then(|mut lockstep| lockstep.run(200));
        assert_eq!(result, Ok(()), "with {nops} NOP");
    }
}

/// The begin of a program: HDMA of the channels in `hdma` to $210D, with four bytes each, and the timer in line
/// 100 or 224.
fn with_interrupts(dot: u8, hdma: u8) -> Vec<u8> {
    let mut program = vec![0x78, 0x18, 0xfb, 0xe2, 0x30]; // SEI, CLC, XCE, SEP #$30
    for channel in 0..8 {
        let first = 0x4300 | channel << 4;
        for pair in (first..).zip([0x03, 0x0d, 0x00, 0x82, 0x00]) {
            program.extend(stores(&[pair]));
        }
    }
    let line = if dot & 1 == 0 { 100 } else { 224 };
    program.extend(stores(&[
        (0x420c, hdma),
        (0x4207, dot),
        (0x4208, 0),
        (0x4209, line),
        (0x420a, 0),
        (0x4200, 0xb0),
    ]));
    program
}

/// A game with such a program, and the table for its HDMA.
fn lorom_with_table(program: &[u8], handler: &[u8]) -> Vec<u8> {
    let mut rom = lorom(&[0x4c, 0x00, 0x86], handler); // JMP $8600
    rom[0x600..0x600 + program.len()].copy_from_slice(program);
    rom[0x200] = 0xff; // 127 lines with 4 bytes each, then 97 more
    rom[0x200 + 1 + 127 * 4] = 0xe1;
    rom
}

/// The loop latches the position of the beam in each pass, and reads its line in two halves. The handler of an
/// interrupt sees all of that.
#[test]
fn an_interrupt_of_a_loop_that_waits_for_a_line_finds_the_right_position() {
    // PHA, CLC, twice LDA $213C, ADC $10, STA $10, twice LDA $213D, ADC $11, STA $11,
    // LDA $02,S (the flags), ADC $13, STA $13, LDA $4210, LDA $4211, PLA, RTI
    let handler = [
        0x48, 0x18, 0xad, 0x3c, 0x21, 0x65, 0x10, 0x85, 0x10, 0xad, 0x3c, 0x21, 0x65, 0x10, 0x85,
        0x10, 0xad, 0x3d, 0x21, 0x65, 0x11, 0x85, 0x11, 0xad, 0x3d, 0x21, 0x65, 0x11, 0x85, 0x11,
        0xa3, 0x02, 0x65, 0x13, 0x85, 0x13, 0xad, 0x10, 0x42, 0xad, 0x11, 0x42, 0x68, 0x40,
    ];
    // The same with only one LDA $213D: from then on the loop gets the halves in the wrong order.
    let mut odd = handler;
    odd[23..26].fill(0xea);
    let cases: Vec<(u8, u8, u8, &[u8])> = (0..48)
        .map(|step| {
            let handler = if step % 4 == 3 { &odd } else { &handler };
            (
                step * 5,
                [0, 1, 0xff][usize::from(step % 3)],
                if step % 8 < 4 { 37 } else { 0xff },
                handler.as_slice(),
            )
        })
        .collect();
    let failures = parallel::map(&cases, |&(dot, hdma, next, handler)| {
        let mut program = with_interrupts(dot, hdma);
        program.extend([0xa9, 200, 0x85, 0x12, 0x58]); // LDA #200, STA $12, CLI
        let start = program.len();
        // SEP #$20, LDA $2137, twice LDA $213D, XBA, then CMP $12, BNE to the start
        program.extend([0xe2, 0x20, 0xad, 0x37, 0x21, 0xad, 0x3d, 0x21, 0xeb]);
        program.extend([0xad, 0x3d, 0x21, 0xeb, 0xc5, 0x12, 0xd0, 0xef]);
        program.extend([0x18, 0xa5, 0x12, 0x69, next, 0x85, 0x12]); // CLC, LDA $12, ADC #next, STA $12
        branch_to(&mut program, start);
        let rom = lorom_with_table(&program, handler);
        let result = Lockstep::of(&rom, 1).and_then(|mut lockstep| lockstep.run(60));
        result.map_err(|error| format!("at {dot} with {hdma:x} and {next}: {error}"))
    });
    let failures: Vec<String> = failures.into_iter().filter_map(Result::err).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The loop only ends with the vertical blank, but the accumulator and the flags in it also show the end of each
/// line. The handler of an interrupt sees them.
#[test]
fn an_interrupt_of_a_loop_that_waits_for_vertical_blank_finds_the_right_registers() {
    let loops: [&[u8]; 6] = [
        &[0xad, 0x12, 0x42, 0x10, 0xfb],             // LDA $4212, BPL to it
        &[0x2c, 0x12, 0x42, 0x10, 0xfb],             // BIT $4212, BPL to it
        &[0x2c, 0x12, 0x42, 0xf0, 0xfb], // BIT $4212, BEQ to it. The accumulator is $80.
        &[0xad, 0x12, 0x42, 0x29, 0x80, 0xf0, 0xf9], // LDA $4212, AND #$80, BEQ to it
        &[0xa9, 0xc0, 0x2c, 0x12, 0x42, 0xf0, 0xfb], // LDA #$C0, BIT $4212, BEQ to the BIT
        &[0x2c, 0x12, 0x42, 0x30, 0xfb, 0x2c, 0x12, 0x42, 0x10, 0xfb], // Until it ends, and begins
    ];
    // CLC, ADC $10, STA $10, LDA $01,S (the flags), ADC $11, STA $11, LDA $4210, LDA $4211, LDA #$80, RTI
    let handler = [
        0x18, 0x65, 0x10, 0x85, 0x10, 0xa3, 0x01, 0x65, 0x11, 0x85, 0x11, 0xad, 0x10, 0x42, 0xad,
        0x11, 0x42, 0xa9, 0x80, 0x40,
    ];
    let cases: Vec<(&[u8], u8, u8)> = loops
        .iter()
        .flat_map(|&code| {
            (0..24).map(move |step| (code, step * 11, [0, 1, 0xff][usize::from(step % 3)]))
        })
        .collect();
    let failures = parallel::map(&cases, |&(code, dot, hdma)| {
        let mut program = with_interrupts(dot, hdma);
        program.extend([0xa9, 0x80, 0x58]); // LDA #$80, CLI
        let start = program.len();
        program.extend(code);
        program.extend([0x64, 0x12, 0xa9, 0x80]); // STZ $12, LDA #$80
        branch_to(&mut program, start);
        let rom = lorom_with_table(&program, &handler);
        let result = Lockstep::of(&rom, 1).and_then(|mut lockstep| lockstep.run(60));
        result.map_err(|error| format!("{code:02x?} at {dot} with {hdma:x}: {error}"))
    });
    let failures: Vec<String> = failures.into_iter().filter_map(Result::err).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `LDA #value`, `STA register` for each pair.
fn stores(pairs: &[(u16, u8)]) -> Vec<u8> {
    let store = |&(register, value): &(u16, u8)| {
        let [low, high] = register.to_le_bytes();
        [0xa9, value, 0x8d, low, high]
    };
    pairs.iter().flat_map(store).collect()
}

/// `BRA` back to a place in the same code.
fn branch_to(code: &mut Vec<u8>, place: usize) {
    code.push(0x80);
    let length = u8::try_from(code.len() + 1 - place).unwrap_or_default();
    code.push(length.wrapping_neg());
}

/// The main CPU asks an SA-1 for something and waits for the answer. It comes later each time, so also right
/// between two looks of the main CPU, after which the SA-1 waits too.
#[test]
fn two_cpus_that_wait_for_each_other_run_the_same() {
    let mut main = vec![0x78, 0x18, 0xfb, 0xe2, 0x30]; // SEI, CLC, XCE, SEP #$30
    main.extend(stores(&[
        (0x2229, 0xff), // The main CPU may write to the memory of the chip,
        (0x2226, 0x80), // and to the battery memory.
        (0x2201, 0x80), // The chip may interrupt.
        (0x2203, 0x00),
        (0x2204, 0x81),
        (0x2200, 0x00), // It starts at $8100.
    ]));
    let ask = main.len();
    main.extend([0xad, 0x01, 0x30]); // LDA $3001
    main.extend([0xea; 8]); // Time for the chip to answer and wait.
    main.extend([0xcd, 0x04, 0x30, 0xf0, 0xf0]); // CMP $3004, which is 0, BEQ to the LDA
    main.extend([0xad, 0x05, 0x30, 0x45, 0x10, 0x85, 0x10]); // LDA $3005, EOR $10, STA $10
    main.extend([0x9c, 0x01, 0x30, 0xa9, 0x01, 0x8d, 0x00, 0x30]); // STZ $3001, LDA #1, STA $3000
    branch_to(&mut main, ask);

    let mut chip = vec![0x18, 0xfb, 0xe2, 0x30]; // CLC, XCE, SEP #$30
    chip.extend(stores(&[
        (0x222a, 0xff),
        (0x2227, 0x80),
        (0x2225, 0x01), // $6000 is the second part of the battery memory.
        (0x0001, 1),
        (0x2250, 0),
    ]));
    let wait = chip.len();
    chip.extend([0xa5, 0x00, 0xf0, 0xfc, 0x64, 0x00]); // LDA $00, BEQ to it, STZ $00
    chip.extend([0xe6, 0x02, 0xa6, 0x02, 0xca, 0xd0, 0xfd]); // INC $02, LDX $02, DEX, BNE to it
    // $2251 gets $02, $2253 gets 7, and $2254 starts the multiplication.
    chip.extend([0xa5, 0x02, 0x8d, 0x51, 0x22, 0x9c, 0x52, 0x22]);
    chip.extend([0xa9, 0x07, 0x8d, 0x53, 0x22, 0x9c, 0x54, 0x22]);
    chip.extend([0xad, 0x06, 0x23, 0x18, 0x6d, 0x34, 0x60]); // LDA $2306, CLC, ADC $6034
    chip.extend([0x8d, 0x34, 0x60, 0x20, 0x80, 0x81]); // STA $6034, JSR $8180
    chip.extend([0xa9, 0x01, 0x85, 0x01]); // LDA #1, STA $01
    branch_to(&mut chip, wait);

    let mut rom = lorom(&main, &chip);
    rom[0x180..0x186].copy_from_slice(&[0x48, 0x85, 0x05, 0x68, 0x60, 0]); // PHA, STA $05, PLA, RTS
    rom[0x7fd5..0x7fd9].copy_from_slice(&[0x23, 0x35, 5, 3]);
    let mut lockstep = Lockstep::of(&rom, 1).unwrap();
    assert_eq!(lockstep.run(200), Ok(()));
    assert!(
        lockstep.compiled_shares()[2] > 0.5,
        "the chip has compiled code"
    );
}

/// Writes programs that reach the same few places in many ways: at known and at changing addresses, with bytes and
/// words that overlap, over the ends of pages and banks, with the stack, and with DMA.
struct Programs {
    random: u32,
    /// The places of this program, besides the direct page.
    bases: [u16; 2],
}

impl Programs {
    fn below(&mut self, limit: usize) -> usize {
        let next = self.random.wrapping_mul(1_664_525);
        self.random = next.wrapping_add(1_013_904_223);
        (self.random >> 8) as usize % limit
    }

    fn pick<const N: usize>(&mut self, from: [u8; N]) -> u8 {
        from[self.below(N)]
    }

    fn direct(&mut self) -> u8 {
        self.pick([0x10, 0x11, 0x12, 0x13])
    }

    /// Near the end of a page, of a bank, or of the stack.
    fn absolute(&mut self) -> [u8; 2] {
        let near = [0, 1, 2, 3, 15][self.below(5)];
        (self.bases[self.below(2)] + near).to_le_bytes()
    }

    /// One instruction, or a few. `wide` is the size of the accumulator.
    fn step(&mut self, wide: &mut bool) -> Vec<u8> {
        match self.below(16) {
            // LDA, STA, ADC, EOR
            0..=2 => vec![self.pick([0xa5, 0x85, 0x65, 0x45]), self.direct()],
            3 | 4 => {
                let [low, high] = self.absolute();
                vec![self.pick([0xad, 0x8d, 0x6d, 0x4d]), low, high]
            }
            // The same with X, and with Y.
            5..=8 => {
                let [low, high] = self.absolute();
                let codes = [0xbd, 0x9d, 0x7d, 0x5d, 0xb9, 0x99, 0x79, 0x59];
                vec![self.pick(codes), low, high]
            }
            // LDA, STA `long,X`, where pages end that others do not go on behind.
            9 => {
                let near = self.pick([0, 1, 2, 15]);
                let [high, bank] = [[0x8f, 0], [0x1f, 0], [0xff, 0], [0xff, 0x7f]][self.below(4)];
                vec![self.pick([0xbf, 0x9f]), 0xf0 + near, high, bank]
            }
            // LDA, STA `[$20],Y`
            10 => vec![self.pick([0xb7, 0x97]), 0x20],
            // INC, DEC, TSB, STZ
            11 => vec![self.pick([0xe6, 0xc6, 0x04, 0x64]), self.direct()],
            // INX, DEX, INY, DEY
            12 => vec![self.pick([0xe8, 0xca, 0xc8, 0x88])],
            // PHA, PLA
            13 => vec![0x48, 0x68],
            14 => {
                *wide = !*wide;
                vec![if *wide { 0xc2 } else { 0xe2 }, 0x20]
            }
            _ if *wide => vec![0xa9, self.pick([0, 1, 0xff]), self.pick([0, 0x80])],
            _ if self.below(2) > 0 => vec![0xa9, self.pick([0, 1, 0xff])],
            // DMA of four bytes to $7E0010: LDA #value, STA long.
            _ => [(0x4305, 4), (0x2181, 0x10), (0x420b, 1)]
                .iter()
                .flat_map(|&(register, value)| {
                    let [low, high] = u16::to_le_bytes(register);
                    [0xa9, value, 0x8f, low, high, 0]
                })
                .collect(),
        }
    }

    fn program(&mut self) -> Vec<u8> {
        self.bases = self
            .bases
            .map(|_| [0x0010, 0x01fc, 0x1ff0, 0x2ff0, 0xffe8][self.below(5)]);
        let mut code = vec![0x78, 0x18, 0xfb, 0xe2, 0x20]; // SEI, CLC, XCE, SEP #$20
        let [high, bank] = [[0x2f, 0x7e], [0x1f, 0], [0xff, 0], [0xff, 0x7f]][self.below(4)];
        // DMA from the program to $2180, which writes to work RAM. A pointer is at $20.
        code.extend(stores(&[
            (0x4300, 0),
            (0x4301, 0x80),
            (0x4302, 0),
            (0x4303, 0x80),
            (0x4304, 0),
            (0x4306, 0),
            (0x2182, 0),
            (0x2183, 0),
            (0x0020, 0xf8),
            (0x0021, high),
            (0x0022, bank),
        ]));
        code.extend([0xa9, self.pick([0x7e, 0x7f]), 0x48, 0xab]); // LDA #bank, PHA, PLB
        code.extend([self.pick([0xc2, 0xe2]), 0x10]); // REP or SEP #$10, the size of X and Y
        let start = u16::try_from(0x8600 + code.len()).unwrap_or_default();
        // INC $70, LDA $70, REP #$20, AND #$001F or fewer bits, TAX, TAY, SEP #$20
        let bits = self.pick([0x03, 0x1f]);
        code.extend([
            0xe6, 0x70, 0xa5, 0x70, 0xc2, 0x20, 0x29, bits, 0x00, 0xaa, 0xa8,
        ]);
        code.extend([0xe2, 0x20]);
        let mut wide = false;
        for _ in 0..40 {
            code.extend(self.step(&mut wide));
        }
        code.extend([0xe2, 0x20, 0x4c]); // SEP #$20, JMP to the start
        code.extend(start.to_le_bytes());
        code
    }
}

#[test]
fn programs_that_reach_the_same_places_in_many_ways_run_the_same() {
    let seeds: Vec<u32> = (1000..2000).collect();
    let failures = parallel::map(&seeds, |&seed| {
        let code = Programs {
            random: seed,
            bases: [0; 2],
        }
        .program();
        let mut rom = lorom(&[0x4c, 0x00, 0x86], &[0x40]); // JMP $8600, RTI
        rom[0x600..0x600 + code.len()].copy_from_slice(&code);
        rom[0xff0..0x1010].copy_from_slice(&code[..0x20]);
        let mut lockstep = Lockstep::of(&rom, 1)?;
        let result = lockstep.run(4);
        result.map_err(|error| format!("seed {seed}: {error}"))?;
        let share = lockstep.compiled_shares()[0];
        (share > 0.3)
            .then_some(())
            .ok_or_else(|| format!("seed {seed}: only {share} is compiled"))
    });
    let failures: Vec<String> = failures.into_iter().filter_map(Result::err).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A byte that is read twice, with something in between that changes it, but not as an ordinary store does.
#[test]
fn what_was_read_before_can_change_without_a_store() {
    // Reads that count: EOR $0210, STA $0210
    let count = [0x4d, 0x10, 0x02, 0x8d, 0x10, 0x02];
    // LDA $01FF, ADC #$35, PHA, PLA, LDA $01FF
    let push = [0xad, 0xff, 0x01, 0x69, 0x35, 0x48, 0x68, 0xad, 0xff, 0x01];
    // LDA #$10, STA $2181, LDA $10, ADC #$35, STA $2180, LDA $10
    let mut register = stores(&[(0x2182, 0), (0x2183, 0), (0x2181, 0x10)]);
    register.extend([0xa5, 0x10, 0x69, 0x35, 0x8d, 0x80, 0x21, 0xa5, 0x10]);
    for change in [&push[..], &register] {
        let mut code = vec![0x78, 0x18, 0xfb, 0xe2, 0x30]; // SEI, CLC, XCE, SEP #$30
        let start = code.len();
        code.extend(change);
        code.extend(count);
        branch_to(&mut code, start);
        let mut lockstep = Lockstep::of(&lorom(&code, &[0x40]), 1).unwrap();
        assert_eq!(lockstep.run(4), Ok(()), "{change:02x?}");
        assert!(lockstep.compiled_shares()[0] > 0.5, "{change:02x?}");
    }
}

/// While the core explores, nobody sees or hears the game, which skips parts of the machine.
#[test]
fn exploring_a_game_ends_and_finds_code() {
    let mut roms = find(&project_path("ref/PeterLemon/SPC700"));
    roms.extend(find(&project_path("roms")));
    let effort = Effort {
        explore: Duration::from_secs(1000),
        frames: 40,
        guess: Duration::ZERO,
    };
    for rom in roms.into_iter().step_by(4) {
        let game = std::fs::read(&rom).unwrap();
        let sram = start(&rom).unwrap().bus.cart.sram.bytes().to_vec();
        let prepared = prepare(
            &game,
            &sram,
            &Saved::default(),
            effort,
            &Progress::default(),
        );
        assert!(!prepared.unwrap().pieces.is_empty(), "{}", rom.display());
    }
}
