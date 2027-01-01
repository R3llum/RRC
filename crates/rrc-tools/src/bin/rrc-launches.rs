//! Launches a game three times, plays it each time, and tells how much of it ran as compiled code.
//! `rrc-launches EXPLORED FRAMES ROM...`
//!
//! EXPLORED is the number of frames that each invisible player tries before the first launch.

use rrc_core::launch::{Effort, Prepared, Progress, Saved, prepare};
use rrc_core::machine::Machine;
use rrc_core::player::Player;
use rrc_core::recomp::Piece;
use rrc_core::recomp::key::Key;
use rrc_core::recomp::misses::Miss;
use rrc_core::{cache::log, parallel};
use std::collections::HashSet;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const LAUNCHES: u64 = 3;

/// Runs the game with a player of its own. Gives what was missing, and how many instructions the
/// interpreter ran.
fn play(
    rom: &[u8],
    frames: u32,
    seed: u64,
    prepared: Option<&Prepared>,
) -> Result<(Vec<Miss>, u64), String> {
    let mut machine = Machine::new(rom)?;
    machine.hide();
    if let Some(prepared) = prepared {
        machine.start_recompiler()?;
        machine.add(&prepared.pieces)?;
    }
    let mut player = Player::new(seed);
    for _ in 0..frames {
        machine.run_frame(player.next_frame());
    }
    Ok((machine.take_misses(), machine.interpreted))
}

/// How much code there is, and at how many places a program can go into it.
fn size(pieces: &[Piece]) -> String {
    let inside = pieces.iter().flat_map(|piece| &piece.doors);
    let entries = pieces.iter().map(|piece| piece.entry.key);
    let ways: HashSet<Key> = entries.chain(inside.map(|&(key, _)| key)).collect();
    let codes = pieces.iter().filter_map(|piece| piece.code.as_ref());
    let bytes: usize = codes.map(|code| code.bytes.len()).sum();
    let (regions, ways) = (pieces.len(), ways.len());
    format!(
        "{regions:5} regions, {ways:6} ways in, {:5} KB",
        bytes / 1024
    )
}

/// One line for each launch.
fn measure(path: &str, explored: u32, frames: u32) -> Result<Vec<String>, String> {
    let rom = std::fs::read(path).map_err(|error| error.to_string())?;
    let sram = Machine::new(&rom)?.bus.cart.sram.bytes().to_vec();
    let effort = Effort {
        explore: Duration::from_secs(1000),
        frames: explored,
        ..Effort::default()
    };
    let mut saved = Saved::default();
    let mut lines = Vec::new();
    for launch in 0..LAUNCHES {
        let start = Instant::now();
        let mut prepared = prepare(&rom, &sram, &saved, effort, &Progress::default())?;
        let time = start.elapsed().as_secs_f32();
        // Nobody plays the same way twice.
        let seed = 1000 + launch;
        let runs = parallel::map(&[Some(&prepared), None], |&prepared| {
            play(&rom, frames, seed, prepared)
        });
        let mut runs = runs.into_iter();
        let mut next = || runs.next().unwrap_or(Err("no result".to_owned()));
        let ((new, interpreted), (_, all)) = (next()?, next()?);
        #[allow(clippy::cast_precision_loss, reason = "a share needs no more")]
        let share = 100.0 * (1.0 - interpreted as f64 / all as f64);
        lines.push(format!(
            "{share:5.1}% compiled, {} in {time:4.1} s, then {:4} missing",
            size(&prepared.pieces),
            new.len(),
        ));
        prepared.misses.extend(new);
        saved.log = Some(log::write(&prepared.misses));
        saved.code = prepared.code.or(saved.code);
    }
    Ok(lines)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let numbers = match &arguments[..] {
        [explored, frames, ..] => (explored.parse(), frames.parse()),
        _ => (Ok(0), Ok(0)),
    };
    let ((Ok(explored), Ok(frames)), Some(roms)) = (numbers, arguments.get(2..)) else {
        eprintln!("usage: rrc-launches EXPLORED FRAMES ROM...");
        return ExitCode::FAILURE;
    };
    let mut result = ExitCode::SUCCESS;
    for rom in roms {
        let name = Path::new(rom).file_stem().unwrap_or_default();
        println!("{}", name.to_string_lossy());
        match measure(rom, explored, frames) {
            Ok(lines) => lines.iter().for_each(|line| println!("  {line}")),
            Err(error) => {
                println!("  {error}");
                result = ExitCode::FAILURE;
            }
        }
    }
    result
}
