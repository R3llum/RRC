//! Compares the recompiler with the interpreter. `rrc-lockstep FRAMES SEED [OPTION...] ROM...`

use rrc_core::parallel;
use rrc_tools::lockstep::Lockstep;
use rrc_tools::options::{self, Chosen, USAGE};
use std::path::Path;
use std::process::ExitCode;

fn check(rom: &Path, frames: u32, seed: u64, chosen: Chosen) -> Result<[f64; 3], String> {
    let mut lockstep = Lockstep::new(rom, seed, chosen)?;
    lockstep.run(frames)?;
    Ok(lockstep.compiled_shares())
}

fn run(arguments: &[String]) -> Result<bool, String> {
    let [frames, seed, roms @ ..] = arguments else {
        return Err(format!("usage: rrc-lockstep FRAMES SEED {USAGE} ROM..."));
    };
    let frames: u32 = frames.parse().map_err(|_| "FRAMES is not a number")?;
    let seed: u64 = seed.parse().map_err(|_| "SEED is not a number")?;
    let (chosen, roms) = options::take(roms);
    let results = parallel::map(roms, |rom| check(Path::new(rom), frames, seed, chosen));
    let mut all_same = true;
    for (rom, result) in roms.iter().zip(results) {
        match result {
            Ok(shares) => {
                let [main, sound, chip] = shares.map(|share| 100.0 * share);
                println!(
                    "same  compiled: main {main:5.1}%, sound {sound:5.1}%, chip {chip:5.1}%  {rom}"
                );
            }
            Err(message) => {
                all_same = false;
                println!("DIFFERENT  {rom}\n{message}");
            }
        }
    }
    Ok(all_same)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
