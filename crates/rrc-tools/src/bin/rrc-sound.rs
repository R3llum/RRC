//! Saves the sound of a ROM as a WAV file.
//! `rrc-sound ROM FRAMES SOUND.wav [CORE.so]` uses RRC, or the other core if there is one.

use rrc_tools::frontend::Core;
use rrc_tools::roms::start;
use std::path::Path;
use std::process::ExitCode;

const CHANNELS: u16 = 2;
/// The DSP makes a sample every 32 cycles of its 1,025,280.
const OUR_RATE: u32 = 32_040;

fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
    let data: Vec<u8> = samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let frame = CHANNELS * 2;
    let mut file = b"RIFF".to_vec();
    file.extend((size.saturating_add(36)).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0");
    file.extend(CHANNELS.to_le_bytes());
    file.extend(rate.to_le_bytes());
    file.extend((rate * u32::from(frame)).to_le_bytes());
    file.extend(frame.to_le_bytes());
    file.extend(b"\x10\0data");
    file.extend(size.to_le_bytes());
    file.extend(data);
    file
}

fn run(arguments: &[String]) -> Result<(), String> {
    let (rom, frames, output, core) = match arguments {
        [rom, frames, output] => (rom, frames, output, None),
        [rom, frames, output, core] => (rom, frames, output, Some(core)),
        _ => return Err("usage: rrc-sound ROM FRAMES SOUND.wav [CORE.so]".to_owned()),
    };
    let frames: u32 = frames.parse().map_err(|_| "FRAMES is not a number")?;
    let (rate, samples) = if let Some(core) = core {
        let core = Core::open(core, "/tmp")?;
        let bytes = std::fs::read(rom).map_err(|error| error.to_string())?;
        core.load(rom, &bytes)?;
        for _ in 0..frames {
            core.run([0; 2]);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a WAV file holds whole rates only"
        )]
        (core.sample_rate()? as u32, core.take_samples())
    } else {
        let mut machine = start(Path::new(rom))?;
        for _ in 0..frames {
            machine.run_frame([0; 2]);
        }
        (
            OUR_RATE,
            std::mem::take(&mut machine.bus.apu.unit().memory.samples),
        )
    };
    std::fs::write(output, wav(rate, &samples)).map_err(|error| error.to_string())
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
