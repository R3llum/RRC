//! The DSP: mixes eight voices and an echo, 32,000 times a second.
//!
//! The chip spreads the work for a sample over 32 cycles. Here a sample is made at once, so a
//! register that changes in between counts from the next sample on.
//!
//! Follows ares, `ares/sfc/dsp/dsp.cpp`, `misc.cpp`, `echo.cpp` and `memory.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

mod counter;
mod echo;
pub mod fast;
mod gauss;
mod voice;

use crate::bits::{byte, word};
use crate::state::{Field, State};
use counter::Counter;
use echo::Echo;
use voice::{Input, Voice};

/// The 64 KB of memory that the DSP shares with the SPC700.
pub type Ram = [u8; 0x1_0000];

const VOLUME: [usize; 2] = [0x0c, 0x1c];
const ECHO_VOLUME: [usize; 2] = [0x2c, 0x3c];
const KEY_ON: usize = 0x4c;
const KEY_OFF: usize = 0x5c;
const CONTROL: usize = 0x6c;
const ENDED: usize = 0x7c;
const BEND: usize = 0x2d;
const NOISE: usize = 0x3d;
const ECHO: usize = 0x4d;
const DIRECTORY: usize = 0x5d;
/// Bits of `CONTROL`. The low five are the rate of the noise.
const READ_ONLY_ECHO: u8 = 0x20;
const MUTE: u8 = 0x40;
const RESET: u8 = 0x80;

pub struct Dsp {
    registers: [u8; 128],
    voices: [Voice; 8],
    echo: Echo,
    counter: Counter,
    noise: u16,
    /// Keys are looked at in every other sample.
    look_at_keys: bool,
    /// Voices to start, until they have been.
    keys_waiting: u8,
    keys_on: u8,
    /// These are only for the fast version, and no part of the state.
    blocks: fast::Blocks,
    lag: fast::Lag,
}

impl Default for Dsp {
    fn default() -> Self {
        let mut registers = [0; 128];
        registers[CONTROL] = RESET | MUTE | READ_ONLY_ECHO;
        Self {
            registers,
            voices: [Voice::default(); 8],
            echo: Echo::default(),
            counter: Counter::default(),
            noise: 0x4000,
            look_at_keys: true,
            keys_waiting: 0,
            keys_on: 0,
            blocks: fast::Blocks::default(),
            lag: fast::Lag::default(),
        }
    }
}

impl Dsp {
    #[must_use]
    pub const fn read(&self, register: u8) -> u8 {
        self.registers[(register & 0x7f) as usize]
    }

    /// The DSP itself writes this register: the envelope and the output of each voice, and which
    /// samples ended.
    pub const fn reports(&self, register: u8) -> bool {
        matches!(register & 0x0f, 8 | 9) || register & 0x7f == 0x7c
    }

    /// Writing this value does something. A key on does even when it is there already, but no keys at all
    /// after no keys do nothing, and many programs write that all the time.
    pub const fn changes(&self, register: u8, value: u8) -> bool {
        register < 0x80
            && (register as usize == KEY_ON && value != 0
                || self.reports(register)
                || self.registers[register as usize] != value)
    }

    /// Registers from `$80` on cannot be written.
    pub fn write(&mut self, register: u8, value: u8) {
        let index = register as usize;
        match index {
            0x80.. => {}
            // Any write clears it.
            ENDED => self.registers[ENDED] = 0,
            KEY_ON => {
                self.registers[KEY_ON] = value;
                self.keys_waiting = value;
            }
            _ => {
                if register & 0x0e == 0 {
                    let voice = index >> 4;
                    self.lag.keep_volumes(voice, self.volumes(voice));
                }
                self.registers[index] = value;
            }
        }
    }

