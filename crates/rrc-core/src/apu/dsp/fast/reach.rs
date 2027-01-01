//! The memory that the DSP may read or write in the next samples.

use super::super::echo::{LENGTH, START};
use super::super::voice::{BLOCK, FOUR_SAMPLES, LAST_BLOCK};
use super::super::{CONTROL, DIRECTORY, Dsp, KEY_ON, Ram, read_word};
use super::MOST;
use crate::bits::{high_byte, word};

/// For each page of 256 bytes, what the DSP does there, and then the same for every four bytes of page 0,
/// where most programs have their variables.
pub type Pages = [u8; FIRST + 64];
/// Where page 0 begins, four bytes at a time.
pub const FIRST: usize = 256;
/// A voice may read here.
pub const VOICE: u8 = 1;
/// The address of a sample is here, so a change here also changes where voices read.
pub const TABLE: u8 = 2;
/// The ring of the echo, when it writes there.
pub const ECHO: u8 = 4;
/// Nobody knows yet.
pub const UNKNOWN: u8 = 16;
/// The ring of the echo, when it only reads there. A program may use this memory for anything, and some
/// have a ring of four bytes at address 0, among their variables.
pub const HEARD: u8 = 32;

/// The blocks that a voice can read in so many samples: at most four samples of the source for each,
/// and one block more at both ends.
const fn blocks_in(samples: usize) -> usize {
    samples / 4 + 2
}

/// A part of a source that a voice may read.
struct Part {
    length: u16,
    /// Its last block is the last one of the source, so the voice may go on where the source loops.
    ends: bool,
}

impl Part {
    /// What a voice can read in so many samples, whatever the headers say.
    const fn longest(samples: usize) -> Self {
        #[allow(clippy::cast_possible_truncation, reason = "a few blocks")]
        let length = blocks_in(samples) as u16 * BLOCK;
        Self { length, ends: true }
    }

    /// What a voice reads in so many samples from this block on, with memory as it is.
    fn exact(ram: &Ram, start: u16, samples: usize) -> Self {
        let mut length = 0;
        for _ in 0..blocks_in(samples) {
            let header = ram[usize::from(start.wrapping_add(length))];
            length += BLOCK;
            if header & LAST_BLOCK != 0 {
                return Self { length, ends: true };
            }
        }
        Self {
            length,
            ends: false,
        }
    }
}

/// Where the voices read, as `reach` found it: a quick answer for most writes. It holds as long as the pages.
#[derive(Default)]
pub struct Near {
    /// The block of each voice, where it starts and where it loops.
    sources: [u16; 3 * 8],
    /// Its entry in the table.
    entries: [u16; 8],
    is_known: bool,
}

impl Near {
    pub const fn forget(&mut self) {
        self.is_known = false;
    }

    /// This byte may be one that a voice reads in so many samples. If not, it certainly is none.
    pub fn may_have(&mut self, dsp: &Dsp, ram: &Ram, address: u16, samples: usize) -> bool {
        if !self.is_known {
            self.find(dsp, ram);
        }
        // The compiler asks eight at once, but only without an early end.
        let is_in = |starts: &[u16], length| {
            starts.iter().fold(false, |any, &start| {
                any | (address.wrapping_sub(start) < length)
            })
        };
        let length = Part::longest(samples).length;
        is_in(&self.sources, length) | is_in(&self.entries, 4)
    }

    fn find(&mut self, dsp: &Dsp, ram: &Ram) {
        let directory = word(0, dsp.registers[DIRECTORY]);
        for (index, voice) in dsp.voices.iter().enumerate() {
            let entry = dsp.entry(directory, index);
            let start = read_word(ram, entry);
            let source = if dsp.starts(index) {
                start
            } else {
                voice.block
            };
            let end = read_word(ram, entry.wrapping_add(2));
            self.entries[index] = entry;
            // One that rests reads nothing, but then the answer only takes longer.
            for (part, place) in [voice.block, source, end].into_iter().enumerate() {
                self.sources[8 * part + index] = place;
            }
        }
        self.is_known = true;
    }
}

impl Dsp {
    /// The pages for the next `MOST` samples, if no register changes and nothing in them.
    pub fn reach(&self, ram: &Ram, pages: &mut Pages) {
        pages.fill(0);
        // The headers may change without a new look at the pages.
        self.visit_sources(
            ram,
            |_| Part::longest(MOST),
            |start, length, what| mark_short(pages, start, length, what),
        );
        self.visit_echo(|start, length, what| mark(pages, start, length, what));
    }

