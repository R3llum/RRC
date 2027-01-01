//! One of the eight voices: reads a compressed sample from memory and plays it at some pitch.
//!
//! Follows ares, `ares/sfc/dsp/voice.cpp`, `brr.cpp` and `envelope.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::counter::Counter;
use super::{Ram, clamp, gauss, low_half, read_word};
use crate::state::{Field, State};

/// Samples between a key on and the first sound.
pub(super) const KEY_ON_DELAY: u8 = 5;
/// Four samples of the source, in the fixed point of `position`.
pub(super) const FOUR_SAMPLES: u16 = 0x4000;
/// Bytes of a block: a header, then 16 samples of 4 bits.
pub(super) const BLOCK: u16 = 9;
pub(super) const LAST_BLOCK: u8 = 1;
pub(super) const LOOPS: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Release,
    Attack,
    Decay,
    Sustain,
}

#[derive(Clone, Copy, Debug)]
pub struct Voice {
    /// The last 12 samples of the source. The next one goes to `write_at`.
    pub(super) samples: [i16; 12],
    pub(super) write_at: u8,
    /// Where the output is between the samples, in 4096ths.
    pub(super) position: u16,
    pub(super) block: u16,
    /// The next pair of bytes in the block, from 1 to 7.
    pub(super) offset: u16,
    pub(super) key_on: u8,
    pub(super) phase: Phase,
    pub(super) envelope: u16,
    /// The envelope before its limits. Only a rising gain in two steps looks at it.
    pub(super) raw_envelope: i32,
    /// Only for the fast version, and no part of the state: see `Blocks::decode`.
    pub(super) known_at: u16,
}

/// The registers of a voice, and some that are not its own.
pub type Registers = [u8; 16];

/// What a voice needs to know for one sample.
pub struct Input<'a> {
    pub ram: &'a Ram,
    pub registers: &'a Registers,
    /// The table of sample addresses.
    pub directory: u16,
    pub counter: &'a Counter,
    /// The output of the voice before, if it bends the pitch of this one.
    pub bend: Option<i32>,
    /// The noise, if this voice plays it.
    pub noise: Option<i32>,
    pub reset: bool,
    pub key_on: bool,
    pub key_off: bool,
}

pub struct Output {
    pub sample: i32,
    pub envelope: u8,
    /// The sample ended, or began its loop again.
    pub ended: bool,
    /// A key on just took effect.
    pub started: bool,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            samples: [0; 12],
            write_at: 0,
            known_at: 0,
            position: 0,
            block: 0,
            offset: 1,
            key_on: 0,
            phase: Phase::Release,
            envelope: 0,
            raw_envelope: 0,
        }
    }
}

impl Voice {
    /// Runs the voice for one sample of the output.
    pub fn run(&mut self, input: &Input) -> Output {
        let next_block = self.next_block(input.ram, input.directory, input.registers);
        let mut header = input.ram[usize::from(self.block)];
        let mut pitch = self.pitch(input);
        if self.key_on > 0 {
            if self.key_on == KEY_ON_DELAY {
                (self.block, self.offset, self.write_at) = (next_block, 1, 0);
                header = 0;
            }
            (self.envelope, self.raw_envelope) = (0, 0);
            self.key_on -= 1;
            // The last three samples of the delay already fill the buffer.
            self.position = if self.key_on & 3 != 0 {
                FOUR_SAMPLES
            } else {
                0
            };
            pitch = 0;
        }
        let source = input.noise.unwrap_or_else(|| self.interpolate());
        let sample = (source * i32::from(self.envelope)) >> 11 & !1;
        let [envelope, _] = (self.envelope >> 4).to_le_bytes();

        self.change_phase(input, header);
        if self.key_on == 0 {
            self.run_envelope(input);
        }
        let mut ended = false;
        if self.position >= FOUR_SAMPLES {
            ended = self.decode(input.ram, header, next_block);
        }
        self.position = ((self.position & (FOUR_SAMPLES - 1)) + pitch).min(0x7fff);
        Output {
            sample,
            envelope,
            ended,
            started: self.key_on == KEY_ON_DELAY,
        }
    }

