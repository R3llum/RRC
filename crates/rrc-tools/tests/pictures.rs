//! Peter Lemon's test ROMs of the processors and the PPU against the pictures that come with them.

use rrc_core::parallel;
use rrc_tools::picture::Picture;
use rrc_tools::pictures::{Reference, closest, references};
use rrc_tools::roms::start;

/// ROMs whose own picture cannot be used: some show the original artwork, others a moment after a
/// button was pressed, or two lines that turn black elsewhere. What counts is that frame 120 stays as it was when it was equal to
/// the one of `bsnes-libretro`, seen with `rrc-versus`.
const EQUAL_TO_BSNES: [(&str, u64); 19] = [
    ("CPUMSC", 0x28c1_2ae3_6683_f27d),
    ("GSU2BPP256x192PlotPixel", 0xa172_8ddd_5c07_9725),
    ("GSU4BPP256x192PlotPixel", 0xa172_8ddd_5c07_9725),
    ("GSU8BPP256x192PlotPixel", 0xa172_8ddd_5c07_9725),
    ("HiColor1241DLair", 0xa076_0071_b92f_cad5),
    ("HiColor64PerTileRowPseudoHiRes", 0xc60e_b713_46d6_c0cf),
    ("InterlaceFont", 0x235e_f05b_f97d_1f9c),
    ("InterlaceMoogle", 0xfd59_307a_f0c9_848d),
    ("InterlaceScroll", 0xfa9c_5ee1_5aa5_cd25),
    ("LZ77WRAMGFX", 0xfd59_307a_f0c9_848d),
    ("MonsterFarmJump", 0x91a8_63db_1dc9_a9f1),
    ("MosaicMode3", 0xde6d_0bb2_f4ed_aa43),
    ("MosaicMode5", 0xf15b_2766_6e95_6a29),
    (
        "RGB_24bits_palette_color_test_chart64PerTileRowHiRes",
        0xbafc_afc6_0ee6_6f3b,
    ),
    ("RotZoom", 0x37fd_b086_99ab_e7a3),
    ("StarWars", 0x6ae0_251f_ba5c_7cb0),
    ("WindowMultiHDMA", 0x5eca_e9c9_6f66_f259),
    ("lenna64PerTileRowHiRes", 0x13b7_431d_cf3a_1a50),
    ("mandrill64PerTileRowHiRes", 0xc60e_b713_46d6_c0cf),
];
const FRAME: u32 = 120;

/// The MSU-1 (made by fans, not in any game that was sold), and ROMs whose picture depends on when it
/// was taken.
const NOT_COMPARED: [&str; 4] = [
    "VIDEO15FPS",
    "Touhou-BadApple!",
    "XBandKeyboard",
    "ControllerLatency",
];

fn check(reference: &Reference) -> Result<(), String> {
    let known = EQUAL_TO_BSNES
        .iter()
        .find(|(name, _)| *name == reference.name);
    let Some((_, expected)) = known else {
        let found = closest(reference)?;
        return if found.difference == 0 {
            Ok(())
        } else {
            Err(format!("{} pixels differ", found.difference))
        };
    };
    let mut machine = start(&reference.rom)?;
    for _ in 0..FRAME {
        machine.run_frame([0; 2]);
    }
    let hash = Picture::of(&mut machine).hash();
    if hash == *expected {
        Ok(())
    } else {
        Err(format!("frame {FRAME} is {hash:#x}"))
    }
}

#[test]
fn the_pictures_match() {
    let mut references = references();
    references.retain(|reference| {
        !NOT_COMPARED
            .iter()
            .any(|start| reference.name.starts_with(start))
    });
    assert_eq!(references.len(), 141, "every other ROM must run");
    let results = parallel::map(&references, check);
    let failures: Vec<String> = references
        .iter()
        .zip(results)
        .filter_map(|(reference, result)| Some(format!("{}: {}", reference.name, result.err()?)))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
