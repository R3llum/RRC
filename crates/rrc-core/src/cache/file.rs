//! The file that keeps compiled code between two launches. Section 6 of DESIGN.md.
//!
//! All numbers are little endian. A list begins with its length.

use super::GameHash;
use crate::bus::quiet::Watch;
use crate::recomp::Piece;
use crate::recomp::backend::{Code, Link};
use crate::recomp::key::Key;
use crate::recomp::misses::Miss;
use crate::recomp::program::Run;
use crate::recomp::wait::{Asked, MOST_USES, Pass, Wait};
use std::sync::Arc;

/// The format, then what the code was made by and for.
const MARK: &str = concat!("RRC code 11 ", env!("RRC_BUILD"), " ");
/// Stands for "none" where a number is expected.
const NONE: u32 = u32::MAX;

/// Everything before the pieces and their checksum.
fn header(game: &GameHash) -> Vec<u8> {
    let mut header = [MARK, std::env::consts::ARCH, "\n"].concat().into_bytes();
    header.extend(game);
    header
}

/// The file for these pieces of a game.
#[must_use]
pub fn write(game: &GameHash, pieces: &[Piece]) -> Vec<u8> {
    let mut body = Vec::new();
    for piece in pieces {
        write_piece(&mut body, piece);
    }
    let mut file = header(game);
    file.extend(crc32fast::hash(&body).to_le_bytes());
    file.extend(body);
    file
}

fn length(items: usize) -> [u8; 4] {
    u32::try_from(items).unwrap_or(NONE).to_le_bytes()
}

fn write_piece(body: &mut Vec<u8>, piece: &Piece) {
    body.extend(piece.entry.key.0.to_le_bytes());
    body.extend(length(piece.entry.runs.len()));
    for run in &piece.entry.runs {
        body.extend(run.start.to_le_bytes());
        body.extend(length(run.bytes.len()));
        body.extend(&run.bytes);
    }
    body.extend(length(piece.doors.len()));
    for (key, node) in &piece.doors {
        body.extend(key.0.to_le_bytes());
        body.extend(node.to_le_bytes());
    }
    body.extend(length(piece.waits.len()));
    for (key, wait) in &piece.waits {
        body.extend(key.0.to_le_bytes());
        body.extend(wait.last.to_le_bytes());
        body.push(wait.watch.bits());
        for place in wait.written {
            body.extend(place.unwrap_or(NONE).to_le_bytes());
        }
        let [what, of] = match wait.asked {
            None => [0, 0],
            Some(Asked::OfA) => [1, 0],
            Some(Asked::These(bits)) => [2, bits.into()],
            Some(Asked::Line(line)) => [3, line.into()],
            Some(Asked::LineAt(place)) => [4, place],
        };
        body.extend(what.to_le_bytes());
        body.extend(of.to_le_bytes());
        // No pass takes no time.
        let port = wait.port.map_or([0; 2 + MOST_USES], |pass| {
            let [last, before, first] = pass.after;
            [pass.clocks, last, before, first, pass.sends.into()]
        });
        body.extend(port.iter().flat_map(|clocks| clocks.to_le_bytes()));
    }
    let Some(code) = &piece.code else {
        return body.extend(NONE.to_le_bytes());
    };
    body.extend(length(code.bytes.len()));
    body.extend(&code.bytes);
    body.extend(length(code.links.len()));
    for link in &code.links {
        body.extend(length(link.offset));
        body.extend(link.target.to_le_bytes());
    }
}

/// The pieces in a file. `None` when it is damaged, or not for this game, this version and this
/// kind of processor.
#[must_use]
pub fn read(game: &GameHash, file: &[u8]) -> Option<Vec<Piece>> {
    let rest = file.strip_prefix(header(game).as_slice())?;
    let (checksum, body) = rest.split_first_chunk()?;
    if crc32fast::hash(body).to_le_bytes() != *checksum {
        return None;
    }
    let mut reader = Reader(body);
    let mut pieces = Vec::new();
    while !reader.0.is_empty() {
        pieces.push(reader.piece()?);
    }
    Some(pieces)
}

