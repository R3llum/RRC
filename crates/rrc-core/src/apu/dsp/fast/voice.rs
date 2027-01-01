//! One voice over many samples.
//!
//! Nearly all samples of a voice are alike: join four samples of the source, and multiply. So this
//! does one kind of work after the other: where each sample is in the source, then the source and the
//! envelope, one block of the source at a time, and at last all samples together. A voice whose key
//! changes runs through the plain version for a few samples.

use super::super::Ram;
use super::super::counter::Counter;
use super::super::voice::{BLOCK, FOUR_SAMPLES, LAST_BLOCK, LOOPS, Phase, Registers, Voice};
use super::super::voice::{Input, bent, fall, pitch};
use super::blocks::Blocks;
use super::join::{DECODED, KEPT, STEP, join};
use super::volume::fade;
use super::{Keys, MOST, Track};
use crate::bits::{low_byte, low_word};
use std::ops::Range;

/// Positions count in 4096ths of a sample. This gives how many times four samples are used up.
const FOURS: u32 = 14;
const _: () = assert!(FOUR_SAMPLES as u32 == 1 << FOURS);

/// What a voice needs to know for some samples in a row.
pub struct Span<'a> {
    pub ram: &'a Ram,
    pub registers: &'a Registers,
    pub directory: u16,
    /// As it is in the first sample.
    pub counter: Counter,
    /// The output of the voice before, if it bends the pitch of this one.
    pub bend: Option<&'a Track>,
    pub noise: Option<&'a Track>,
    pub reset: bool,
    pub keys: &'a Keys,
    /// The bit of this voice in `keys`.
    pub key: u8,
    /// The register that releases voices has the bit of this one.
    pub releases: bool,
    /// Its volume is 0. Then only the last sample counts, because the SPC700 can read it.
    pub is_quiet: bool,
}

pub struct Report {
    /// The envelope of the last sample, as the SPC700 reads it.
    pub envelope: u8,
    /// The last thing that happened: a sample ended, or a key on took effect.
    pub ended: Option<bool>,
    /// There was a sample that is not 0.
    pub is_heard: bool,
}

/// Room that all voices use in turn. It is large, so nobody clears it: whoever reads something has
/// written it before, or does not use what comes of it.
pub struct Work {
    /// Where each sample is, counted from the oldest one that the voice keeps.
    positions: [u32; MOST],
    /// The samples that the voice kept, the oldest first, and then the new ones.
    decoded: [i16; DECODED],
}

impl Default for Work {
    fn default() -> Self {
        Self {
            positions: [0; MOST],
            decoded: [0; DECODED],
        }
    }
}

/// The source of a steady voice.
struct Source<'a> {
    /// See `Work::decoded`.
    samples: &'a mut [i16; DECODED],
    /// How many times four new ones were decoded.
    fours: u32,
    header: u8,
    /// Where it goes on after the last block.
    next_block: u16,
    /// The last block was used up.
    has_ended: bool,
}

impl Span<'_> {
    /// What the plain version needs for a sample. `counter` is as it is then.
    fn at<'a>(&'a self, sample: usize, counter: &'a Counter) -> Input<'a> {
        let (on, off) = self.keys[sample];
        Input {
            ram: self.ram,
            registers: self.registers,
            directory: self.directory,
            counter,
            bend: self.bend.map(|bend| bend[sample].into()),
            noise: self.noise.map(|noise| noise[sample].into()),
            reset: self.reset,
            key_on: on & self.key != 0,
            key_off: off & self.key != 0,
        }
    }

    /// How many of these samples, from the first on, a key can change.
    fn with_keys(&self, voice: &Voice, samples: Range<usize>) -> usize {
        let starts = |&(on, _): &(u8, u8)| on & self.key != 0;
        // The first two samples say it all: a key on lasts for one, and a key off comes in every
        // other one. After a key on, the next key off still releases the voice again.
        let mut first = self.keys[samples].iter().take(2);
        match first.position(starts) {
            Some(at) => at + 3,
            None if self.releases && voice.phase != Phase::Release => 2,
            None => 0,
        }
    }
}

