//! Shared parts of the runners for the SingleStepTests of the 65816 and the SPC700.

use rrc_core::parallel;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

/// One recorded instruction. `S` holds the registers and memory of the processor.
#[derive(Deserialize)]
pub struct Case<'a, S> {
    pub name: &'a str,
    pub initial: S,
    #[serde(rename = "final")]
    pub after: S,
    #[serde(borrow)]
    pub cycles: Vec<Cycle<'a>>,
}

/// Address and value, if the bus was used, and what the processor did.
#[derive(Deserialize)]
pub struct Cycle<'a>(pub Option<u32>, pub Option<u8>, pub &'a str);

/// Addresses and what they hold.
pub type Memory = Vec<(usize, u8)>;

/// Runs `check` on every file in `folder`, on all cores, and gives the failures in order of name.
/// `check` returns the number of cases it ran.
///
/// # Errors
/// When the folder cannot be read, or has no tests.
pub fn run_folder<S: DeserializeOwned>(
    folder: &Path,
    check: impl Fn(&[Case<S>]) -> Result<usize, String> + Sync,
) -> Result<(usize, Vec<String>), String> {
    let entries = std::fs::read_dir(folder)
        .map_err(|error| format!("{}: {error}. Run setup.sh", folder.display()))?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
        .collect();
    files.sort();
    let mut cases = 0;
    let mut failures = Vec::new();
    for result in parallel::map(&files, |path| check_file(path, &check)) {
        match result {
            Ok(count) => cases += count,
            Err(error) => failures.push(error),
        }
    }
    Ok((cases, failures))
}

fn check_file<S: DeserializeOwned>(
    path: &Path,
    check: &impl Fn(&[Case<S>]) -> Result<usize, String>,
) -> Result<usize, String> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let bytes = std::fs::read(path).map_err(|error| format!("{name}: {error}"))?;
    let tests: Vec<Case<S>> =
        serde_json::from_slice(&bytes).map_err(|error| format!("{name}: {error}"))?;
    check(&tests).map_err(|error| format!("{name}: {error}"))
}