/// What is left to read.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (array, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*array)
    }

    fn bytes(&mut self, length: u32) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(length as usize)?;
        self.0 = rest;
        Some(bytes)
    }

    fn number(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn long_number(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let length = self.number()?;
        (0..length).map(|_| item(self)).collect()
    }

    fn piece(&mut self) -> Option<Piece> {
        let key = Key(self.long_number()?);
        let runs = self.list(|reader| {
            let (start, length) = (reader.number()?, reader.number()?);
            Some(Run {
                start,
                bytes: reader.bytes(length)?.to_vec(),
            })
        })?;
        let doors = self.list(|reader| {
            let key = Key(reader.long_number()?);
            Some((key, u16::from_le_bytes(reader.array()?)))
        })?;
        let waits = self.list(|reader| Some((Key(reader.long_number()?), reader.wait()?)))?;
        Some(Piece {
            entry: Miss { key, runs },
            doors,
            waits,
            code: self.code()?,
            leads: Vec::new(),
        })
    }

    fn wait(&mut self) -> Option<Wait> {
        let last = u16::from_le_bytes(self.array()?);
        let [watch] = self.array()?;
        let mut written = [None; 4];
        for place in &mut written {
            *place = Some(self.number()?).filter(|&place| place != NONE);
        }
        let (what, of) = (self.number()?, self.number()?);
        let asked = match what {
            0 => None,
            1 => Some(Asked::OfA),
            2 => Some(Asked::These(of.try_into().ok()?)),
            3 => Some(Asked::Line(of.try_into().ok()?)),
            _ => Some(Asked::LineAt(of)),
        };
        let mut clocks = || self.array().map(u16::from_le_bytes);
        let port = Pass {
            clocks: clocks()?,
            after: [clocks()?, clocks()?, clocks()?],
            sends: clocks()? != 0,
        };
        Some(Wait {
            last,
            watch: Watch::from_bits(watch),
            written,
            asked,
            port: (port.clocks != 0).then_some(port),
        })
    }

    /// The inner `None` is a piece without code.
    fn code(&mut self) -> Option<Option<Arc<Code>>> {
        let length = self.number()?;
        if length == NONE {
            return Some(None);
        }
        let bytes = self.bytes(length)?.to_vec();
        let links = self.list(|reader| {
            Some(Link {
                offset: reader.number()? as usize,
                target: reader.long_number()?,
            })
        })?;
        Some(Some(Arc::new(Code { bytes, links })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces() -> Vec<Piece> {
        let run = Run {
            start: 0x1_2345,
            bytes: vec![1, 2, 3],
        };
        let wait = Wait {
            last: 0x8005,
            watch: Watch::from_bits(5),
            written: [Some(7), None, None, None],
            asked: Some(Asked::These(0x80)),
            port: None,
        };
        let other = Wait {
            asked: Some(Asked::OfA),
            port: Some(Pass {
                clocks: 52,
                after: [22, 30, 0],
                sends: true,
            }),
            ..wait
        };
        let link = Link {
            offset: 1,
            target: 99,
        };
        let code = Code {
            bytes: vec![9; 5],
            links: vec![link],
        };
        let piece = |key, runs, code| Piece {
            entry: Miss {
                key: Key(key),
                runs,
            },
            code,
            doors: vec![(Key(4), 300)],
            waits: vec![(Key(3), wait), (Key(5), other)],
            leads: Vec::new(),
        };
        vec![
            piece(1, vec![run], Some(Arc::new(code))),
            piece(2, Vec::new(), None),
        ]
    }

    #[test]
    fn what_is_written_is_read_again() {
        let game = [7; 32];
        let file = write(&game, &pieces());
        let read = read(&game, &file).unwrap();
        for (read, piece) in read.iter().zip(&pieces()) {
            assert_eq!((&read.entry, &read.waits), (&piece.entry, &piece.waits));
            assert_eq!(read.doors, piece.doors);
        }
        let code = read[0].code.as_ref().unwrap();
        assert_eq!((code.bytes.len(), code.links[0].target), (5, 99));
        assert!(read[1].code.is_none());
        assert_eq!(read.len(), 2);
    }

    #[test]
    fn a_damaged_file_or_one_for_another_game_is_refused() {
        let file = write(&[7; 32], &pieces());
        assert!(read(&[8; 32], &file).is_none());
        for at in 0..file.len() {
            let mut damaged = file.clone();
            damaged[at] ^= 0x10;
            assert!(read(&[7; 32], &damaged).is_none(), "byte {at}");
            assert!(
                at == 0 || read(&[7; 32], &file[..at]).is_none(),
                "cut at {at}"
            );
        }
    }
}
