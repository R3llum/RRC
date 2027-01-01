//! Measures how fast a libretro core runs a game. `rrc-bench CORE.so ROM FOLDER [FRAMES]`
//!
//! The core keeps its own files in FOLDER. RRC gets faster with every start, up to the third.
//!
//! Prints one line for each game: the time for a frame, the slowest one in a hundred, and the
//! work of all threads together, in milliseconds and in millions of CPU cycles.

use rrc_core::player::Player;
use rrc_tools::frontend::Core;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const SEED: u64 = 1;
/// Frames that are not measured: logos and loading.
const SKIPPED: u32 = 600;
const MEASURED: u32 = 600;
const FREQUENCY: &str = "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq";

/// CPU time that all threads of this process have used.
fn cpu_time() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is valid for a write.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &raw mut time) };
    let seconds = Duration::from_secs(time.tv_sec.unsigned_abs());
    seconds + Duration::from_nanos(time.tv_nsec.unsigned_abs())
}

/// The speed of the first CPU now, in MHz, if the system tells.
fn frequency() -> Option<f64> {
    let text = std::fs::read_to_string(FREQUENCY).ok()?;
    let kilohertz: f64 = text.trim().parse().ok()?;
    Some(kilohertz / 1000.0)
}

fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn run(arguments: &[String]) -> Result<String, String> {
    let (core_path, rom, folder, frames) = match arguments {
        [core, rom, folder] => (core, rom, folder, MEASURED),
        [core, rom, folder, frames] => {
            let frames = frames.parse().map_err(|_| "FRAMES is not a number")?;
            (core, rom, folder, frames)
        }
        _ => return Err("usage: rrc-bench CORE.so ROM FOLDER [FRAMES]".to_owned()),
    };
    let bytes = std::fs::read(rom).map_err(|error| format!("{rom}: {error}"))?;
    let core = Core::open(core_path, folder)?;
    core.load(rom, &bytes)?;
    let mut input = Player::new(SEED);
    let mut step = || {
        let start = Instant::now();
        core.run_unseen(input.next_frame());
        start.elapsed()
    };
    for _ in 0..SKIPPED {
        step();
    }
    let before = cpu_time();
    let mut times: Vec<Duration> = (0..frames).map(|_| step()).collect();
    let work = milliseconds(cpu_time() - before) / f64::from(frames);
    let mean = milliseconds(times.iter().sum()) / f64::from(frames);
    times.sort();
    let slow = times.get(times.len() * 99 / 100).copied();
    let slow = milliseconds(slow.unwrap_or_default());
    let cycles = frequency().map_or_else(
        || "?".to_owned(),
        |megahertz| format!("{:.2}", work * megahertz / 1000.0),
    );
    let name = |path: &str| {
        let stem = Path::new(path).file_stem().unwrap_or_default();
        stem.to_string_lossy().into_owned()
    };
    Ok(format!(
        "{mean:7.2} ms, slow {slow:7.2} ms, work {work:7.2} ms = {cycles:>6} M cycles  {}  {}",
        name(core_path),
        name(rom)
    ))
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
