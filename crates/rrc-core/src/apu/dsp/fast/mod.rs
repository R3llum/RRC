//! The fast version of the DSP: one voice after the other, over many samples. The plain version,
//! `Dsp::run`, is the reference and gives the same.
//!
//! Between two calls no register changes, and nothing that the DSP reads in memory. Whoever wants
//! to change such a thing lets the DSP catch up first. `reach` tells what that is. If it is only about
//! some voices, only they catch up: see `lag`.

mod blocks;
mod echo;
#[allow(unsafe_code, reason = "NEON reads and writes through pointers")]
mod join;
mod lag;
pub mod reach;
mod voice;
#[allow(unsafe_code, reason = "NEON reads and writes through pointers")]
mod volume;

use super::{CONTROL, Dsp, ECHO_VOLUME, MUTE, Ram, VOLUME};
pub use blocks::Blocks;
use join::STEP;
pub use lag::Lag;
use volume::add;

/// The most samples that are made at once.
pub const MOST: usize = 128;

/// Samples of one voice, or of one side.
pub type Track = [i16; MOST];

/// The keys that change in each sample: the voices to start, and to release.
pub type Keys = [(u8, u8); MOST];

impl Dsp {
    /// Makes `count` samples, left and right in turn. The ring of the echo and what the voices read
    /// may only be in the same place when `count` is 1.
    pub fn run_many(&mut self, ram: &mut Ram, count: usize, samples: &mut Vec<i16>) {
        for start in (0..count).step_by(MOST) {
            self.run_some(ram, (count - start).min(MOST), samples);
        }
    }

    fn run_some(&mut self, ram: &mut Ram, count: usize, samples: &mut Vec<i16>) {
        self.run_ahead(ram, count, 0xff);
        let mut sums = [[[0; MOST]; 2]; 2];
        self.mix_voices(count, &mut sums);
        let [mixed, sent] = &sums;
        let mut heard = [[0; MOST + STEP]; 2];
        self.run_echo_many(ram, count, sent, &mut heard);
        self.counter = self.counter.after(count);
        if self.registers[CONTROL] & MUTE != 0 {
            samples.resize(samples.len() + 2 * count, 0);
            return;
        }
        let steps = count.next_multiple_of(STEP);
        let mut both = [[0; MOST]; 2];
        for side in 0..2 {
            let volume = |register: usize| self.registers[register].cast_signed();
            let sum = &mut both[side][..steps];
            add(sum, &mixed[side], volume(VOLUME[side]));
            add(sum, &heard[side], volume(ECHO_VOLUME[side]));
        }
        let start = samples.len();
        samples.resize(start + 2 * count, 0);
        let [left, right] = both.each_ref().map(|side| &side[..count]);
        let pairs = samples[start..].as_chunks_mut().0.iter_mut();
        for (pair, (&left, &right)) in pairs.zip(left.iter().zip(right)) {
            *pair = [left, right];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DIRECTORY, Dsp};
    use super::reach::FIRST;
    use super::*;
    use crate::state::{Field, State};

    struct Random(u32);

    impl Random {
        fn byte(&mut self) -> u8 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0.to_be_bytes()[0]
        }

        /// Writes a random register, but starts voices and moves the echo less often than the rest.
        fn write(&mut self, dsp: &mut Dsp) {
            let register = self.byte() & 0x7f;
            let is_rare = matches!(usize::from(register), CONTROL | DIRECTORY | 0x6d | 0x7d);
            // Half of the volumes are 0, because what nobody hears takes a shorter way. Half of the rings
            // have only one place.
            let is_volume = register & 0x0e == 0 || matches!(register, 0x0d | 0x2c | 0x3c);
            let value = if (is_volume || register == 0x7d) && self.byte() < 128 {
                0
            } else {
                self.byte()
            };
            if !is_rare || self.byte() < 32 {
                dsp.write(register, value);
            }
        }
    }

    fn state(dsp: &mut Dsp) -> Vec<u8> {
        let mut measure = State::measure();
        dsp.transfer(&mut measure);
        let mut bytes = vec![0; measure.size()];
        dsp.transfer(&mut State::save(&mut bytes));
        bytes
    }

    #[test]
    fn it_does_the_same_as_the_plain_version_whatever_the_registers_hold() {
        for seed in 0..60 {
            let mut random = Random(seed);
            let mut plain = Dsp::default();
            let mut fast = Dsp::default();
            let mut memory: Box<Ram> = Box::new([0; 0x1_0000]);
            memory.fill_with(|| random.byte());
            let mut other = memory.clone();
            for round in 0..400 {
                for _ in 0..random.byte() % 8 {
                    let same = Random(random.0);
                    random.write(&mut plain);
                    Random(same.0).write(&mut fast);
                }
                let count = usize::from(random.byte() % 160) + 1;
                let expected: Vec<i16> = (0..count).flat_map(|_| plain.run(&mut memory)).collect();
                let mut got = Vec::new();
                let mut left = count;
                while left > 0 {
                    let now = left.min(MOST);
                    let mut pages = [0; FIRST + 64];
                    fast.reach(&other, &mut pages);
                    let tangled = fast.is_tangled(&other, &pages, now);
                    let now = if tangled { 1 } else { now };
                    for _ in 0..random.byte() % 3 {
                        // Some voices go ahead, and some of those once more.
                        let ahead = usize::from(random.byte()) % (now + 1);
                        fast.run_ahead(&other, ahead, random.byte());
                    }
                    fast.run_many(&mut other, now, &mut got);
                    left -= now;
                }
                assert!(got == expected, "sound, seed {seed}, round {round}");
                assert!(memory == other, "memory, seed {seed}, round {round}");
                assert!(
                    state(&mut plain) == state(&mut fast),
                    "seed {seed}, round {round}"
                );
            }
        }
    }

    #[test]
    fn a_write_that_does_nothing_leaves_everything_as_it_was() {
        let mut random = Random(5);
        let mut dsp = Dsp::default();
        let mut memory: Box<Ram> = Box::new([0; 0x1_0000]);
        for round in 0..200 {
            random.write(&mut dsp);
            dsp.write(0x4c, if round % 3 == 0 { random.byte() } else { 0 });
            for _ in 0..random.byte() % 4 {
                dsp.run(&mut memory);
            }
            for register in 0..=0xff {
                for value in [0, dsp.read(register), random.byte()] {
                    if !dsp.changes(register, value) {
                        let before = state(&mut dsp);
                        dsp.write(register, value);
                        assert!(before == state(&mut dsp), "{register:02x}, round {round}");
                    }
                }
            }
        }
    }

    #[test]
    fn no_keys_after_no_keys_do_nothing() {
        let mut dsp = Dsp::default();
        assert!(!dsp.changes(0x4c, 0));
        dsp.write(0x4c, 1);
        assert!(dsp.changes(0x4c, 1) && dsp.changes(0x4c, 0));
        dsp.write(0x4c, 0);
        assert!(!dsp.changes(0x4c, 0));
    }
}