    /// What a write to this byte changes when the DSP is so many samples behind. With `TABLE` the
    /// pages move, with anything else the DSP has to catch up before. It takes longer than a look at the
    /// pages, and much less than making samples: most writes in such a page are to something else. `page`
    /// is what `reach` says at `place_of`.
    #[must_use]
    pub fn touches(&self, ram: &Ram, address: u16, samples: usize, page: u8) -> u8 {
        let is_hit = |start, length| address.wrapping_sub(start) < length;
        let mut found = 0;
        if page & (ECHO | HEARD) != 0 && self.echo_is_at(address, samples) {
            found |= self.echo_mark();
        }
        if page & (VOICE | TABLE) == 0 {
            return found;
        }
        let directory = word(0, self.registers[DIRECTORY]);
        // The headers are only looked at when the byte is near.
        let is_read = |block| {
            is_hit(block, Part::longest(samples).length)
                && is_hit(block, Part::exact(ram, block, samples).length)
        };
        for (index, voice) in self.voices.iter().enumerate() {
            let entry = self.entry(directory, index);
            let in_table = is_hit(entry, 4);
            found |= if in_table { TABLE } else { 0 };
            let is_far = page & VOICE == 0 && !in_table;
            if is_far || samples == 0 || self.rests(index) {
                continue;
            }
            let starts = self.starts(index);
            let goes_on = || starts || Part::exact(ram, voice.block, samples).ends;
            if is_read(voice.block)
                || starts && is_read(read_word(ram, entry))
                || (in_table || is_read(read_word(ram, entry.wrapping_add(2)))) && goes_on()
            {
                found |= VOICE;
            }
        }
        found
    }

    /// The voice begins with a source in the next samples, or did since the last mix.
    const fn starts(&self, voice: usize) -> bool {
        self.voices[voice].key_on > 0 || (self.keys_waiting | self.lag.starts) >> voice & 1 != 0
    }

    /// The voice is silent and has no pitch, so it reads nothing. Most programs leave the voices that they
    /// do not use like this, and at address 0, among their variables.
    fn rests(&self, voice: usize) -> bool {
        !self.starts(voice)
            && self.voices[voice].is_silent()
            && self.voices[voice].position < FOUR_SAMPLES
            && self.registers[16 * voice + 2..][..2] == [0; 2]
    }

    /// Whether this register decides where the DSP reads or writes.
    pub fn reach_depends_on(&self, register: u8) -> bool {
        let index = usize::from(register);
        match register & 0x0f {
            // The pitch.
            2 | 3 => self.voices[index >> 4 & 7].is_silent(),
            4 => true,
            _ => matches!(index, KEY_ON | DIRECTORY | START | LENGTH | CONTROL),
        }
    }

    fn entry(&self, directory: u16, voice: usize) -> u16 {
        directory.wrapping_add(u16::from(self.registers[16 * voice + 4]) << 2)
    }

    /// Tells where each piece of memory begins that voices read, how long it is, and what it is. `part`
    /// says how much a voice reads from a block on.
    #[inline]
    fn visit_sources(
        &self,
        ram: &Ram,
        part: impl Fn(u16) -> Part,
        mut tell: impl FnMut(u16, u16, u8),
    ) {
        let directory = word(0, self.registers[DIRECTORY]);
        for (index, voice) in self.voices.iter().enumerate() {
            if self.rests(index) {
                continue;
            }
            let entry = self.entry(directory, index);
            let mut read = |block| {
                let part = part(block);
                tell(block, part.length, VOICE);
                part.ends
            };
            let mut ends = read(voice.block);
            if self.starts(index) {
                read(read_word(ram, entry));
                ends = true;
            }
            if ends {
                read(read_word(ram, entry.wrapping_add(2)));
                tell(entry, 4, TABLE);
            }
        }
    }

    /// The same for the echo.
    #[inline]
    fn visit_echo(&self, mut tell: impl FnMut(u16, u16, u8)) {
        let what = self.echo_mark();
        let echo = &self.echo;
        let old = word(0, echo.page).wrapping_add(echo.offset);
        tell(old, 4, what);
        let length = u16::from(self.registers[LENGTH] & 0x0f) << 11;
        let length = length.max(echo.length).max(4);
        tell(word(0, self.registers[START]), length, what);
    }

    const fn echo_mark(&self) -> u8 {
        if self.echo_is_read_only() {
            HEARD
        } else {
            ECHO
        }
    }

