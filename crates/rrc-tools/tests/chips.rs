//! Enhancement chips give the answers that another emulator gave. `chips/*.txt` holds recordings made
//! with `rrc-probe`.

use rrc_tools::probe::{Script, Way};
use rrc_tools::roms::project_path;

#[test]
fn chips_answer_as_recorded() {
    let folder = project_path("crates/rrc-tools/chips");
    let mut count = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let script = Script::parse(&text).unwrap();
        for way in [Way::Interpreted, Way::Compiled, Way::Moved] {
            let results = script.run(way).unwrap();
            let ours = script.with_answers(&results);
            for (number, (ours, theirs)) in ours.lines().zip(text.lines()).enumerate() {
                assert_eq!(
                    ours,
                    theirs,
                    "{way:?}, line {} of {}",
                    number + 1,
                    path.display()
                );
            }
            assert!(!results.is_empty());
        }
        count += 1;
    }
    assert!(count > 0);
}
