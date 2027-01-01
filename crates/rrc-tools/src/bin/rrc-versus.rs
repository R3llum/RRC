//! Runs a ROM in RRC and in another core, and compares pictures of the same moment.
//! `rrc-versus CORE.so FRAMES STEP ROM [SEED]` looks at every STEP-th frame. With a seed, random
//! buttons are pressed.
//!
//! The other core may be a few frames ahead or behind: the closest of our frames counts.

use rrc_core::player::Player;
use rrc_tools::frontend::Core;
use rrc_tools::picture::Picture;
use rrc_tools::roms::{project_path, start};
use std::path::Path;
use std::process::ExitCode;

/// How many frames apart the two may be.
const APART: usize = 3;

/// The frame of `ours` around `frame` that is most like `theirs`: its difference and place.
fn closest(ours: &[Picture], theirs: &Picture, frame: usize) -> Option<(usize, usize)> {
    let nearby = frame.saturating_sub(APART)..(frame + APART + 1).min(ours.len());
    nearby
        .map(|index| {
            let ours = ours[index].enlarged(theirs.width, theirs.height);
            (ours.difference(theirs), index)
        })
        .min()
}

fn run(arguments: &[String]) -> Result<(), String> {
    let number = |text: &str| text.parse::<usize>().map_err(|error| error.to_string());
    let (core, frames, step, rom, mut input) = match arguments {
        [core, frames, step, rom] => (core, frames, step, rom, None),
        [core, frames, step, rom, seed] => {
            let seed = u64::try_from(number(seed)?).unwrap_or(0);
            (core, frames, step, rom, Some(Player::new(seed)))
        }
        _ => return Err("usage: rrc-versus CORE.so FRAMES STEP ROM [SEED]".to_owned()),
    };
    let (frames, step) = (number(frames)?, number(step)?.max(1));
    let mut machine = start(Path::new(rom))?;
    let core = Core::open(core, "/tmp")?;
    core.load(rom, &std::fs::read(rom).map_err(|error| error.to_string())?)?;

    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    for frame in 0..frames + APART {
        let buttons = input.as_mut().map_or([0; 2], Player::next_frame);
        machine.run_frame(buttons);
        core.run(buttons);
        let near = (frame + APART) % step <= 2 * APART;
        ours.push(if near {
            Picture::of(&mut machine)
        } else {
            Picture::default()
        });
        if frame % step == 0 && frame < frames {
            theirs.push((frame, core.picture()));
        }
    }

    let name = Path::new(rom)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let folder = project_path("target/versus");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let mut equal = 0;
    let mut worst = (0, 0, 0);
    for (frame, picture) in &theirs {
        let (difference, place) = closest(&ours, picture, *frame).ok_or("no frames")?;
        equal += usize::from(difference == 0);
        worst = worst.max((difference, *frame, place));
    }
    let (difference, frame, place) = worst;
    println!(
        "{equal:4} of {:4} equal, worst {difference:6} at frame {frame:5}  {name}",
        theirs.len()
    );
    if difference > 0 {
        let save = |picture: &Picture, side: &str| {
            picture
                .save(&folder.join(format!("{name}.{side}.ppm")))
                .map_err(|error| error.to_string())
        };
        save(&ours[place], "ours")?;
        save(&theirs[frame / step].1, "theirs")?;
    }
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