    /// The echo comes to this byte in so many samples.
    pub fn echo_is_at(&self, address: u16, samples: usize) -> bool {
        let mut echo = self.echo;
        // A ring of no length has one place, and the first sample may still be in another.
        let has_length = echo.length != 0 || self.registers[LENGTH] & 0x0f != 0;
        let mut left = if has_length { samples } else { samples.min(2) };
        while left > 0 {
            let count = echo.stretch(&self.registers, left);
            if usize::from(address).wrapping_sub(echo.place()) < 4 * count {
                return true;
            }
            echo.go_on(count, self.registers[START]);
            left -= count;
        }
        false
    }

    /// Where a voice reads now, for a test that writes there.
    #[cfg(test)]
    pub const fn block_of(&self, voice: usize) -> u16 {
        self.voices[voice].block
    }

    /// The echo writes where voices read in so many samples, so all have to go sample by sample.
    #[must_use]
    pub fn is_tangled(&self, ram: &Ram, pages: &Pages, samples: usize) -> bool {
        let both = |page| page & ECHO != 0 && page & (VOICE | TABLE) != 0;
        any(pages, both) && self.meets_echo(ram, samples)
    }

    /// The same, byte by byte. Many games keep the echo right behind the sources, where a voice
    /// comes near it and turns back at its last block.
    fn meets_echo(&self, ram: &Ram, samples: usize) -> bool {
        let mut is_met = false;
        self.visit_echo(|ring, size, _| {
            let part = |start| Part::exact(ram, start, samples);
            self.visit_sources(ram, part, |start, length, _| {
                is_met |= ring.wrapping_sub(start) < length || start.wrapping_sub(ring) < size;
            });
        });
        is_met
    }
}

/// Whether something holds for any page. It looks at all of them, because the compiler does 16 at once
/// only when nothing stops the loop early.
pub fn any(pages: &Pages, holds: impl Fn(u8) -> bool) -> bool {
    pages.iter().fold(false, |any, &page| any | holds(page))
}

/// Where the pages say the most about this byte.
#[inline]
pub const fn place_of(address: u16) -> usize {
    if address < 0x100 {
        FIRST + address as usize / 4
    } else {
        address as usize >> 8
    }
}

/// Marks the pages of `length` bytes, which go on at address 0 after the last one.
fn mark(pages: &mut Pages, start: u16, length: u16, what: u8) {
    let end = start.wrapping_add(length - 1);
    let (page, last) = (high_byte(start).into(), high_byte(end).into());
    let mut mark =
        |from: usize, to: usize| pages[from..=to].iter_mut().for_each(|page| *page |= what);
    if start <= end {
        mark(page, last);
    } else {
        mark(page, 0xff);
        mark(0, last);
    }
    if start < 0x100 || end < start {
        mark_first(pages, start, end, what);
    }
}

/// The same for what a voice reads, without a loop. It is never longer than this.
#[inline]
fn mark_short(pages: &mut Pages, start: u16, length: u16, what: u8) {
    const _: () = assert!(Part::longest(MOST).length <= 0x200);
    let last = length - 1;
    // No two of these are more than a page apart.
    for offset in [0, last.min(0x100), last] {
        pages[usize::from(high_byte(start.wrapping_add(offset)))] |= what;
    }
    let end = start.wrapping_add(last);
    if start < 0x100 || end < start {
        mark_first(pages, start, end, what);
    }
}

/// Marks what of this is in page 0, four bytes at a time.
#[cold]
fn mark_first(pages: &mut Pages, start: u16, end: u16, what: u8) {
    let start = if start < 0x100 { start } else { 0 };
    for part in &mut pages[place_of(start)..=place_of(end.min(0xff))] {
        *part |= what;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_the_pages_with_one_of_the_bytes_are_marked() {
        let starts = (0..=0xffffu16).step_by(0x33).chain(0..8).chain(0xf0..0x110);
        for start in starts.chain(0xfe00..=0xffff) {
            for length in [1, 4, 5, 0x9a, 0x100, 0x101, 0x132, 0x200, 0x201, 0x7800] {
                let mut expected = [0; FIRST + 64];
                for address in (0..length).map(|offset| start.wrapping_add(offset)) {
                    expected[usize::from(high_byte(address))] = VOICE;
                    expected[place_of(address)] = VOICE;
                }
                let mut got = [0; FIRST + 64];
                mark(&mut got, start, length, VOICE);
                assert!(got == expected, "{length:x} bytes at {start:x}");
                if length <= 0x200 {
                    got.fill(0);
                    mark_short(&mut got, start, length, VOICE);
                    assert!(got == expected, "{length:x} bytes at {start:x}, short");
                }
            }
        }
    }
}
