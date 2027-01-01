//! Runs a game twice, with the interpreter alone and with everything on, and compares every frame.
//! On a difference it goes back a frame and finds the first block that is wrong.

use crate::options::Chosen;
use crate::picture::Picture;
use rrc_core::interp::Cpu;
use rrc_core::machine::Machine;
use rrc_core::player::Player;
use std::path::Path;

pub struct Lockstep {
    plain: Machine,
    fast: Machine,
    input: Player,
    /// The state of both before the running frame.
    before: Vec<u8>,
}

/// Everything that can be seen, heard or saved.
fn result(machine: &mut Machine, state: &mut [u8]) -> (Picture, Vec<i16>) {
    machine.save_state(state);
    let samples = std::mem::take(&mut machine.bus.apu.unit().memory.samples);
    (Picture::of(machine), samples)
}

impl Lockstep {
    /// # Errors
    /// When the file is not a game, or compiled code cannot run here.
    pub fn new(rom: &Path, seed: u64, chosen: Chosen) -> Result<Self, String> {
        let rom = std::fs::read(rom).map_err(|error| error.to_string())?;
        Self::with(&rom, seed, chosen)
    }

    /// The same for a game in memory.
    ///
    /// # Errors
    /// When this is not a game, or compiled code cannot run here.
    pub fn of(rom: &[u8], seed: u64) -> Result<Self, String> {
        Self::with(rom, seed, Chosen::default())
    }

    fn with(rom: &[u8], seed: u64, chosen: Chosen) -> Result<Self, String> {
        let mut plain = Machine::new(rom)?;
        let mut fast = Machine::new(rom)?;
        plain.bus.plain = true;
        plain.bus.ppu.painter().plain = true;
        plain.bus.apu.unit().memory.plain = true;
        fast.start_recompiler()?;
        fast.start_threads(chosen.draws_on_all_cores);
        for machine in [&mut plain, &mut fast] {
            machine.set_options(chosen.options);
        }
        let mut before = vec![0; plain.state_size()];
        plain.save_state(&mut before);
        Ok(Self {
            plain,
            fast,
            input: Player::new(seed),
            before,
        })
    }

    /// Runs `frames` frames, and compiles what was missing after each.
    ///
    /// # Errors
    /// At the first difference, with what is known about it.
    pub fn run(&mut self, frames: u32) -> Result<(), String> {
        let mut states = [vec![0; self.before.len()], vec![0; self.before.len()]];
        for frame in 0..frames {
            let buttons = self.input.next_frame();
            self.plain.run_frame(buttons);
            self.fast.run_frame(buttons);
            let [plain, fast] = &mut states;
            let expected = result(&mut self.plain, plain);
            let got = result(&mut self.fast, fast);
            if plain != fast || got != expected {
                let bytes = (0..plain.len()).filter(|&at| plain[at] != fast[at]);
                let show = |at: usize| format!("{at}: {:02x} is {:02x}", plain[at], fast[at]);
                let bytes: Vec<String> = bytes.map(show).take(40).collect();
                let place = format!(
                    "frame {frame}: the state {bytes:?}, picture {}, sound {}",
                    got.0 == expected.0,
                    got.1 == expected.1
                );
                return Err(format!("{place}\n{}", self.find_block(buttons)));
            }
            std::mem::swap(plain, &mut self.before);
            self.fast.compile_misses()?;
        }
        Ok(())
    }

    /// The share of the instructions that the interpreter did not run, of the main CPU, the SPC700
    /// and a chip in the cartridge. For the SPC700 that includes the waiting that was skipped.
    #[must_use]
    pub fn compiled_shares(&mut self) -> [f64; 3] {
        let (plain, fast) = (&mut self.plain, &mut self.fast);
        let chip = [&mut *fast, plain].map(|machine| machine.bus.cart.chip.interpreted());
        let sound = (
            fast.bus.apu.unit().interpreted,
            plain.bus.apu.unit().interpreted,
        );
        [(fast.interpreted, plain.interpreted), sound, chip.into()].map(|(some, all)| {
            #[allow(clippy::cast_precision_loss, reason = "a share needs no more")]
            let share = some as f64 / all.max(1) as f64;
            1.0 - share
        })
    }

    /// Plays the bad frame again, block by block, from the last state that was the same.
    fn find_block(&mut self, buttons: [u16; 2]) -> String {
        if !(self.plain.load_state(&self.before) && self.fast.load_state(&self.before)) {
            return "the state before it does not load".to_owned();
        }
        self.fast.single_blocks = true;
        for machine in [&mut self.plain, &mut self.fast] {
            machine.bus.joypads.held = buttons;
        }
        let mut last = self.fast.cpu.clone();
        while !self.fast.bus.take_frame_done() {
            self.fast.advance();
            while self.plain.bus.clock.now < self.fast.bus.clock.now {
                self.plain.advance();
            }
            let same_memory = self.plain.bus.space.wram() == self.fast.bus.space.wram();
            let same_time = self.plain.bus.clock.now == self.fast.bus.clock.now;
            if self.plain.cpu != self.fast.cpu || !same_memory || !same_time {
                return self.describe(&last);
            }
            last = self.fast.cpu.clone();
        }
        "every block is right when it runs alone".to_owned()
    }

    fn describe(&self, last: &Cpu) -> String {
        let memory = self.plain.bus.space.wram().iter();
        let other = self.fast.bus.space.wram();
        let bytes: Vec<String> = memory
            .zip(other)
            .enumerate()
            .filter(|(_, (plain, fast))| plain != fast)
            .take(4)
            .map(|(at, (plain, fast))| format!("{at:05x}: {plain:02x} is {fast:02x}"))
            .collect();
        format!(
            "from   {last:x?}\nplain  {:x?} at {}\nfast   {:x?} at {}\nmemory {bytes:?}",
            self.plain.cpu, self.plain.bus.clock.now, self.fast.cpu, self.fast.bus.clock.now
        )
    }
}
