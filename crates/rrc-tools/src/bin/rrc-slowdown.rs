//! Counts how much of a game's slowdown the option `Reduce slowdown` takes away. Section 2.4 of DESIGN.md.
//! `rrc-slowdown aladdin|mega-man-x ROM`
//!
//! A script plays the first level of Aladdin, or a part of each main stage of Mega Man X. Work that takes two or three
//! frames runs again from the same state with the option on: does it fit into one frame then?

use rrc_core::bits::long;
use rrc_core::machine::Machine;
use rrc_core::options::Options;
use rrc_core::parallel;
use std::process::ExitCode;

const START: u16 = 0x1000;
const LEFT: u16 = 0x0200;
const RIGHT: u16 = 0x0100;
const UP: u16 = 0x0800;
const A: u16 = 0x0080;
const B: u16 = 0x8000;
const Y: u16 = 0x4000;
/// Clocks between two looks at the waiting place, if the game does nothing else there.
const LONGEST_PASS: u64 = 2000;
/// So long after the vertical blank, the game may still be at the waiting place because of the frame before.
const SETTLED: u64 = 3 * 1324;
/// Work that takes longer is not slowdown: the game loads something.
const LONGEST_WORK: u32 = 3;

struct Game {
    /// Where its main loop waits for the next frame.
    rests_at: u32,
    /// The frame in which the level begins, after Start was pressed again and again.
    begin: u32,
    frames: u32,
    runs: u32,
    /// The rhythm of the buttons in a run.
    rhythm: fn(run: u32) -> u32,
    /// Writes to work RAM before a frame: place and value.
    help: fn(run: u32, frame: u32) -> Option<(usize, u8)>,
}

const ALADDIN: Game = Game {
    rests_at: 0x81_bc89,
    begin: 1090,
    frames: 5000,
    runs: 6,
    rhythm: |run| run + 1,
    help: |_, _| None,
};

const MEGA_MAN_X: Game = Game {
    rests_at: 0x80_80a1,
    begin: 1500,
    frames: 4000,
    runs: 8,
    // Each run is another stage.
    rhythm: |_| 1,
    help: |run, frame| {
        let since_begin = frame.checked_sub(MEGA_MAN_X.begin + 200);
        match since_begin {
            // The stage, and then all of the health again and again.
            None => Some((0x1f7a, u8::try_from(run + 1).unwrap_or(1))),
            Some(1..) => Some((0x0bcf, 0x20)),
            Some(0) => None,
        }
    },
};

/// Runs to the right, jumps and shoots.
fn buttons(game: &Game, run: u32, frame: u32) -> u16 {
    if frame < game.begin {
        let is_pressed = frame > 200 && frame % 60 < 4;
        return if is_pressed { START } else { 0 };
    }
    // Each kind of button has its own rhythm.
    let random = |length: u32, kind: u32| {
        let mut bits = (frame / length).wrapping_mul(0x9e37_79b9) ^ kind.wrapping_mul(0x85eb_ca6b);
        bits = bits.wrapping_add((game.rhythm)(run).wrapping_mul(0xc2b2_ae35));
        bits ^= bits >> 15;
        bits = bits.wrapping_mul(0x2c1b_3c6d);
        bits ^ bits >> 13
    };
    let walks = match random(40, 1) % 8 {
        0 => LEFT,
        1 => 0,
        _ => RIGHT,
    };
    let jumps = random(22, 2) % 5 != 0 && frame % 22 < 18;
    let holds_shot = random(90, 3).is_multiple_of(3);
    let shoots = if holds_shot {
        frame % 90 < 80
    } else {
        frame % 6 < 3
    };
    let others = [
        (jumps, B),
        (shoots, Y),
        (random(60, 4).is_multiple_of(4), A),
        (random(50, 5).is_multiple_of(7), UP),
    ];
    let pressed = others.iter().filter(|(is_pressed, _)| *is_pressed);
    pressed.fold(walks, |all, (_, button)| all | button)
}

/// Runs a frame, and tells whether the work of the game came to its end in it.
fn comes_to_rest(machine: &mut Machine, game: &Game, held: u16) -> bool {
    machine.bus.joypads.held = [held, 0];
    let start = machine.bus.clock.now;
    let (mut last, mut rests) = (None, false);
    while !machine.bus.take_frame_done() {
        let (place, now) = (long(machine.cpu.pb, machine.cpu.pc), machine.bus.clock.now);
        if place == game.rests_at && now > start + SETTLED {
            rests |= last.is_some_and(|last| now.saturating_sub(last) < LONGEST_PASS);
            last = Some(now);
        }
        machine.advance();
    }
    rests
}

/// Plays once. Gives how many stretches of work were late, and how many of them fit with the option on.
fn play(rom: &[u8], game: &Game, run: u32) -> Result<[u32; 2], String> {
    let mut machine = Machine::new(rom)?;
    let mut other = Machine::new(rom)?;
    other.set_options(Options {
        reduce_slowdown: true,
        ..Options::default()
    });
    let mut before = vec![0; machine.state_size()];
    let (mut late, mut fits) = (0, 0);
    let (mut work, mut first_held) = (0, 0);
    for frame in 0..game.frames {
        if let Some((place, value)) = (game.help)(run, frame) {
            machine.bus.space.wram_mut()[place] = value;
        }
        let held = buttons(game, run, frame);
        if work == 0 {
            machine.save_state(&mut before);
            first_held = held;
        }
        work += 1;
        if !comes_to_rest(&mut machine, game, held) {
            continue;
        }
        if (2..=LONGEST_WORK).contains(&work) && frame > game.begin + 300 {
            late += 1;
            other.load_state(&before);
            fits += u32::from(comes_to_rest(&mut other, game, first_held));
        }
        work = 0;
    }
    Ok([late, fits])
}

fn run(arguments: &[String]) -> Result<(), String> {
    let [name, rom] = arguments else {
        return Err("usage: rrc-slowdown aladdin|mega-man-x ROM".to_owned());
    };
    let game = match name.as_str() {
        "aladdin" => ALADDIN,
        "mega-man-x" => MEGA_MAN_X,
        _ => return Err(format!("there is no script for {name}")),
    };
    let rom = std::fs::read(rom).map_err(|error| error.to_string())?;
    let runs: Vec<u32> = (0..game.runs).collect();
    let mut all = [0; 2];
    for result in parallel::map(&runs, |&run| play(&rom, &game, run)) {
        let counts = result?;
        println!("{} late, {} of them fit", counts[0], counts[1]);
        all = [all[0] + counts[0], all[1] + counts[1]];
    }
    let share = 100.0 * f64::from(all[1]) / f64::from(all[0].max(1));
    println!(
        "{name}: {} of {} late frames fit, {share:.1}%",
        all[1], all[0]
    );
    Ok(())
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
