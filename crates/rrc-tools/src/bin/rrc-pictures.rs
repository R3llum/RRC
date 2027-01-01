//! Compares Peter Lemon's test ROMs with the pictures that come with them.
//! `rrc-pictures [PART OF A NAME]` lists the smallest difference in the first frames of each.
//! With a name, it also saves the picture that came closest in `target/pictures/`.

use rrc_core::parallel;
use rrc_tools::picture::Picture;
use rrc_tools::pictures::{closest, references};
use rrc_tools::roms;

fn main() {
    let wanted = std::env::args().nth(1);
    let folder = roms::project_path("target/pictures");
    let mut references = references();
    references.retain(|reference| {
        reference
            .name
            .contains(wanted.as_deref().unwrap_or_default())
    });
    let save = |name: &str, picture: &Picture| {
        std::fs::create_dir_all(&folder)?;
        picture.save(&folder.join(format!("{name}.ppm")))
    };
    let results = parallel::map(&references, |reference| {
        let found = closest(reference)?;
        if wanted.is_some() {
            save(&reference.name, &found.picture).map_err(|error| error.to_string())?;
        }
        Ok::<_, String>(format!("{:6} at frame {:3}", found.difference, found.frame))
    });
    for (reference, result) in references.iter().zip(results) {
        println!(
            "{} {}",
            result.unwrap_or_else(|error| error),
            reference.name
        );
    }
}
