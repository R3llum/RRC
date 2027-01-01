//! Counts the pictures that Star Fox finishes at each speed of the Super FX. Section 7.3 of DESIGN.md.
//! `rrc-star-fox ROM [PICTURE]` also saves the first and the last picture of the flight, as `PICTURE-first.ppm` and
//! `PICTURE-last.ppm`.

use rrc_core::machine::Machine;
use rrc_core::options::{Options, SuperFxSpeed};
use rrc_tools::picture::Picture;
use std::path::Path;
use std::process::ExitCode;

const START: u16 = 0x1000;
/// The first level has begun, after Start was pressed again and again.
const BEGIN: u32 = 4600;
/// 20 seconds.
const FRAMES: u32 = 1200;

fn run_frame(machine: &mut Machine, buttons: u16) -> Result<(), String> {
    machine.run_frame([buttons, 0]);
    machine.bus.apu.unit().memory.samples.clear();
    machine.compile_misses()?;
    Ok(())
}

/// How often the picture is another one than in the frame before.
fn count(machine: &mut Machine) -> Result<u32, String> {
    let (mut last, mut count) = (0, 0);
    for _ in 0..FRAMES {
        run_frame(machine, 0)?;
        let now = Picture::of(machine).hash();
        count += u32::from(now != last);
        last = now;
    }
    Ok(count)
}

fn run(arguments: &[String]) -> Result<(), String> {
    let (rom, picture) = match arguments {
        [rom] => (rom, None),
        [rom, picture] => (rom, Some(picture)),
        _ => return Err("usage: rrc-star-fox ROM [PICTURE]".to_owned()),
    };
    let rom = std::fs::read(rom).map_err(|error| error.to_string())?;
    let mut machine = Machine::new(&rom)?;
    machine.start_recompiler()?;
    let save = |machine: &mut Machine, name: &str| {
        let path = picture.map(|picture| format!("{picture}-{name}.ppm"));
        path.map_or(Ok(()), |path| Picture::of(machine).save(Path::new(&path)))
            .map_err(|error| error.to_string())
    };
    for frame in 0..BEGIN {
        let is_pressed = frame > 200 && frame % 60 < 4;
        run_frame(&mut machine, if is_pressed { START } else { 0 })?;
    }
    save(&mut machine, "first")?;
    let mut state = vec![0; machine.state_size()];
    machine.save_state(&mut state);
    for (name, super_fx_speed) in [
        ("100%", SuperFxSpeed::Usual),
        ("150%", SuperFxSpeed::Faster),
        ("200%", SuperFxSpeed::Double),
    ] {
        machine.load_state(&state);
        machine.set_options(Options {
            super_fx_speed,
            ..Options::default()
        });
        let pictures = f64::from(count(&mut machine)?) / f64::from(FRAMES / 60);
        println!("{name}: {pictures:.1} pictures a second");
        save(&mut machine, "last")?;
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