/// The source ends with this block and does not loop, which silences the voice.
const fn is_end(header: u8) -> bool {
    header & (LAST_BLOCK | LOOPS) == LAST_BLOCK
}

impl Voice {
    /// Runs the voice for these samples. `output` is 0 there, and stays so after them.
    pub fn run_many(
        &mut self,
        span: &Span,
        samples: Range<usize>,
        (work, blocks): (&mut Work, &mut Blocks),
        output: &mut Track,
    ) -> Report {
        let with_keys = samples.start + span.with_keys(self, samples.clone());
        let mut report = Report {
            envelope: 0,
            ended: None,
            is_heard: false,
        };
        for at in samples.clone() {
            if at >= with_keys && self.key_on == 0 {
                self.run_steady(span, (work, blocks), (at..samples.end, output), &mut report);
                return report;
            }
            let result = self.run(&span.at(at, &span.counter.after(at)));
            report.envelope = result.envelope;
            output[at] = i16::try_from(result.sample).unwrap_or(0);
            report.is_heard |= output[at] != 0;
            if result.started {
                report.ended = Some(false);
            } else if result.ended {
                report.ended = Some(true);
            }
        }
        report
    }

    /// It was released and has faded out, and only a key on changes that.
    pub fn is_silent(&self) -> bool {
        self.phase == Phase::Release && self.envelope == 0 && self.key_on == 0
    }

    /// Runs a silent voice whose pitch nobody bends. It still goes through its source, and gives true when
    /// that ended.
    pub fn run_silent(
        &mut self,
        (ram, directory, registers): (&Ram, u16, &Registers),
        count: usize,
        (work, blocks): (&mut Work, &mut Blocks),
    ) -> bool {
        #[allow(clippy::cast_possible_truncation, reason = "at most 128")]
        let way = count as u32 * u32::from(pitch(registers));
        let end = u32::from(self.position) + way;
        // The last sample does not decode what the next one needs.
        let goal = (end - u32::from(pitch(registers))) >> FOURS;
        if goal > 0 {
            let next_block = self.next_block(ram, directory, registers);
            let mut source = Source::new(self, ram, next_block, &mut work.decoded);
            while source.fours < goal {
                let end_of_block = source.fours + u32::from((BLOCK - self.offset) / 2);
                source.decode(self, ram, blocks, goal.min(end_of_block));
                if goal >= end_of_block {
                    source.go_on(self, ram);
                }
            }
            source.give_back(self);
            self.position = low_word(end - (goal << FOURS));
            return source.has_ended;
        }
        self.position = low_word(end);
        false
    }

    /// `output` is 0 in these samples.
    fn run_steady(
        &mut self,
        span: &Span,
        (work, blocks): (&mut Work, &mut Blocks),
        (samples, output): (Range<usize>, &mut Track),
        report: &mut Report,
    ) {
        let Range { start: from, end } = samples;
        let positions = &mut work.positions;
        let end_position = self.find_positions(span, from, &mut positions[..end]);
        let mut envelopes = [0; MOST];
        let next_block = self.next_block(span.ram, span.directory, span.registers);
        let mut source = Source::new(self, span.ram, next_block, &mut work.decoded);
        let room = (&mut source, blocks);
        self.run_blocks(span, (&positions[..end], from), room, &mut envelopes);
        source.give_back(self);
        self.position = low_word(end_position - (source.fours << FOURS));
        if source.has_ended {
            report.ended = Some(true);
        }
        report.envelope = low_byte(envelopes[end - 1].cast_unsigned() >> 4);
        let first = if span.is_quiet { end - 1 } else { from };
        let steps = first / STEP * STEP..end.next_multiple_of(STEP);
        let envelopes = &envelopes[steps.clone()];
        if envelopes.iter().fold(0, |all, envelope| all | envelope) == 0 {
            return;
        }
        report.is_heard |= !span.is_quiet;
        let before = *output;
        let joined = &mut output[steps.clone()];
        if let Some(noise) = span.noise {
            joined.copy_from_slice(&noise[steps.clone()]);
        } else {
            join(source.samples, &positions[steps.clone()], joined);
        }
        fade(joined, envelopes);
        // The first step can begin with samples that are there already.
        let there = steps.start..from.max(steps.start);
        output[there.clone()].copy_from_slice(&before[there]);
    }

