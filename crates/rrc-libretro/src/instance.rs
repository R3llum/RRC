//! The single core instance that libretro needs.

use crate::calendar::{self, SavedClock};
use crate::callbacks::{Callbacks, Choice};
use crate::ffi;
use crate::files::{Files, Job, Writer};
use crate::preparation::Preparation;
use rrc_core::cache::log;
use rrc_core::chips::Chip;
use rrc_core::chips::sdd1::Packed;
use rrc_core::launch::Prepared;
use rrc_core::machine::Machine;
use rrc_core::recomp::misses::Miss;
use rrc_core::{MAX_HEIGHT, MAX_WIDTH};
use std::ffi::c_uint;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Clocks in a second, and in an average frame.
const NTSC: (f64, f64) = (21_477_272.0, 357_366.0);
const PAL: (f64, f64) = (21_281_370.0, 425_568.0);
const SAMPLE_RATE: f64 = 32_040.0;
/// Samples in a frame, left and right, while there is no game to hear.
const SILENCE: [i16; 2 * 534] = [0; 2 * 534];
/// How often new entry points go to the miss log: about every 10 seconds.
const LOG_FRAMES: u32 = 600;

/// Where the recompiler is.
enum Stage {
    /// The interpreter runs everything.
    Off,
    /// The game is loaded. The work begins with the first frame, when the battery memory is there.
    Loaded(Choice),
    Preparing(Preparation, Option<Files>),
    /// The game runs, and the writer notes what was missing.
    Playing(Option<Writer>),
}

pub struct Instance {
    pub callbacks: Callbacks,
    pub machine: Option<Machine>,
    /// The game, for a reset.
    file: Option<Arc<[u8]>>,
    stage: Stage,
    frames: u32,
    clock: SavedClock,
}

static INSTANCE: Mutex<Instance> = Mutex::new(Instance {
    callbacks: Callbacks {
        environment: None,
        video: None,
        audio: None,
        input_poll: None,
        input_state: None,
    },
    machine: None,
    file: None,
    stage: Stage::Off,
    frames: 0,
    clock: SavedClock::new(),
});

