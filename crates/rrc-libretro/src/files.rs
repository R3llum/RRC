//! The two files that RRC keeps for each game, in `<save directory>/rrc/`.

use rrc_core::cache::hash_of;
use rrc_core::cart::without_copier_header;
use rrc_core::launch::Saved;

use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

/// Where the files of one game are.
pub struct Files {
    log: PathBuf,
    code: PathBuf,
}

impl Files {
    pub fn new(save_directory: &Path, game: &[u8]) -> Self {
        let mut name = String::new();
        for byte in hash_of(without_copier_header(game)) {
            // Writing to a string cannot fail.
            let _ = write!(name, "{byte:02x}");
        }
        let start = save_directory.join("rrc").join(name);
        Self {
            log: start.with_extension("miss"),
            code: start.with_extension("cache"),
        }
    }

    pub fn read(&self) -> Saved {
        Saved {
            code: fs::read(&self.code).ok(),
            log: fs::read_to_string(&self.log).ok(),
        }
    }
}

/// Writes a file under another name first, so that there is never half a file.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path)
}

pub enum Job {
    /// A new file with compiled code.
    Code(Vec<u8>),
    /// More lines for the miss log.
    Log(String),
}

/// The thread that writes, so that the game never waits for the card.
pub struct Writer {
    sender: Sender<Job>,
    thread: JoinHandle<()>,
}

impl Writer {
    /// `log` is what the miss log holds now.
    pub fn start(files: Files, log: String) -> Self {
        let (sender, receiver) = channel();
        let thread = std::thread::spawn(move || write_all(&files, log, &receiver));
        Self { sender, thread }
    }

    pub fn send(&self, job: Job) {
        // It fails only when the thread is gone. The game goes on without files.
        let _ = self.sender.send(job);
    }

    /// Waits until everything is written.
    pub fn finish(self) {
        drop(self.sender);
        let _ = self.thread.join();
    }
}

fn write_all(files: &Files, mut text: String, jobs: &Receiver<Job>) {
    let mut failed = false;
    for job in jobs {
        let result = match job {
            Job::Code(code) => replace(&files.code, &code),
            Job::Log(lines) => {
                text += &lines;
                replace(&files.log, text.as_bytes())
            }
        };
        if let Err(error) = result
            && !failed
        {
            eprintln!("RRC cannot save its files: {error}");
            failed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrc_core::cache::log;
    use rrc_core::recomp::key::{Key, Mode};
    use rrc_core::recomp::misses::Miss;

    #[test]
    fn what_the_writer_gets_is_in_the_files() {
        let folder = std::env::temp_dir().join(format!("rrc-test-{}", std::process::id()));
        let files = || Files::new(&folder, &[1, 2, 3]);
        let saved = files().read();
        assert!(saved.log.is_none() && saved.code.is_none());
        let miss = |pc| Miss {
            key: Key::new(0, pc, Mode(0)),
            runs: Vec::new(),
        };
        let writer = Writer::start(files(), log::write(&[miss(1)]));
        writer.send(Job::Code(vec![5, 6]));
        writer.send(Job::Log(log::write(&[miss(2)])));
        writer.send(Job::Log(log::write(&[miss(3)])));
        writer.finish();
        let saved = files().read();
        assert_eq!(saved.code, Some(vec![5, 6]));
        assert_eq!(log::read(&saved.log.unwrap()), [miss(1), miss(2), miss(3)]);
        assert_eq!(fs::read_dir(folder.join("rrc")).unwrap().count(), 2);
        fs::remove_dir_all(folder).unwrap();
    }
}
