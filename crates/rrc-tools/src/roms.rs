//! Finding ROMs, and reading what test ROMs write on the screen.

use rrc_core::machine::Machine;
use std::path::{Path, PathBuf};

/// A path inside the project folder.
#[must_use]
pub fn project_path(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

/// Every SNES ROM in `folder` and the folders in it, in order of name.
#[must_use]
pub fn find(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path
                .extension()
                .is_some_and(|kind| kind == "sfc" || kind == "smc")
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Starts the game in the file `path`.
///
/// # Errors
/// When the file cannot be read or is not a game.
pub fn start(path: &Path) -> Result<Machine, String> {
    let rom = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Machine::new(&rom).map_err(|error| format!("{}: {error}", path.display()))
}

/// The low bytes of VRAM as text. Test ROMs number the tiles of their letters in ASCII.
#[must_use]
pub fn screen_text(machine: &mut Machine) -> String {
    let words = machine.bus.ppu.painter().memory.vram.iter();
    words
        .map(|&word| char::from(word.to_le_bytes()[0]))
        .collect()
}
