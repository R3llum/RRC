//! Test ROMs that check the 65816 from the inside, and write the result on the screen.

use rrc_core::parallel;
use rrc_tools::roms::{find, project_path, screen_text, start};
use std::path::Path;

/// The A button, in the order of the hardware.
const A: u16 = 0x0080;
/// The longest of these ROMs is done by then.
const PETER_LEMON_FRAMES: u32 = 600;
const GILYON_FRAMES: u32 = 6000;

/// Peter Lemon's tests write PASS or FAIL for each case, and stop at the first failure.
fn check_peter_lemon(path: &Path) -> Result<(), String> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut machine = start(path)?;
    for frame in 0..PETER_LEMON_FRAMES {
        machine.run_frame([0; 2]);
        if screen_text(&mut machine).contains("FAIL") {
            return Err(format!("{name}: failed at frame {frame}"));
        }
    }
    let text = screen_text(&mut machine);
    if text.contains("PASS") {
        Ok(())
    } else {
        Err(format!("{name}: no result"))
    }
}

#[test]
fn peter_lemons_cpu_tests_pass() {
    let roms = find(&project_path("ref/PeterLemon/CPUTest/CPU"));
    assert_eq!(roms.len(), 23, "run setup.sh");
    let failures: Vec<String> = parallel::map(&roms, |path| check_peter_lemon(path))
        .into_iter()
        .filter_map(Result::err)
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// gilyon's test waits for A between its parts, and writes the number of a test that fails.
fn check_gilyon(name: &str) -> Result<(), String> {
    let mut machine = start(&project_path(name))?;
    for frame in 0..GILYON_FRAMES {
        let press = if frame % 20 < 10 { A } else { 0 };
        machine.run_frame([press, 0]);
        let text = screen_text(&mut machine);
        if text.contains("Failed") {
            return Err(format!("{name}: {}", text[..0x400].replace('\0', " ")));
        }
        if text.contains("Success") {
            return Ok(());
        }
    }
    Err(format!("{name}: no result, stopped at {:x?}", machine.cpu))
}

#[test]
fn gilyons_basic_cpu_test_passes() {
    assert_eq!(check_gilyon("ref/built/cputest-basic.sfc"), Ok(()));
}

#[test]
fn gilyons_full_cpu_test_passes() {
    assert_eq!(check_gilyon("ref/built/cputest-full.sfc"), Ok(()));
}