    /// Where each sample is, counted from the oldest sample that the voice keeps. Gives the end.
    fn find_positions(&self, span: &Span, from: usize, positions: &mut [u32]) -> u32 {
        let pitch = pitch(span.registers);
        let mut position = u32::from(self.position);
        let Some(bend) = span.bend else {
            for place in &mut positions[from..] {
                *place = position;
                position += u32::from(pitch);
            }
            return position;
        };
        for (place, &bend) in positions.iter_mut().zip(bend).skip(from) {
            *place = position;
            let used = position >> FOURS << FOURS;
            let step = u32::from(bent(pitch, bend.into()));
            position = used + (position - used + step).min(0x7fff);
        }
        position
    }

    /// Decodes the source block by block, and runs the envelope. That is not done for each block, because
    /// only one that ends the source without a loop changes it.
    fn run_blocks(
        &mut self,
        span: &Span,
        (positions, mut at): (&[u32], usize),
        (source, blocks): (&mut Source, &mut Blocks),
        envelopes: &mut Track,
    ) {
        // The next sample in which the envelope may change, and the first whose envelope is not noted.
        let (mut change, mut open) = (at, at);
        let pitch = u32::from(pitch(span.registers));
        while at < positions.len() {
            // The block is used up when so many fours are.
            let goal = source.fours + u32::from((BLOCK - self.offset) / 2);
            let rest = &positions[at..];
            // As many samples come before the place where the goal begins.
            let last = if span.bend.is_some() || pitch == 0 {
                rest.partition_point(|position| position >> FOURS < goal)
            } else {
                let way = (goal << FOURS).saturating_sub(rest[0]);
                rest.len().min(way.div_ceil(pitch) as usize)
            };
            let end = at + (last + 1).min(rest.len());
            if is_end(source.header) {
                self.run_envelopes(span, 0, open..at, (&mut change, envelopes));
                self.run_envelopes(span, source.header, at..end, (&mut change, envelopes));
                open = end;
            }
            source.decode(self, span.ram, blocks, positions[end - 1] >> FOURS);
            if last == rest.len() {
                break;
            }
            source.go_on(self, span.ram);
            at = end;
        }
        self.run_envelopes(span, 0, open..positions.len(), (&mut change, envelopes));
    }

    /// Notes the envelope of each sample. `change` is the next sample in which it may change.
    fn run_envelopes(
        &mut self,
        span: &Span,
        header: u8,
        samples: Range<usize>,
        (change, envelopes): (&mut usize, &mut Track),
    ) {
        let mut at = samples.start;
        let is_silenced = span.reset || is_end(header);
        if is_silenced {
            *change = at;
        }
        while at < samples.end {
            if self.phase == Phase::Release && !is_silenced {
                // The envelopes begin as 0.
                if self.envelope == 0 {
                    return;
                }
                for envelope in &mut envelopes[at..samples.end] {
                    *envelope = self.envelope.cast_signed();
                    self.envelope = self.envelope.saturating_sub(8);
                }
                return;
            }
            let end = change.saturating_add(1).min(samples.end);
            envelopes[at..end].fill(self.envelope.cast_signed());
            at = end;
            if *change >= samples.end {
                return;
            }
            let falls = self.falls(span.registers).filter(|_| !is_silenced);
            if let Some(falls) = falls {
                *change = self.fall_on(span, falls, *change, &mut envelopes[..samples.end]);
                at = samples.end.min(*change);
            } else {
                *change = self.change_envelope(span, header, *change);
            }
        }
    }

