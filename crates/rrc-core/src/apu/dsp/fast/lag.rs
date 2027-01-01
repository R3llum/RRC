//! What the voices have made, and nobody has mixed yet.
//!
//! Most registers belong to one voice. When such a register changes, or is read, only that voice has
//! to catch up, and the others stay behind. In the end all of them make what is missing, and only then
//! the voices are added up: the order matters, because each sum has a limit.

use super::super::{
    BEND, CONTROL, DIRECTORY, Dsp, ECHO, ENDED, KEY_OFF, KEY_ON, NOISE, RESET, Ram,
};
use super::join::STEP;
use super::voice::{Span, Work};
use super::volume::add;
use super::{Keys, MOST, Track};
use crate::bits::word;

/// The samples since the last mix.
pub struct Lag {
    /// What each voice has made. The rest is 0.
    outputs: [Track; 8],
    /// How many samples each voice has made.
    made: [usize; 8],
    /// The keys and the noise are known for so many samples.
    known: usize,
    keys: Keys,
    noise: Track,
    /// The volumes that voices had before, in the order of time.
    volumes: Vec<Volumes>,
    /// One bit for each voice: it has written into its output.
    used: u8,
    /// It can be heard.
    heard: u8,
    /// Its key goes on in a known sample.
    pub starts: u8,
    work: Work,
}

/// The volumes of a voice until a sample.
struct Volumes {
    voice: usize,
    end: usize,
    sides: [i8; 2],
}

impl Default for Lag {
    fn default() -> Self {
        Self {
            outputs: [[0; MOST]; 8],
            made: [0; 8],
            known: 0,
            keys: [(0, 0); MOST],
            noise: [0; MOST],
            volumes: Vec::new(),
            used: 0,
            heard: 0,
            starts: 0,
            work: Work::default(),
        }
    }
}

impl Lag {
    /// The volumes of this voice are about to change.
    pub fn keep_volumes(&mut self, voice: usize, sides: [i8; 2]) {
        let end = self.made[voice];
        let is_new = |kept: &Volumes| kept.voice != voice || kept.end != end;
        if end > 0 && self.volumes.iter().all(is_new) {
            self.volumes.push(Volumes { voice, end, sides });
        }
    }

    /// Everything is mixed.
    fn clear(&mut self) {
        for (voice, output) in self.outputs.iter_mut().enumerate() {
            if self.used >> voice & 1 != 0 {
                *output = [0; MOST];
            }
        }
        self.made = [0; 8];
        self.known = 0;
        self.volumes.clear();
        (self.used, self.heard, self.starts) = (0, 0, 0);
    }
}

impl Dsp {
    /// How many samples some voice has made since the last mix.
    #[must_use]
    pub fn most_ahead(&self) -> usize {
        self.lag.made.into_iter().max().unwrap_or(0)
    }

    /// The voices that must have made their samples before this register is written, or read when it
    /// `reports`. None if it is not only about voices.
    #[must_use]
    pub const fn concerns(&self, register: u8, value: u8) -> Option<u8> {
        match register as usize {
            // A key that went on before is among the known ones.
            KEY_ON => Some(value),
            KEY_OFF => Some(value ^ self.registers[KEY_OFF]),
            ENDED => Some(0xff),
            0..0x80 if register & 0x0f < 10 => Some(1 << (register >> 4)),
            _ => None,
        }
    }

    /// Lets these voices make their first `count` samples since the last mix, and does not mix them.
    pub fn run_ahead(&mut self, ram: &Ram, count: usize, mut voices: u8) {
        self.look_ahead(count);
        for voice in (1..8).rev() {
            // A voice that bends another one goes before it.
            voices |= (voices & self.registers[BEND] & 1 << voice) >> 1;
        }
        for voice in 0..8 {
            if voices >> voice & 1 != 0 && self.lag.made[voice] < count {
                self.run_voice(ram, count, voice);
            }
        }
    }

    /// Finds the keys and the noise until this sample.
    fn look_ahead(&mut self, count: usize) {
        let from = self.lag.known;
        if from >= count {
            return;
        }
        // They are looked at in every other sample. After two looks no key waits, and those that go off have
        // released their voices.
        let settled = count.min(from + 4);
        for at in from..settled {
            let keys = self.next_keys();
            self.lag.starts |= keys.0;
            self.lag.keys[at] = keys;
        }
        self.lag.keys[settled..count].fill((0, self.registers[KEY_OFF]));
        self.look_at_keys ^= (count - settled) % 2 != 0;
        self.run_noise(from, count);
        self.lag.known = count;
    }

