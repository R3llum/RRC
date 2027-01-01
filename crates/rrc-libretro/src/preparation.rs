//! Finds and compiles the code of a game on other threads, while the frontend goes on.

use crate::files::Files;
use rrc_core::launch::{Effort, Prepared, Progress, Saved, prepare};
use rrc_core::ppu::PITCH;
use std::sync::Arc;
use std::thread::JoinHandle;

/// The picture that is shown meanwhile.
const WIDTH: u32 = 256;
const HEIGHT: u32 = 224;
/// The bar, inside a frame that is one pixel wide.
const LEFT: usize = 28;
const LENGTH: usize = 200;
const TOP: usize = 108;
const BOTTOM: usize = 116;
const GRAY: u16 = 0x8410;
const WHITE: u16 = 0xffff;

pub struct Preparation {
    progress: Arc<Progress>,
    thread: JoinHandle<Result<Prepared, String>>,
}

impl Preparation {
    pub fn start(game: Arc<[u8]>, sram: Vec<u8>, files: Option<&Files>) -> Self {
        let saved = files.map_or_else(Saved::default, Files::read);
        let progress = Arc::new(Progress::default());
        let shown = Arc::clone(&progress);
        let work = move || prepare(&game, &sram, &saved, Effort::default(), &progress);
        Self {
            progress: shown,
            thread: std::thread::spawn(work),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits for the result.
    pub fn finish(self) -> Result<Prepared, String> {
        let result = self.thread.join();
        result.unwrap_or_else(|_| Err("the preparation stopped".to_owned()))
    }

    /// Ends the work, for a game that is not played after all.
    pub fn cancel(self) {
        self.progress.cancel();
        drop(self.finish());
    }

    /// A plain bar that shows how far it is.
    pub fn picture(&self) -> (u32, u32, Vec<u16>) {
        let filled = LEFT + self.progress.done() * LENGTH / 1000;
        let mut pixels = vec![0; PITCH * HEIGHT as usize];
        for y in TOP - 2..BOTTOM + 2 {
            let is_edge = !(TOP - 1..=BOTTOM).contains(&y);
            for x in LEFT - 2..LEFT + LENGTH + 2 {
                let is_side = !(LEFT - 1..=LEFT + LENGTH).contains(&x);
                let is_filled = (LEFT..filled).contains(&x) && (TOP..BOTTOM).contains(&y);
                pixels[y * PITCH + x] = match (is_edge || is_side, is_filled) {
                    (true, _) => GRAY,
                    (false, true) => WHITE,
                    (false, false) => 0,
                };
            }
        }
        (WIDTH, HEIGHT, pixels)
    }
}
