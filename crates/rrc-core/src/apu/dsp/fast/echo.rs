//! The echo over many samples. It reads and writes the ring far apart, so a whole stretch is read
//! before anything is written.

use super::super::echo::{Echo, FEEDBACK, FILTER, LENGTH, START};
use super::super::{Dsp, ECHO_VOLUME, Ram};
use super::join::STEP;
use super::volume::{Filter, TAPS, add, scale};
use super::{MOST, Track};

const END_OF_MEMORY: usize = 0x1_0000;
/// Samples of one side: those before the running ones, then these, and room for a whole step more.
type History = [i16; TAPS + MOST + STEP];
/// What comes back on one side, with the same room.
pub(super) type Heard = [i16; MOST + STEP];

impl Echo {
    /// The samples from here on that lie in a row in memory, at most `most`.
    pub(super) fn stretch(&mut self, registers: &[u8; 128], most: usize) -> usize {
        if self.offset == 0 {
            self.length = u16::from(registers[LENGTH] & 0x0f) << 11;
        }
        let rest = self.length.saturating_sub(self.offset).div_ceil(4);
        // A new place of the ring counts from the second sample on.
        if self.page == registers[START] {
            let before_the_end = (END_OF_MEMORY - self.place()) / 4;
            most.min(rest.max(1).into()).min(before_the_end)
        } else {
            1
        }
    }

    /// Whether the ring has only one place from now on, which `stretch` has just found out.
    fn has_one_place(&self, registers: &[u8; 128]) -> bool {
        self.length == 0 && self.offset == 0 && self.page == registers[START]
    }

    /// Where the running sample is in the ring. Always a multiple of 4.
    pub(super) fn place(&self) -> usize {
        u16::from_be_bytes([self.page, 0])
            .wrapping_add(self.offset)
            .into()
    }

    /// The oldest first, and twice as loud: `filter` halves what the chip does not.
    fn unroll(&self, side: usize, history: &mut History) {
        for (step, sample) in history[..TAPS].iter_mut().enumerate() {
            *sample = self.history[(usize::from(self.newest) + 1 + step) % TAPS][side] << 1;
        }
    }

    fn roll_up(&mut self, histories: &[History; 2], count: usize) {
        self.newest = u8::try_from((usize::from(self.newest) + count) % TAPS).unwrap_or(0);
        for step in 0..TAPS {
            let at = (usize::from(self.newest) + 1 + step) % TAPS;
            self.history[at] = [0, 1].map(|side| histories[side][count + step] >> 1);
        }
    }
}

/// Reads the samples of both sides, which take turns in the ring. The chip drops the lowest bit.
fn read_ring(ring: &[u8], histories: &mut [History; 2], at: usize) {
    let [left, right] = histories.each_mut().map(|history| &mut history[at..]);
    let both = left.iter_mut().zip(right);
    for ((left, right), &[a, b, c, d]) in both.zip(ring.as_chunks().0) {
        *left = i16::from_le_bytes([a, b]) & !1;
        *right = i16::from_le_bytes([c, d]) & !1;
    }
}

fn write_ring(ring: &mut [u8], [left, right]: &[Track; 2]) {
    let both = left.iter().zip(right);
    for (bytes, (left, right)) in ring.as_chunks_mut().0.iter_mut().zip(both) {
        let ([a, b], [c, d]) = ((left & !1).to_le_bytes(), (right & !1).to_le_bytes());
        *bytes = [a, b, c, d];
    }
}

