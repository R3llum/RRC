//! Test ROMs that come with a picture of the right result.

use crate::picture::Picture;
use crate::roms::{find, project_path, start};
use std::path::PathBuf;

/// How long to look for the frame that the picture shows. The tests of the SPC700 show it last.
const FRAMES: u32 = 240;
const SPC700_FRAMES: u32 = 1800;

pub struct Reference {
    pub name: String,
    pub rom: PathBuf,
    pub picture: PathBuf,
}

/// The frame that is most like the reference.
pub struct Closest {
    pub frame: u32,
    /// Pixels that differ.
    pub difference: usize,
    pub picture: Picture,
}

/// Every ROM of Peter Lemon that has a picture.
#[must_use]
pub fn references() -> Vec<Reference> {
    let pictures = project_path("ref/built/pictures");
    let reference = |rom: PathBuf| {
        let name = rom.file_stem()?.to_string_lossy().into_owned();
        let picture = pictures.join(format!("{name}.ppm"));
        picture.exists().then_some(Reference { name, rom, picture })
    };
    find(&project_path("ref/PeterLemon"))
        .into_iter()
        .filter_map(reference)
        .collect()
}

/// # Errors
/// When a file is missing or wrong.
pub fn closest(reference: &Reference) -> Result<Closest, String> {
    let expected = Picture::load(&reference.picture)?;
    let mut machine = start(&reference.rom)?;
    let mut best = Closest {
        frame: 0,
        difference: usize::MAX,
        picture: Picture::default(),
    };
    let frames = if reference.name.starts_with("SPC700") {
        SPC700_FRAMES
    } else {
        FRAMES
    };
    for frame in 1..=frames {
        machine.run_frame([0; 2]);
        let picture = Picture::of(&mut machine).enlarged(expected.width, expected.height);
        let difference = picture.difference(&expected);
        if difference < best.difference {
            best = Closest {
                frame,
                difference,
                picture,
            };
        }
        if difference == 0 {
            break;
        }
    }
    Ok(best)
}