    /// The block to start with, or to go on with after the last one.
    pub(super) fn next_block(&self, ram: &Ram, directory: u16, registers: &Registers) -> u16 {
        let entry = directory.wrapping_add(u16::from(registers[4]) << 2);
        let loops = if self.key_on == 0 { 2 } else { 0 };
        read_word(ram, entry.wrapping_add(loops))
    }

    fn pitch(&self, input: &Input) -> u16 {
        let pitch = pitch(input.registers);
        input.bend.map_or(pitch, |bend| bent(pitch, bend))
    }

    fn interpolate(&self) -> i32 {
        let [fraction, _] = (self.position >> 4).to_le_bytes();
        let first = usize::from(self.write_at) + usize::from(self.position >> 12);
        join(
            &[0, 1, 2, 3].map(|index| self.samples[(first + index) % 12]),
            fraction,
        )
    }

    pub(super) fn change_phase(&mut self, input: &Input, header: u8) {
        if input.reset || header & (LAST_BLOCK | LOOPS) == LAST_BLOCK {
            self.phase = Phase::Release;
            self.envelope = 0;
        }
        if input.key_off {
            self.phase = Phase::Release;
        }
        if input.key_on {
            self.key_on = KEY_ON_DELAY;
            self.phase = Phase::Attack;
        }
    }

    pub(super) fn run_envelope(&mut self, input: &Input) {
        if self.phase == Phase::Release {
            self.envelope = self.envelope.saturating_sub(8);
            return;
        }
        let [control, sustain, gain] = [5, 6, 7].map(|index| input.registers[index]);
        let (envelope, rate) = self.next_envelope(input.registers);
        let level = if control & 0x80 != 0 { sustain } else { gain } >> 5;
        if self.phase == Phase::Decay && envelope >> 8 == i32::from(level) {
            self.phase = Phase::Sustain;
        }
        self.raw_envelope = envelope;
        let limited = envelope.clamp(0, 0x7ff);
        if limited != envelope && self.phase == Phase::Attack {
            self.phase = Phase::Decay;
        }
        if input.counter.fires(rate) {
            self.envelope = u16::try_from(limited).unwrap_or(0);
        }
    }

    /// The next envelope, before its limits, and the rate at which it steps now.
    pub(super) fn next_envelope(&self, registers: &Registers) -> (i32, u8) {
        if registers[5] & 0x80 != 0 {
            self.adsr(registers[5], registers[6])
        } else {
            self.gain(registers[7])
        }
    }

    /// The rate at which the envelope falls by a part of itself, and the level at which a decay ends: 8, which it never
    /// has, in the other phases. `None` if this sample does anything else.
    pub(super) fn falls(&self, registers: &Registers) -> Option<(u8, i32)> {
        let [control, sustain, gain] = [registers[5], registers[6], registers[7]];
        let has_gain = control & 0x80 == 0;
        let falls = match self.phase {
            Phase::Release => false,
            _ if has_gain => gain >> 5 == 5,
            Phase::Attack => false,
            Phase::Decay | Phase::Sustain => true,
        };
        let level = if has_gain { gain } else { sustain } >> 5;
        let level = if self.phase == Phase::Decay {
            level.into()
        } else {
            8
        };
        let (next, rate) = self.next_envelope(registers);
        (falls && next >> 8 != level).then_some((rate, level))
    }

    /// The next envelope and its rate, from the attack, decay and sustain settings.
    fn adsr(&self, control: u8, sustain: u8) -> (i32, u8) {
        let envelope = i32::from(self.envelope);
        match self.phase {
            Phase::Attack => {
                let rate = (control & 0x0f) * 2 + 1;
                (envelope + if rate < 31 { 0x20 } else { 0x400 }, rate)
            }
            Phase::Decay => (fall(envelope), (control >> 4 & 7) * 2 + 16),
            Phase::Sustain | Phase::Release => (fall(envelope), sustain & 0x1f),
        }
    }

