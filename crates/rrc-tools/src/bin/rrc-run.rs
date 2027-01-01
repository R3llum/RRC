//! Runs a ROM in RRC and saves the last picture. `rrc-run ROM FRAMES PICTURE.ppm [SEED]`
//! With a seed, random buttons are pressed.

use rrc_core::player::Player;
use rrc_tools::picture::Picture;
use rrc_tools::roms::start;
use std::path::Path;
use std::process::ExitCode;

fn run(arguments: &[String]) -> Result<(), String> {
    let (rom, frames, output, seed) = match arguments {
        [rom, frames, output] => (rom, frames, output, None),
        [rom, frames, output, seed] => (rom, frames, output, Some(seed)),
        _ => return Err("usage: rrc-run ROM FRAMES PICTURE.ppm [SEED]".to_owned()),
    };
    let seed: Option<u64> = seed
        .map(|seed| seed.parse().map_err(|_| "SEED is not a number"))
        .transpose()?;
    let frames: u32 = frames.parse().map_err(|_| "FRAMES is not a number")?;
    let mut machine = start(Path::new(rom))?;
    let mut input = seed.map(Player::new);
    for _ in 0..frames {
        machine.run_frame(input.as_mut().map_or([0; 2], Player::next_frame));
    }
    println!("{:x?}", machine.cpu);
    Picture::of(&mut machine)
        .save(Path::new(output))
        .map_err(|error| error.to_string())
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
