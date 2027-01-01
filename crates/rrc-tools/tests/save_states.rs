//! A machine that goes back to a save state must do the same again.

use rrc_core::machine::Machine;
use rrc_core::parallel;
use rrc_core::player::Player;
use rrc_tools::picture::Picture;
use rrc_tools::roms::{find, project_path, start};
use std::path::{Path, PathBuf};

const BEFORE: u32 = 200;
const AFTER: u32 = 100;

/// Plays on, and gives everything that can be seen, heard or saved after it.
fn play(machine: &mut Machine, seed: u64) -> (Picture, Vec<i16>, Vec<u8>) {
    let mut input = Player::new(seed);
    machine.bus.apu.unit().memory.samples.clear();
    for _ in 0..AFTER {
        machine.run_frame(input.next_frame());
    }
    let mut state = vec![0; machine.state_size()];
    machine.save_state(&mut state);
    let samples = machine.bus.apu.unit().memory.samples.clone();
    (Picture::of(machine), samples, state)
}

fn check(rom: &Path) -> Result<(), String> {
    let mut machine = start(rom)?;
    let mut input = Player::new(1);
    for _ in 0..BEFORE {
        machine.run_frame(input.next_frame());
    }
    let mut saved = vec![0; machine.state_size()];
    let saves = machine.save_state(&mut saved);
    let first = play(&mut machine, 2);
    // Into a machine that has done nothing yet, which knows nothing but the state.
    let mut other = start(rom)?;
    let loads = other.load_state(&saved);
    let same = play(&mut other, 2) == first;
    (saves && loads && same)
        .then_some(())
        .ok_or_else(|| format!("{}: {saves} {loads} {same}", rom.display()))
}

#[test]
fn every_rom_goes_on_from_a_save_state() {
    let mut roms: Vec<PathBuf> = find(&project_path("roms"));
    roms.extend(find(&project_path("ref/PeterLemon/PPU/HDMA")));
    roms.extend(find(&project_path("ref/PeterLemon/SPC700")));
    roms.extend(find(&project_path("ref/PeterLemon/CHIP/GSU/4BPP")));
    let failures: Vec<String> = parallel::map(&roms, |rom| check(rom))
        .into_iter()
        .filter_map(Result::err)
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_damaged_or_foreign_state_is_refused() -> Result<(), String> {
    let folder = project_path("ref/PeterLemon/SPC700");
    let mut machine = start(&folder.join("Twinkle/Twinkle.sfc"))?;
    let mut state = vec![0; machine.state_size()];
    assert!(machine.save_state(&mut state));
    assert!(machine.load_state(&state));
    assert!(!machine.load_state(&state[1..]), "too short");
    state[100] ^= 1;
    assert!(!machine.load_state(&state), "damaged");
    state[100] ^= 1;
    let mut other = start(&folder.join("Axel-F/Axel-F.sfc"))?;
    assert!(!other.load_state(&state), "another game");
    Ok(())
}
