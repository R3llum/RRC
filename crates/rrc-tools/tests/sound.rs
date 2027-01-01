//! Peter Lemon's test ROMs with sound.
//!
//! There is no recording to compare with. The sound of these was compared with the one of
//! `bsnes-libretro` (`rrc-sound`): the same volume, and a correlation of 0.99 where they are
//! lined up. The hashes keep it that way.

use rrc_core::parallel;
use rrc_tools::roms::{project_path, start};

const FRAMES: u32 = 600;
const SOUNDS: [(&str, u64); 8] = [
    ("Axel-F", 0x9653_4c5a_bbf1_14cb),
    ("FFVIIPrelude", 0xd729_dd44_7e66_822e),
    ("ItaloTest", 0x4e8e_da76_88f5_b100),
    ("PitchMod", 0x9eb9_863e_28c2_f98b),
    ("PlayBRRSample", 0x9f50_fc5a_d583_09bb),
    ("PlayNoise", 0xe4f1_13f7_255c_cf00),
    ("SpeechSynth", 0x79c5_029c_f464_ef87),
    ("Twinkle", 0xec94_fbb9_ed3a_65b4),
];

/// FNV-1a.
fn hash(samples: &[i16]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &sample| {
        (hash ^ u64::from(sample.cast_unsigned())).wrapping_mul(0x0100_0000_01b3)
    })
}

fn check(name: &str, expected: u64) -> Result<(), String> {
    let rom = project_path(&format!("ref/PeterLemon/SPC700/{name}/{name}.sfc"));
    let mut machine = start(&rom)?;
    for _ in 0..FRAMES {
        machine.run_frame([0; 2]);
    }
    let found = hash(&machine.bus.apu.unit().memory.samples);
    if found == expected {
        Ok(())
    } else {
        Err(format!("{name}: the sound is {found:#x}"))
    }
}

#[test]
fn the_sound_stays_as_it_was() {
    let failures: Vec<String> = parallel::map(&SOUNDS, |&(name, expected)| check(name, expected))
        .into_iter()
        .filter_map(Result::err)
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
