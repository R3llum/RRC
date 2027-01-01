//! The text file with the entry points of a game, one in each line, in the order first seen.
//!
//! `65816 PC MODE [START:BYTES]...`, the same with `sa1`, `spc700 PC PAGE START:BYTES...` or `gsu PC MODE`, all
//! in hexadecimal. The bytes are those of code in RAM. PAGE is that of the direct page, 0 or 1.
//! `sdd1 ADDRESS MEGABYTES LENGTH` stands for graphics that the S-DD1 unpacks.
//!
//! It does not depend on the version of RRC, so a new one can compile everything again.

use crate::bus::memory::WRAM;
use crate::chips::sa1::IRAM;
use crate::chips::sdd1::Packed;
use crate::recomp::key::{Key, Mode};
use crate::recomp::misses::Miss;
use crate::recomp::program::Run;
use std::fmt::Write;

const MAIN: &str = "65816";
const SOUND: &str = "spc700";
const CHIP: &str = "gsu";
const SA1: &str = "sa1";
const UNPACKER: &str = "sdd1";

#[must_use]
pub fn write(misses: &[Miss]) -> String {
    misses.iter().map(line).collect()
}

fn line(miss: &Miss) -> String {
    let key = miss.key;
    let mut line = if key.is_sound() {
        format!("{SOUND} {:04x} {}", key.pc(), key.bank())
    } else {
        let processor = if key.is_sa1() {
            SA1
        } else if key.is_chip() {
            CHIP
        } else {
            MAIN
        };
        format!("{processor} {:06x} {:07x}", key.address(), key.mode().0)
    };
    for run in &miss.runs {
        // Writing to a string cannot fail.
        let _ = write!(line, " {:05x}:", run.start);
        for byte in &run.bytes {
            let _ = write!(line, "{byte:02x}");
        }
    }
    line.push('\n');
    line
}

/// The lines for packed graphics.
#[must_use]
pub fn write_packed(all: &[Packed]) -> String {
    let line = |packed: &Packed| {
        let megabytes = u32::from_be_bytes(packed.megabytes);
        let (address, length) = (packed.address, packed.length);
        format!("{UNPACKER} {address:06x} {megabytes:08x} {length:x}\n")
    };
    all.iter().map(line).collect()
}

/// The packed graphics in a file.
#[must_use]
pub fn read_packed(text: &str) -> Vec<Packed> {
    text.lines().filter_map(packed).collect()
}

fn packed(line: &str) -> Option<Packed> {
    let mut words = line.strip_prefix(UNPACKER)?.split_ascii_whitespace();
    let mut number = || u32::from_str_radix(words.next()?, 16).ok();
    let packed = Packed {
        address: number()?,
        megabytes: number()?.to_be_bytes(),
        length: number()? as usize,
    };
    packed.is_possible().then_some(packed)
}

/// The entry points in a file. Lines that make no sense are left out.
#[must_use]
pub fn read(text: &str) -> Vec<Miss> {
    text.lines().filter_map(miss).collect()
}

fn miss(line: &str) -> Option<Miss> {
    let mut words = line.split_ascii_whitespace();
    let processor = words.next()?;
    let mut number = || u32::from_str_radix(words.next()?, 16).ok();
    let [_, bank, high, low] = number()?.to_be_bytes();
    let pc = u16::from_be_bytes([high, low]);
    let mode = number()?;
    let key = match processor {
        MAIN => Key::new(bank, pc, Mode(mode & 0x0fff_ffff)),
        SOUND => Key::of_sound(pc, mode != 0),
        SA1 => Key::new(bank, pc, Mode(mode & 0x0fff_ffff)).for_sa1(),
        CHIP => Key::of_chip(bank, pc, Mode(mode & 0x0fff_ffff)),
        _ => return None,
    };
    let size = if key.is_sa1() { IRAM } else { WRAM };
    let runs = words.map(|word| run(word, size));
    Some(Miss {
        key,
        runs: runs.collect::<Option<_>>()?,
    })
}

/// Bytes in a memory of this size.
fn run(word: &str, size: usize) -> Option<Run> {
    let (start, bytes) = word.split_once(':')?;
    let pairs = bytes.as_bytes().chunks(2);
    let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
    let run = Run {
        start: u32::from_str_radix(start, 16).ok()?,
        bytes: pairs.map(byte).collect::<Option<_>>()?,
    };
    // Compiled code compares these bytes without another check.
    let end = (run.start as usize).checked_add(run.bytes.len())?;
    (end <= size).then_some(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_again() {
        let in_rom = Miss {
            key: Key::new(0xc2, 0x869b, Mode(0x0a00_0c08)),
            runs: Vec::new(),
        };
        let in_ram = Miss {
            key: Key::new(0x7e, 0x4efd, Mode(0x0300_0000)),
            runs: vec![Run {
                start: 0x4efd,
                bytes: vec![0xa5, 0x01],
            }],
        };
        let sound = Miss {
            key: Key::of_sound(0x0873, true),
            runs: in_ram.runs.clone(),
        };
        let chip = Miss {
            key: Key::of_chip(0x01, 0x8301, Mode(0x1830)),
            runs: Vec::new(),
        };
        let sa1 = Miss {
            key: Key::new(0x00, 0x3010, Mode(0x0300_0000)).for_sa1(),
            runs: vec![Run {
                start: 0x7fe,
                bytes: vec![0xa5, 0x01],
            }],
        };
        let all = [in_rom, in_ram, sound, chip, sa1];
        let text = write(&all);
        assert_eq!(
            text,
            "65816 c2869b a000c08\n65816 7e4efd 3000000 04efd:a501\nspc700 0873 1 04efd:a501\ngsu 018301 0001830\nsa1 003010 3000000 007fe:a501\n"
        );
        assert_eq!(read(&text), all);
    }

    #[test]
    fn packed_graphics_are_read_again() {
        let all = [(0xc1_2345, 0x800), (0xff_ffff, 0x1_0000)].map(|(address, length)| Packed {
            address,
            megabytes: [0, 1, 0x82, 3],
            length,
        });
        let text = write_packed(&all);
        assert_eq!(
            text,
            "sdd1 c12345 00018203 800\nsdd1 ffffff 00018203 10000\n"
        );
        assert_eq!((read_packed(&text), read(&text)), (all.to_vec(), vec![]));
        let wrong = "gsu 018301 0001830\nsdd1 c12345\nsdd1 012345 0 1\nsdd1 c12345 0 0\nsdd1 c12345 0 10001\n";
        assert_eq!(read_packed(wrong), []);
    }

    #[test]
    fn lines_that_make_no_sense_are_left_out() {
        let text = "\nz80 1 2\nspc700 1\n65816\n65816 xyz 0\n65816 8000 0 123\n65816 8000 0 1:0g\n65816 8000 0 1ffff:0102\nsa1 8000 0 7ff:0102\n65816 8000 0\n";
        assert_eq!(read(text).len(), 1);
    }
}