    /// Lets the envelope fall from the sample `at` on, at this rate, until it comes to a level. Notes it, and gives the
    /// next sample in which it may change.
    fn fall_on(
        &mut self,
        span: &Span,
        (rate, level): (u8, i32),
        at: usize,
        envelopes: &mut [i16],
    ) -> usize {
        let until = span.counter.after(at).until(rate);
        let mut next = until.map_or(usize::MAX, |samples| at + samples);
        let mut open = at + 1;
        self.raw_envelope = fall(self.envelope.into());
        while next < envelopes.len() {
            envelopes[open..=next].fill(self.envelope.cast_signed());
            self.envelope = low_word(self.raw_envelope.cast_unsigned());
            open = next + 1;
            next += Counter::period(rate);
            let after = fall(self.raw_envelope);
            if after >> 8 == level || open == envelopes.len() {
                return open;
            }
            self.raw_envelope = after;
        }
        envelopes[open..].fill(self.envelope.cast_signed());
        next
    }

    /// Runs the envelope for one sample. Gives the next one in which it can change again.
    #[inline(never)]
    fn change_envelope(&mut self, span: &Span, header: u8, at: usize) -> usize {
        let before = (self.phase, self.envelope, self.raw_envelope);
        let counter = span.counter.after(at);
        let input = span.at(at, &counter);
        self.change_phase(&input, header);
        self.run_envelope(&input);
        if self.phase == Phase::Release && self.envelope == 0 {
            return usize::MAX;
        }
        let (_, rate) = self.next_envelope(span.registers);
        if before != (self.phase, self.envelope, self.raw_envelope) {
            return at + 1;
        }
        // When it steps now and stays the same, it always will.
        match counter.until(rate) {
            None | Some(0) => usize::MAX,
            Some(samples) => at + samples,
        }
    }
}

impl<'a> Source<'a> {
    fn new(voice: &Voice, ram: &Ram, next_block: u16, samples: &'a mut [i16; DECODED]) -> Self {
        // They come in fours, and the voice writes the next one over the oldest.
        let fours = voice.samples.as_chunks::<4>().0;
        for (at, four) in samples
            .as_chunks_mut()
            .0
            .iter_mut()
            .take(fours.len())
            .enumerate()
        {
            *four = fours[(usize::from(voice.write_at) / 4 + at) % fours.len()];
        }
        Self {
            samples,
            fours: 0,
            header: ram[usize::from(voice.block)],
            next_block,
            has_ended: false,
        }
    }

    /// The voice keeps the last samples.
    fn give_back(&self, voice: &mut Voice) {
        let kept = &self.samples[4 * self.fours as usize..][..KEPT];
        let write_at = (u32::from(voice.write_at) + 4 * self.fours) % 12;
        [voice.write_at, ..] = write_at.to_le_bytes();
        let fours = voice.samples.as_chunks_mut::<4>().0;
        for (at, four) in kept.as_chunks().0.iter().enumerate() {
            fours[(usize::from(voice.write_at) / 4 + at) % (KEPT / 4)] = *four;
        }
    }

    /// Decodes until `goal` fours are there, all from the same block.
    fn decode(&mut self, voice: &mut Voice, ram: &Ram, blocks: &mut Blocks, goal: u32) {
        let from = 4 * self.fours as usize;
        let count = goal.saturating_sub(self.fours);
        let (old, new) = self.samples.split_at_mut(KEPT + from);
        let before = [old[KEPT + from - 2], old[KEPT + from - 1]];
        let fours = &mut new.as_chunks_mut().0[..count as usize];
        blocks.decode(voice, ram, before, fours);
        let [low, high, ..] = (2 * count).to_le_bytes();
        voice.offset += u16::from_le_bytes([low, high]);
        self.fours += count;
    }

    /// Goes to the next block.
    fn go_on(&mut self, voice: &mut Voice, ram: &Ram) {
        voice.offset = 1;
        voice.block = if self.header & LAST_BLOCK != 0 {
            self.has_ended = true;
            self.next_block
        } else {
            voice.block.wrapping_add(BLOCK)
        };
        self.header = ram[usize::from(voice.block)];
    }
}
