//! Runs a libretro core for some frames and saves the last picture.
//! `rrc-core CORE.so ROM FRAMES PICTURE.ppm FOLDER`. The core keeps its own files in FOLDER.

use rrc_tools::frontend::Core;
use std::path::Path;
use std::process::ExitCode;

fn run(arguments: &[String]) -> Result<(), String> {
    let [core, rom, frames, picture, folder] = arguments else {
        return Err("usage: rrc-core CORE.so ROM FRAMES PICTURE.ppm FOLDER".to_owned());
    };
    let frames: u32 = frames.parse().map_err(|_| "FRAMES is not a number")?;
    let bytes = std::fs::read(rom).map_err(|error| format!("{rom}: {error}"))?;
    let core = Core::open(core, folder)?;
    core.load(rom, &bytes)?;
    for _ in 0..frames {
        core.run([0; 2]);
    }
    core.picture()
        .save(Path::new(picture))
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
