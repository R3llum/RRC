//! Runs a script of reads and writes on a libretro core, to see how it emulates a chip, and prints the
//! script with the answers. `rrc-probe CORE.so < SCRIPT`, or `-` for our own machine.
//! `rrc_tools::probe` describes the script. `TABLES` is a file with the tables of the CX4, which some
//! cores want behind the ROM. RRC calculates them: `rrc-probe tables > TABLES`.

use rrc_tools::frontend::Core;
use rrc_tools::probe::{Script, Way};
use std::io::{Read, Write};
use std::process::ExitCode;

fn print_tables() -> Result<(), String> {
    let words = rrc_core::chips::cx4::tables::tables();
    let bytes: Vec<u8> = words
        .iter()
        .flat_map(|word| word.to_le_bytes().into_iter().take(3))
        .collect();
    let written = std::io::stdout().write_all(&bytes);
    written.map_err(|error| error.to_string())
}

fn run(arguments: &[String]) -> Result<(), String> {
    let (core, tables) = match arguments {
        [word] if word == "tables" => return print_tables(),
        [core] => (core, None),
        [core, tables] => (core, Some(tables)),
        _ => return Err("usage: rrc-probe CORE.so [TABLES] < SCRIPT".to_owned()),
    };
    let mut text = String::new();
    let read = std::io::stdin().read_to_string(&mut text);
    read.map_err(|error| error.to_string())?;
    let script = Script::parse(&text)?;
    let answers = if core == "-" {
        script.run(Way::Interpreted)?
    } else {
        let core = Core::open(core, "target")?;
        let path = format!("target/probe-{}.sfc", std::process::id());
        let mut rom = script.rom();
        if let Some(tables) = tables {
            rom.extend(std::fs::read(tables).map_err(|error| error.to_string())?);
        }
        std::fs::write(&path, rom).map_err(|error| error.to_string())?;
        let answers = script.run_on(&core, &path);
        std::fs::remove_file(&path).map_err(|error| error.to_string())?;
        answers?
    };
    print!("{}", script.with_answers(&answers));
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