impl Dsp {
    /// Runs the echo. `sent` is what the voices sent to it, `heard` what comes back.
    pub(super) fn run_echo_many(
        &mut self,
        ram: &mut Ram,
        count: usize,
        sent: &[Track; 2],
        heard: &mut [Heard; 2],
    ) {
        let mut histories = [[0; TAPS + MOST + STEP]; 2];
        for (side, history) in histories.iter_mut().enumerate() {
            self.echo.unroll(side, history);
        }
        let weights = std::array::from_fn(|tap| self.registers[FILTER + 16 * tap].cast_signed());
        // Many games turn the echo off by its volumes, and it runs on.
        let is_read_only = self.echo_is_read_only();
        let is_heard = ECHO_VOLUME.iter().any(|&side| self.registers[side] != 0)
            || self.registers[FEEDBACK] != 0 && !is_read_only;
        let filter = is_heard.then(|| Filter::new(weights));
        let mut at = 0;
        while at < count {
            let length = self.echo.stretch(&self.registers, count - at);
            if self.echo.has_one_place(&self.registers) {
                let feedback = self.registers[FEEDBACK].cast_signed();
                let feedback = (!is_read_only).then_some(feedback);
                let echo = OneSample { filter, feedback };
                let ring = &mut ram[self.echo.place()..][..4];
                for (side, place) in ring.chunks_mut(2).enumerate() {
                    let history = &mut histories[side][at + 1..];
                    let sent = &sent[side][at..count];
                    echo.run(place, sent, history, &mut heard[side][at..]);
                }
                break;
            }
            let start = self.echo.place();
            // The loops do whole steps. What they write after the end is written again, or not used.
            let steps = length.next_multiple_of(STEP);
            let ring = &mut ram[start..start + 4 * length];
            read_ring(ring, &mut histories, TAPS + at);
            if let Some(filter) = filter {
                for side in 0..2 {
                    let heard = &mut heard[side][at..at + steps];
                    filter.run(&histories[side][at + 1..], heard);
                }
            }
            if !is_read_only {
                let feedback = self.registers[FEEDBACK].cast_signed();
                let mut back = [[0; MOST]; 2];
                for (side, back) in back.iter_mut().enumerate() {
                    back[..length].copy_from_slice(&sent[side][at..at + length]);
                    add(&mut back[..steps], &heard[side][at..], feedback);
                }
                write_ring(ring, &back);
            }
            self.echo.go_on(length, self.registers[START]);
            at += length;
        }
        self.echo.roll_up(&histories, count);
    }
}

/// How the echo runs when its ring has only one place: what goes in comes back in the next sample.
struct OneSample {
    /// `None` when nobody hears the echo.
    filter: Option<Filter>,
    /// `None` when nothing goes into the ring.
    feedback: Option<i8>,
}

impl OneSample {
    /// Runs one side for all samples of `sent`. `place` is the ring, and `history` begins with the
    /// samples before the first new one.
    #[inline(never)]
    fn run(&self, place: &mut [u8], sent: &[i16], history: &mut [i16], heard: &mut [i16]) {
        // The compiler makes a loop of its own for each of these.
        match (self.filter.is_some(), self.feedback.is_some()) {
            (false, false) => self.run_as::<false, false>(place, sent, history, heard),
            (false, true) => self.run_as::<false, true>(place, sent, history, heard),
            (true, false) => self.run_as::<true, false>(place, sent, history, heard),
            (true, true) => self.run_as::<true, true>(place, sent, history, heard),
        }
    }

    fn run_as<const IS_HEARD: bool, const GOES_IN: bool>(
        &self,
        place: &mut [u8],
        sent: &[i16],
        history: &mut [i16],
        heard: &mut [i16],
    ) {
        let mut inside = i16::from_le_bytes([place[0], place[1]]) & !1;
        for (at, (&sent, heard)) in sent.iter().zip(heard).enumerate() {
            history[at + TAPS - 1] = inside;
            if IS_HEARD
                && let (Some(filter), Some(samples)) = (&self.filter, history[at..].first_chunk())
            {
                *heard = filter.one(samples);
            }
            if GOES_IN && let Some(feedback) = self.feedback {
                inside = sent.saturating_add(scale(*heard, feedback)) & !1;
            }
        }
        if GOES_IN {
            place[..2].copy_from_slice(&inside.to_le_bytes());
        }
    }
}

impl Echo {
    pub(super) const fn go_on(&mut self, samples: usize, page: u8) {
        self.page = page;
        #[allow(clippy::cast_possible_truncation, reason = "at most 128")]
        let samples = samples as u16;
        self.offset += 4 * samples;
        if self.offset >= self.length {
            self.offset = 0;
        }
    }
}