    /// The next envelope and its rate, from the gain setting.
    fn gain(&self, gain: u8) -> (i32, u8) {
        let envelope = i32::from(self.envelope);
        let next = match gain >> 5 {
            0..=3 => return (i32::from(gain) << 4, 31),
            4 => envelope - 0x20,
            5 => fall(envelope),
            7 if !(0..0x600).contains(&self.raw_envelope) => envelope + 8,
            _ => envelope + 0x20,
        };
        (next, gain & 0x1f)
    }

    /// Decodes the next four samples. True when the last block ended.
    fn decode(&mut self, ram: &Ram, header: u8, next_block: u16) -> bool {
        let at = self.block.wrapping_add(self.offset);
        let mut bits = read_word(ram, at).swap_bytes();
        for _ in 0..4 {
            let before =
                [1, 2].map(|back| self.samples[usize::from((self.write_at + 12 - back) % 12)]);
            let sample = filter(header, i32::from(bits.cast_signed() >> 12), before);
            self.samples[usize::from(self.write_at)] = sample;
            self.write_at = (self.write_at + 1) % 12;
            bits <<= 4;
        }
        self.offset += 2;
        if self.offset < BLOCK {
            return false;
        }
        self.offset = 1;
        let last = header & LAST_BLOCK != 0;
        self.block = if last {
            next_block
        } else {
            self.block.wrapping_add(BLOCK)
        };
        last
    }
}

/// The pitch in the registers of a voice.
pub(super) fn pitch(registers: &Registers) -> u16 {
    u16::from_le_bytes([registers[2], registers[3] & 0x3f])
}

/// A pitch that the output of the voice before bends.
pub(super) fn bent(pitch: u16, bend: i32) -> u16 {
    let pitch = i32::from(pitch);
    let [low, high, ..] = (pitch + (((bend >> 5) * pitch) >> 10)).to_le_bytes();
    u16::from_le_bytes([low, high & 0x7f])
}

/// Joins four samples, oldest first, at a place between the middle two.
#[inline]
pub(super) fn join(samples: &[i16; 4], fraction: u8) -> i32 {
    let weights = &gauss::WEIGHTS[usize::from(fraction)];
    let part = |index: usize| (i32::from(weights[index]) * i32::from(samples[index])) >> 11;
    // The chip adds the first three without a limit.
    let sum = low_half(part(0) + part(1) + part(2));
    clamp(sum + part(3)) & !1
}

/// Turns 4 bits into a sample, with the help of the sample before it and the one before that.
#[inline]
pub(super) fn filter(header: u8, bits: i32, [one, two]: [i16; 2]) -> i16 {
    let scale = header >> 4;
    let sample = if scale <= 12 {
        bits << scale >> 1
    } else {
        bits & !0x7ff
    };
    let (one, two) = (i32::from(one), i32::from(two) >> 1);
    let sample = sample
        + match header >> 2 & 3 {
            0 => 0,
            1 => (one >> 1) + (-one >> 5),
            2 => one - two + (two >> 4) + ((one * -3) >> 6),
            _ => one - two + ((one * -13) >> 7) + ((two * 3) >> 4),
        };
    let [low, high, ..] = (clamp(sample) << 1).to_le_bytes();
    i16::from_le_bytes([low, high])
}

/// One step of an exponential fall.
pub(super) const fn fall(envelope: i32) -> i32 {
    let next = envelope - 1;
    next - (next >> 8)
}

impl Field for Voice {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.samples,
            &mut self.write_at,
            &mut self.position,
            &mut self.block,
            &mut self.offset,
            &mut self.key_on,
            &mut self.phase,
            &mut self.envelope,
            &mut self.raw_envelope,
        ]);
    }
}

impl Field for Phase {
    fn transfer(&mut self, state: &mut State) {
        const ALL: [Phase; 4] = [Phase::Release, Phase::Attack, Phase::Decay, Phase::Sustain];
        let mut index = ALL.iter().position(|phase| phase == self).unwrap_or(0) as u64;
        index.transfer(state);
        *self = usize::try_from(index)
            .ok()
            .and_then(|index| ALL.get(index).copied())
            .unwrap_or_default();
    }
}