pub fn instance() -> MutexGuard<'static, Instance> {
    INSTANCE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Instance {
    pub fn is_pal(&self) -> bool {
        self.machine
            .as_ref()
            .is_some_and(|machine| machine.bus.cart.pal)
    }

    pub fn av_info(&self) -> ffi::AvInfo {
        let (second, frame) = if self.is_pal() { PAL } else { NTSC };
        ffi::AvInfo {
            geometry: ffi::Geometry {
                base_width: 256,
                base_height: 224,
                max_width: MAX_WIDTH,
                max_height: MAX_HEIGHT,
                aspect_ratio: 4.0 / 3.0,
            },
            timing: ffi::Timing {
                fps: second / frame,
                sample_rate: SAMPLE_RATE,
            },
        }
    }

    pub fn load(&mut self, file: &[u8]) -> bool {
        self.unload();
        if !self.callbacks.prepare() {
            return false;
        }
        self.machine = Machine::new(file).ok();
        if let Some(machine) = &mut self.machine {
            if self.callbacks.threads() {
                machine.start_threads(self.callbacks.draws_on_all_cores());
            }
            machine.set_options(self.callbacks.options());
            if let Chip::Missing(name) = machine.bus.cart.chip {
                let text = format!("This game needs the chip {name}, which RRC does not have yet");
                self.callbacks.tell(&text);
            }
        }
        self.file = Some(file.into());
        self.stage = Stage::Loaded(self.callbacks.choice());
        self.machine.is_some()
    }

    pub fn unload(&mut self) {
        self.save_misses();
        match std::mem::replace(&mut self.stage, Stage::Off) {
            Stage::Preparing(preparation, _) => preparation.cancel(),
            Stage::Playing(Some(writer)) => writer.finish(),
            Stage::Off | Stage::Loaded(_) | Stage::Playing(None) => {}
        }
        self.machine = None;
        self.file = None;
        self.clock = SavedClock::new();
    }

    pub fn reset(&mut self) {
        if let (Some(machine), Some(file)) = (&mut self.machine, &self.file) {
            // The same file was a game before, so this cannot fail.
            let _ = machine.restart(file);
        }
    }

    pub fn run(&mut self) {
        if self.is_preparing() {
            return;
        }
        let Some(machine) = &mut self.machine else {
            return;
        };
        if let Some(clock) = machine.bus.cart.chip.calendar() {
            self.clock.update(clock, calendar::now());
        }
        if self.callbacks.has_new_options() {
            machine.set_options(self.callbacks.options());
        }
        let hidden = !self.callbacks.wants_picture();
        machine.bus.ppu.hide(hidden);
        machine.run_frame(self.callbacks.buttons());
        let painter = machine.bus.ppu.finished();
        // A picture that nobody saw stays changed until it is shown.
        let same = hidden || !painter.take_changed();
        let (width, height, _) = painter.picture();
        if !(same && self.callbacks.repeat((width, height))) {
            self.callbacks.show(painter.picture());
        }
        let samples = &mut machine.bus.apu.unit().memory.samples;
        self.callbacks.play(samples);
        samples.clear();
        self.frames += 1;
        if self.frames.is_multiple_of(LOG_FRAMES) {
            self.save_misses();
        }
    }

    /// Goes on with the work before the game. While that lasts, it shows how far it is.
    fn is_preparing(&mut self) -> bool {
        match std::mem::replace(&mut self.stage, Stage::Off) {
            Stage::Loaded(Choice::Off) | Stage::Off => false,
            Stage::Loaded(choice) => {
                self.start_preparation(choice);
                self.is_preparing()
            }
            Stage::Preparing(preparation, files) if !preparation.is_finished() => {
                self.callbacks.buttons();
                let (width, height, pixels) = preparation.picture();
                self.callbacks.show((width, height, &pixels));
                self.callbacks.play(&SILENCE);
                self.stage = Stage::Preparing(preparation, files);
                true
            }
            Stage::Preparing(preparation, files) => {
                let result = preparation.finish();
                self.start_game(result, files);
                false
            }
            Stage::Playing(writer) => {
                self.stage = Stage::Playing(writer);
                false
            }
        }
    }

    fn start_preparation(&mut self, choice: Choice) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let directory = self.callbacks.save_directory();
        let files = directory.map(|directory| Files::new(&directory, &file));
        let sram = self.sram().to_vec();
        let preparation = Preparation::start(file, sram, files.as_ref());
        if choice == Choice::Wait {
            let result = preparation.finish();
            self.start_game(result, files);
        } else {
            self.stage = Stage::Preparing(preparation, files);
        }
    }

    /// Gives the machine its compiled code.
    fn start_game(&mut self, result: Result<Prepared, String>, files: Option<Files>) {
        let Some(machine) = &mut self.machine else {
            return;
        };
        let started = result.and_then(|prepared| {
            machine.start_recompiler()?;
            machine.add(&prepared.pieces)?;
            machine.bus.cart.unpack_early(&prepared.packed);
            Ok(prepared)
        });
        match started {
            Ok(prepared) => {
                self.stage = Stage::Playing(files.map(|files| start_writer(files, prepared)));
            }
            Err(error) => {
                let text = format!("RRC runs without its recompiler: {error}");
                self.callbacks.tell(&text);
            }
        }
    }

    /// Hands the places where compiled code was missing to the writer.
    fn save_misses(&mut self) {
        if let (Some(machine), Stage::Playing(Some(writer))) = (&mut self.machine, &self.stage) {
            let (misses, packed) = (machine.take_misses(), machine.take_packed());
            if !(misses.is_empty() && packed.is_empty()) {
                writer.send(Job::Log(lines(&misses, &packed)));
            }
        }
    }

    /// The battery memory. The frontend saves it and puts it back.
    pub fn sram(&mut self) -> &mut [u8] {
        match &mut self.machine {
            Some(machine) => machine.bus.cart.sram.bytes_mut(),
            None => &mut [],
        }
    }

    /// The clock of the cartridge, which the frontend saves too. Empty when there is none.
    pub fn saved_clock(&mut self) -> &mut [u8] {
        let chip = self
            .machine
            .as_mut()
            .map(|machine| &mut machine.bus.cart.chip);
        match chip.and_then(Chip::calendar) {
            Some(_) => &mut self.clock.bytes,
            None => &mut [],
        }
    }

    /// One of the memories that a frontend saves.
    pub fn memory(&mut self, id: c_uint) -> &mut [u8] {
        match id {
            ffi::MEMORY_SAVE_RAM => self.sram(),
            ffi::MEMORY_RTC => self.saved_clock(),
            _ => &mut [],
        }
    }
}

/// Everything that a game needs, as the miss log has it.
fn lines(misses: &[Miss], packed: &[Packed]) -> String {
    log::write(misses) + &log::write_packed(packed)
}

/// Saves what is new since the last launch.
fn start_writer(files: Files, prepared: Prepared) -> Writer {
    let writer = Writer::start(files, lines(&prepared.misses, &prepared.packed));
    if let Some(code) = prepared.code {
        writer.send(Job::Code(code));
        // Writes the log too, which after exploring does not exist yet.
        writer.send(Job::Log(String::new()));
    }
    writer
}
