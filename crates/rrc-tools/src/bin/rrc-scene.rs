//! Runs a few frames from the middle of a game, for `profile.py`.
//!
//! `rrc-scene save ROM FOLDER START FRAMES` plays to `WARM` frames before START, and keeps the state
//! and the code that the frames up to START + FRAMES need. `compile ROM FOLDER` compiles that code for
//! this processor. `again ROM FOLDER FRAMES` adds the code that this version needs to the log: to compare it with
//! another one, both need the same log. `run ROM FOLDER FRAMES` runs the frames, those before START apart from the others.

use rrc_core::cache::log;
use rrc_core::launch::{Effort, Progress, Saved, prepare};
use rrc_core::machine::Machine;
use rrc_core::player::Player;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// Frames that run before those that count. After loading a state, the tables that find compiled code
/// are empty, and the first frames search for all of it.
const WARM: u32 = 30;

struct Scene {
    state: PathBuf,
    log: PathBuf,
    code: PathBuf,
}

impl Scene {
    fn new(folder: &str) -> Self {
        let place = |name| Path::new(folder).join(name);
        Self {
            state: place("state"),
            log: place("log"),
            code: place("code"),
        }
    }

    fn save(&self, rom: &[u8], start: u32, frames: u32) -> Result<(), String> {
        let mut machine = Machine::new(rom)?;
        machine.start_recompiler()?;
        let mut player = Player::new(1);
        for _ in 0..start.saturating_sub(WARM) {
            machine.run_frame(player.next_frame());
            machine.compile_misses()?;
        }
        let mut state = vec![0; machine.state_size()];
        machine.save_state(&mut state);
        write(&self.state, &state)?;
        write(&self.log, needs(rom, &state, frames)?.as_bytes())
    }

    fn again(&self, rom: &[u8], frames: u32) -> Result<(), String> {
        let mut log = String::from_utf8_lossy(&read(&self.log)?).into_owned();
        for line in needs(rom, &read(&self.state)?, frames)?.lines() {
            if !log.lines().any(|known| known == line) {
                log += line;
                log.push('\n');
            }
        }
        write(&self.log, log.as_bytes())
    }

    fn compile(&self, rom: &[u8]) -> Result<(), String> {
        let saved = Saved {
            code: None,
            log: Some(String::from_utf8_lossy(&read(&self.log)?).into_owned()),
        };
        let effort = Effort {
            guess: Duration::ZERO,
            ..Effort::default()
        };
        let prepared = prepare(rom, &[], &saved, effort, &Progress::default())?;
        write(&self.code, &prepared.code.unwrap_or_default())
    }

    fn run(&self, rom: &[u8], frames: u32) -> Result<(), String> {
        let saved = Saved {
            code: Some(read(&self.code)?),
            log: Some(String::from_utf8_lossy(&read(&self.log)?).into_owned()),
        };
        let effort = Effort {
            guess: Duration::ZERO,
            ..Effort::default()
        };
        let prepared = prepare(rom, &[], &saved, effort, &Progress::default())?;
        let mut machine = Machine::new(rom)?;
        machine.load_state(&read(&self.state)?);
        machine.start_recompiler()?;
        machine.add(&prepared.pieces)?;
        machine.bus.cart.unpack_early(&prepared.packed);
        for _ in 0..WARM {
            machine.run_frame([0; 2]);
        }
        run_frames(&mut machine, frames);
        // Nothing after the frames may be counted, so nothing is dropped.
        std::process::exit(0)
    }
}

/// The log of a new machine with this state. It misses all that the scene needs, and nothing else.
fn needs(rom: &[u8], state: &[u8], frames: u32) -> Result<String, String> {
    let mut machine = Machine::new(rom)?;
    machine.load_state(state);
    machine.start_recompiler()?;
    let mut misses = Vec::new();
    for _ in 0..WARM + frames {
        machine.run_frame([0; 2]);
        let new = machine.take_misses();
        machine.compile(new.clone())?;
        misses.extend(new);
    }
    Ok(log::write(&misses) + &log::write_packed(&machine.take_packed()))
}

/// `profile-counter.c` begins to count when it sees the name of this function.
#[inline(never)]
fn run_frames(machine: &mut Machine, frames: u32) {
    for _ in 0..frames {
        machine.run_frame([0; 2]);
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}

fn work(arguments: &[String]) -> Result<(), String> {
    let usage = "usage: rrc-scene save|again|compile|run ROM FOLDER [START] [FRAMES]";
    let [what, rom, folder, numbers @ ..] = arguments else {
        return Err(usage.to_owned());
    };
    let rom = read(Path::new(rom))?;
    let scene = Scene::new(folder);
    let numbers: Result<Vec<u32>, _> = numbers.iter().map(|number| number.parse()).collect();
    match (what.as_str(), numbers.as_deref()) {
        ("save", Ok(&[start, frames])) => scene.save(&rom, start, frames),
        ("again", Ok(&[frames])) => scene.again(&rom, frames),
        ("compile", Ok([])) => scene.compile(&rom),
        ("run", Ok(&[frames])) => scene.run(&rom, frames),
        _ => Err(usage.to_owned()),
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = work(&arguments) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