    /// Steps the noise, and writes down what it is in these samples.
    fn run_noise(&mut self, mut at: usize, count: usize) {
        let is_heard = self.registers[NOISE] != 0;
        let rate = self.registers[CONTROL] & 0x1f;
        while at < count {
            let until = self.counter.after(at + 1).until(rate);
            let end = until.map_or(count, |until| (at + until).min(count));
            if is_heard {
                self.lag.noise[at..end].fill(self.noise.cast_signed() << 1);
            }
            if end == count {
                return;
            }
            self.step_noise();
            self.lag.noise[end] = self.noise.cast_signed() << 1;
            at = end + 1;
        }
    }

    /// Lets one voice make its samples until this one.
    fn run_voice(&mut self, ram: &Ram, count: usize, index: usize) {
        let bit = 1 << index;
        let registers = &self.registers;
        let on = |register: usize| registers[register] & bit != 0;
        let is_bent = index > 0 && on(BEND);
        let lag = &mut self.lag;
        let from = std::mem::replace(&mut lag.made[index], count);
        let voice = &mut self.voices[index];
        let own = &registers.as_chunks().0[index];
        let directory = word(0, registers[DIRECTORY]);
        let work = (&mut lag.work, &mut self.blocks);
        if voice.is_silent() && !is_bent && !starts(&lag.keys[from..count], bit) {
            if voice.run_silent((ram, directory, own), count - from, work) {
                self.registers[ENDED] |= bit;
            }
            self.registers[16 * index + 8..][..2].fill(0);
            return;
        }
        let bends_next = index < 7 && registers[BEND] >> (index + 1) & 1 != 0;
        let (before, outputs) = lag.outputs.split_at_mut(index);
        let output = &mut outputs[0];
        let span = Span {
            ram,
            registers: own,
            directory,
            counter: self.counter.after(1),
            bend: before.last().filter(|_| is_bent),
            noise: on(NOISE).then_some(&lag.noise),
            reset: registers[CONTROL] & RESET != 0,
            keys: &lag.keys,
            key: bit,
            releases: on(KEY_OFF),
            is_quiet: own[0] | own[1] == 0 && !bends_next,
        };
        let report = voice.run_many(&span, from..count, work, output);
        lag.used |= bit;
        lag.heard |= if report.is_heard { bit } else { 0 };
        self.registers[16 * index + 8] = report.envelope;
        self.registers[16 * index + 9] = output[count - 1].to_be_bytes()[0];
        match report.ended {
            Some(true) => self.registers[ENDED] |= bit,
            Some(false) => self.registers[ENDED] &= !bit,
            None => {}
        }
    }

    /// Adds up all voices, and those that have an echo, which have made so many samples.
    pub(super) fn mix_voices(&mut self, count: usize, sums: &mut [[Track; 2]; 2]) {
        let steps = count.next_multiple_of(STEP);
        let lag = &self.lag;
        for (index, output) in lag.outputs.iter().enumerate() {
            if lag.heard >> index & 1 == 0 {
                continue;
            }
            let has_echo = self.registers[ECHO] >> index & 1 != 0;
            let sums = &mut sums[..if has_echo { 2 } else { 1 }];
            let mut from = 0;
            for kept in lag.volumes.iter().filter(|kept| kept.voice == index) {
                add_part(sums, output, from..kept.end, kept.sides);
                from = kept.end;
            }
            let volumes = self.volumes(index);
            if from == 0 {
                add_steps(sums, &output[..steps], volumes);
            } else {
                add_part(sums, output, from..count, volumes);
            }
        }
        self.lag.clear();
    }

    pub(in super::super) const fn volumes(&self, voice: usize) -> [i8; 2] {
        let own = 16 * voice;
        [
            self.registers[own].cast_signed(),
            self.registers[own + 1].cast_signed(),
        ]
    }
}

/// The key goes on in one of these samples. The first two say it all.
fn starts(keys: &[(u8, u8)], key: u8) -> bool {
    keys.iter().take(2).any(|(on, _)| on & key != 0)
}

/// Adds only these samples.
fn add_part(
    sums: &mut [[Track; 2]],
    output: &Track,
    samples: std::ops::Range<usize>,
    volumes: [i8; 2],
) {
    let mut part = [0; MOST];
    part[samples.clone()].copy_from_slice(&output[samples]);
    add_steps(sums, &part, volumes);
}

fn add_steps(sums: &mut [[Track; 2]], output: &[i16], volumes: [i8; 2]) {
    for sum in sums {
        for (side, volume) in sum.iter_mut().zip(volumes) {
            add(&mut side[..output.len()], output, volume);
        }
    }
}
