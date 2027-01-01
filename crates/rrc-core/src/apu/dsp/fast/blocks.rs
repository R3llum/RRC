//! Blocks of sources that have been decoded before.
//!
//! Most sources are short and play in a loop, so the same blocks come again and again. What a block
//! becomes depends on nothing but its bytes and the two samples before it. Both are compared, so nobody
//! has to say when memory changes, and nothing here belongs into a saved state.

use super::super::voice::{BLOCK, Voice, filter};
use super::super::{Ram, read_word};

/// How many are kept. Twice as many are found 3% more often, but this fits the second cache.
const PLACES: u16 = 2048;

/// It fills a line of the data cache.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Block {
    /// The two samples before it, the oldest first, then its own.
    samples: [i16; 18],
    bytes: [u8; BLOCK as usize],
}

pub struct Blocks(Box<[Block; PLACES as usize]>);

impl Default for Blocks {
    /// A block of zeros after two zeros is all zeros, so this is right.
    fn default() -> Self {
        Self(Box::new(
            [Block {
                samples: [0; 18],
                bytes: [0; BLOCK as usize],
            }; PLACES as usize],
        ))
    }
}

/// Where a block goes. Blocks have 9 bytes, so those of a source are at different places. The same block
/// after another sample goes to another place: some loops take many turns until they repeat, or never do.
fn place(block: u16, before: [i16; 2]) -> u16 {
    let [_, newer] = before.map(i16::cast_unsigned);
    (block >> 3 ^ newer.wrapping_mul(0x9e37) >> 5) % PLACES
}

impl Blocks {
    /// Decodes the next samples of the block that the voice is in, and does not change the voice. The
    /// two samples `before` are the oldest first.
    pub fn decode(
        &mut self,
        voice: &mut Voice,
        ram: &Ram,
        before: [i16; 2],
        fours: &mut [[i16; 4]],
    ) {
        let (block, offset) = (voice.block, voice.offset);
        if offset == 1 {
            voice.known_at = place(block, before);
        }
        let known = &mut self.0[usize::from(voice.known_at % PLACES)];
        let first = usize::from(offset / 2);
        let bytes = ram[usize::from(block)..].first_chunk();
        if bytes != Some(&known.bytes) || known.samples[4 * first..][..2] != before {
            let Some(bytes) = bytes.filter(|_| offset == 1) else {
                return decode(ram, (block, offset), before, fours);
            };
            known.bytes = *bytes;
            let (start, own) = known.samples.split_at_mut(2);
            start.copy_from_slice(&before);
            decode(ram, (block, 1), before, own.as_chunks_mut().0);
        }
        let own = &known.samples[2..].as_chunks().0[first..];
        // A loop would become a call to copy at most 32 bytes.
        match fours {
            [a, b, c, d] => [*a, *b, *c, *d] = [own[0], own[1], own[2], own[3]],
            [a, b, c] => [*a, *b, *c] = [own[0], own[1], own[2]],
            [a, b] => [*a, *b] = [own[0], own[1]],
            [a] => *a = own[0],
            _ => {}
        }
    }
}

/// The same without looking for it.
#[inline(never)]
fn decode(ram: &Ram, place: (u16, u16), before: [i16; 2], fours: &mut [[i16; 4]]) {
    match ram[usize::from(place.0)] >> 2 & 3 {
        0 => decode_with::<0>(ram, place, before, fours),
        1 => decode_with::<1>(ram, place, before, fours),
        2 => decode_with::<2>(ram, place, before, fours),
        _ => decode_with::<3>(ram, place, before, fours),
    }
}

/// `FILTER` is what the header says, so that the compiler makes a loop for each filter.
fn decode_with<const FILTER: u8>(
    ram: &Ram,
    (block, offset): (u16, u16),
    [older, newer]: [i16; 2],
    fours: &mut [[i16; 4]],
) {
    let header = ram[usize::from(block)] & 0xf0 | FILTER << 2;
    let mut at = block.wrapping_add(offset);
    let mut before = [newer, older];
    for four in fours {
        let mut bits = read_word(ram, at).swap_bytes();
        for sample in four {
            *sample = filter(header, i32::from(bits.cast_signed() >> 12), before);
            before = [*sample, before[0]];
            bits <<= 4;
        }
        at = at.wrapping_add(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_the_same_whether_it_is_known_or_not() {
        let mut ram: Box<Ram> = Box::new([0; 0x1_0000]);
        let mut blocks = Blocks::default();
        let mut random = 1_u32;
        let mut next = |end: u16| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 16) as u16 % end
        };
        let mut voice = Voice::default();
        let mut hits = [0; 2];
        for round in 0..100_000 {
            // Half of the time, the voice goes on in its block.
            voice.offset = 2 * next(4) + 1;
            if voice.offset == 1 {
                // Two of these share a place, and one goes around the end.
                voice.block = [0xfffb, 0x200, 0x209, 0x4200][usize::from(next(4))];
            }
            // Few values, so that some blocks come again.
            if next(16) == 0 {
                let at = voice.block.wrapping_add(next(BLOCK));
                ram[usize::from(at)] = [0x40, 0x44, 0x48, 0x4c, 0x7f][usize::from(next(5))];
            }
            let first = usize::from(voice.offset / 2);
            let before = if first > 0 && next(4) > 0 {
                let known = blocks.0[usize::from(voice.known_at)].samples;
                [known[4 * first], known[4 * first + 1]]
            } else {
                [next(2), next(2)].map(u16::cast_signed)
            };
            let count = usize::from(next(4)) % (4 - first) + 1;
            let (mut expected, mut got) = ([[0; 4]; 4], [[0; 4]; 4]);
            decode(
                &ram,
                (voice.block, voice.offset),
                before,
                &mut expected[..count],
            );
            let at = usize::from(voice.known_at);
            let at = if first == 0 {
                place(voice.block, before).into()
            } else {
                at
            };
            let known = blocks.0[at];
            let is_known = ram[usize::from(voice.block)..].first_chunk() == Some(&known.bytes)
                && known.samples[4 * first..][..2] == before;
            hits[usize::from(first > 0)] += u32::from(is_known);
            blocks.decode(&mut voice, &ram, before, &mut got[..count]);
            assert_eq!(got, expected, "round {round}");
        }
        assert!(hits.iter().all(|&hits| hits > 4_000), "{hits:?}");
    }
}