    /// Makes one sample, left and right. This is the plain version. `fast` has the other one.
    pub fn run(&mut self, ram: &mut Ram) -> [i16; 2] {
        let (keys_on, keys_off) = self.next_keys();
        self.counter.step();
        if self.counter.fires(self.registers[CONTROL] & 0x1f) {
            self.step_noise();
        }
        let (mixed, sent) = self.run_voices(ram, keys_on, keys_off);
        let heard = self.run_echo(ram, sent);
        let muted = self.registers[CONTROL] & MUTE != 0;
        [0, 1].map(|side| {
            let voices = low_half((mixed[side] * self.signed(VOLUME[side])) >> 7);
            let echo = low_half((heard[side] * self.signed(ECHO_VOLUME[side])) >> 7);
            let sum = clamp(voices + echo);
            if muted {
                0
            } else {
                i16::try_from(sum).unwrap_or(0)
            }
        })
    }

    const fn step_noise(&mut self) {
        let bit = (self.noise ^ self.noise >> 1) & 1;
        self.noise = self.noise >> 1 | bit << 14;
    }

    /// The voices to start and to release, one bit for each.
    fn next_keys(&mut self) -> (u8, u8) {
        self.look_at_keys = !self.look_at_keys;
        if !self.look_at_keys {
            return (0, 0);
        }
        self.keys_waiting &= !self.keys_on;
        self.keys_on = self.keys_waiting;
        (self.keys_on, self.registers[KEY_OFF])
    }

    /// Runs all voices. Gives their sum, and the sum of those that have an echo.
    fn run_voices(&mut self, ram: &Ram, keys_on: u8, keys_off: u8) -> ([i32; 2], [i32; 2]) {
        let (mut mixed, mut sent) = ([0; 2], [0; 2]);
        let mut before = 0;
        for index in 0..8 {
            let bit = 1 << index;
            let on = |register: usize| self.registers[register] & bit != 0;
            let input = Input {
                ram,
                registers: &self.registers.as_chunks().0[index],
                directory: word(0, self.registers[DIRECTORY]),
                counter: &self.counter,
                bend: (index > 0 && on(BEND)).then_some(before),
                noise: on(NOISE).then(|| low_half(i32::from(self.noise) << 1)),
                reset: self.registers[CONTROL] & RESET != 0,
                key_on: keys_on & bit != 0,
                key_off: keys_off & bit != 0,
            };
            let output = self.voices[index].run(&input);
            let amounts = [0, 1].map(|side| (output.sample * self.signed(16 * index + side)) >> 7);
            let has_echo = on(ECHO);
            mixed = add(mixed, amounts);
            if has_echo {
                sent = add(sent, amounts);
            }
            before = output.sample;
            self.report(index, &output);
        }
        (mixed, sent)
    }

    /// Writes what the SPC700 can read about a voice.
    const fn report(&mut self, index: usize, output: &voice::Output) {
        let bit = 1 << index;
        self.registers[16 * index + 8] = output.envelope;
        self.registers[16 * index + 9] = byte(output.sample.cast_unsigned(), 1);
        if output.started {
            self.registers[ENDED] &= !bit;
        } else if output.ended {
            self.registers[ENDED] |= bit;
        }
    }

    const fn echo_is_read_only(&self) -> bool {
        self.registers[CONTROL] & READ_ONLY_ECHO != 0
    }

    fn signed(&self, register: usize) -> i32 {
        i32::from(self.registers[register].cast_signed())
    }
}

/// Adds to both sides.
fn add(sums: [i32; 2], amounts: [i32; 2]) -> [i32; 2] {
    [0, 1].map(|side| clamp(sums[side] + amounts[side]))
}

/// Limits a value to 16 bits.
fn clamp(value: i32) -> i32 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// Keeps the low 16 bits.
fn low_half(value: i32) -> i32 {
    let [low, high, ..] = value.to_le_bytes();
    i32::from(i16::from_le_bytes([low, high]))
}

fn read_word(ram: &Ram, address: u16) -> u16 {
    let next = address.wrapping_add(1);
    word(ram[usize::from(address)], ram[usize::from(next)])
}

impl Field for Dsp {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.registers,
            &mut self.voices,
            &mut self.echo,
            &mut self.counter,
            &mut self.noise,
            &mut self.look_at_keys,
            &mut self.keys_waiting,
            &mut self.keys_on,
        ]);
    }
}
