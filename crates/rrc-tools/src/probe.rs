//! Compares enhancement chips from the outside: a small program for the SNES reads and writes the
//! addresses that a script names, on our machine or on another core.
//!
//! The lines of a script, with hexadecimal numbers:
//! - `c MODE CHIPS MORE BATTERY TITLE`: the cartridge, by the bytes `$25`, `$26`, `$0F` and `$28` of
//!   its header
//! - `w ADDRESS BYTES`: writes all bytes to the same address
//! - `s ADDRESS BYTES`: writes the bytes to addresses in a row
//! - `r ADDRESS COUNT`: reads up to 256 times from the same address
//! - `m ADDRESS COUNT`: reads up to 256 addresses in a row
//! - `p COUNT`: waits for about 13 CPU cycles, `COUNT` times
//! - `g SCREEN BYTE`: gives a Super FX the memories by `$303A`, starts it by writing the byte to
//!   `$301F`, and waits until it stops. `$000300` then tells how many times it was asked
//! - `t ADDRESS BYTE`: writes the byte, and waits a millisecond in work RAM, for a chip that takes the
//!   ROM away
//! - `= BYTES`: what the read above gives
//! - `# ...`: a remark

use crate::frontend::Core;
use rrc_core::machine::Machine;

/// Built from `asm/probe.s`, which describes what it reads, by `build-test-roms.sh`.
const PROGRAM: &[u8] = include_bytes!("../asm/probe.bin");
/// Bytes for the program in each bank.
const HALF_BANK: usize = 0x8000;
const HEADER: usize = 0x7fc0;
/// Bytes of the data ROM of an SPC7110.
const DATA: usize = 0x20_0000;
/// Where a ROM above 4 MB has its first bank.
const EXTENDED: usize = 0x40_0000;
/// The program puts this and a last byte in front of what it reads, in work RAM.
const MARKER: &[u8] = b"rrc-probe-here!";
const DONE: u8 = 0xa5;
/// More frames than any script takes.
const FRAMES: u32 = 6000;
/// Another core makes a save state only after so many frames.
const STEP: u32 = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Write = 1,
    Read = 2,
    ReadAll = 3,
    Wait = 4,
    WriteAll = 5,
    Go = 6,
    Touch = 7,
}

/// How our machine runs a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Interpreted,
    Compiled,
    /// After every frame a new machine goes on from a save state.
    Moved,
}

#[derive(Clone, Debug, Default)]
pub struct Script {
    title: String,
    /// The bytes `$25`, `$26`, `$0F` and `$28` of the header.
    header: [u8; 4],
    lines: Vec<String>,
    /// The lines that read, and how many bytes each gives.
    reads: Vec<(usize, usize)>,
    /// What the program reads.
    bytes: Vec<u8>,
    answers: Vec<String>,
}

fn number(text: &str) -> Result<u32, String> {
    u32::from_str_radix(text, 16).map_err(|_| format!("{text} is not a hexadecimal number"))
}

fn byte(text: &str) -> Result<u8, String> {
    u8::try_from(number(text)?).map_err(|_| format!("{text} is not a byte"))
}

fn bytes(text: &str) -> Result<Vec<u8>, String> {
    let digits = text.as_bytes().chunks(2);
    digits
        .map(|pair| byte(&String::from_utf8_lossy(pair)))
        .collect()
}

/// Data to read and unpack, the same each time.
fn noise(length: usize) -> impl Iterator<Item = u8> {
    let mut state = 1_u64;
    (0..length).map(move |_| {
        state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        state.to_be_bytes()[0]
    })
}

impl Script {
    /// # Errors
    /// When a line is not understood.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut script = Self::default();
        for line in text.lines() {
            script.add(line)?;
        }
        Ok(script)
    }

    fn add(&mut self, line: &str) -> Result<(), String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            [] | ["#", ..] => {}
            ["=", answer] => {
                self.answers.push(answer.to_owned());
                return Ok(());
            }
            ["c", mode, chips, more, battery, ref title @ ..] => {
                self.header = [byte(mode)?, byte(chips)?, byte(more)?, byte(battery)?];
                self.title = title.join(" ");
            }
            ["w", address, data] => {
                for part in bytes(data)?.chunks(256) {
                    self.access(Kind::Write, address, part.len())?;
                    self.bytes.extend(part);
                }
            }
            ["s", address, data] => {
                let data = bytes(data)?;
                self.access(Kind::WriteAll, address, data.len())?;
                self.bytes.extend(data);
            }
            ["r", address, count] => self.read(Kind::Read, address, count)?,
            ["m", address, count] => self.read(Kind::ReadAll, address, count)?,
            ["p", count] => self.bytes.extend([Kind::Wait as u8, byte(count)?]),
            ["g", screen, high] => {
                self.bytes
                    .extend([Kind::Go as u8, byte(screen)?, byte(high)?]);
            }
            ["t", address, value] => {
                self.access(Kind::Touch, address, 0)?;
                self.bytes.push(byte(value)?);
            }
            _ => return Err(format!("what is {line}?")),
        }
        self.lines.push(line.to_owned());
        Ok(())
    }

    fn read(&mut self, kind: Kind, address: &str, count: &str) -> Result<(), String> {
        let count = number(count)? as usize;
        self.reads.push((self.lines.len(), count));
        self.access(kind, address, count)
    }

    fn access(&mut self, kind: Kind, address: &str, count: usize) -> Result<(), String> {
        let [low, middle, bank, _] = number(address)?.to_le_bytes();
        // The program takes 0 as 256.
        let count = u8::try_from(count % 256).unwrap_or_default();
        self.bytes.extend([kind as u8, low, middle, bank, count]);
        Ok(())
    }

    /// What the script says that each read gives.
    #[must_use]
    pub fn answers(&self) -> &[String] {
        &self.answers
    }

    /// The script with these answers.
    #[must_use]
    pub fn with_answers(&self, answers: &[String]) -> String {
        let mut answers = self.reads.iter().map(|read| read.0).zip(answers).peekable();
        let mut text = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            text += line;
            text += "\n";
            if let Some((_, answer)) = answers.next_if(|(read, _)| *read == index) {
                text += "= ";
                text += answer;
                text += "\n";
            }
        }
        text
    }

    /// The bytes of a bank in the ROM. The program uses only the last `HALF_BANK` of them.
    const fn bank(&self) -> usize {
        // $x3 is the SA-1, and not wired like $x1. $xA is the SPC7110.
        match self.header[0] & 0xf {
            1 | 5 | 0xa => 2 * HALF_BANK,
            _ => HALF_BANK,
        }
    }

    /// A ROM as large as the chip needs it, with data for the chips that read some.
    fn data(&self) -> Vec<u8> {
        let [mode, chips, ..] = self.header;
        let bank = self.bank();
        let banks = (2 + self.bytes.len() / HALF_BANK).next_power_of_two();
        let mut rom = vec![0; (banks * bank).max(0x8_0000)];
        if mode & 0xf == 5 {
            rom.resize(EXTENDED + 0x10_0000, 0);
        }
        if chips >> 4 == 4 {
            // The S-DD1 moves megabytes, so it gets four, and each bank begins with its number.
            rom.resize(0x40_0000, 0);
            for (number, bank) in rom.chunks_mut(bank).enumerate() {
                bank[0] = u8::try_from(number).unwrap_or_default();
            }
        }
        if mode & 0xf == 0xa {
            rom.resize(0x10_0000, 0);
            rom.extend(noise(DATA));
        }
        rom
    }

    /// A ROM that runs this.
    #[must_use]
    pub fn rom(&self) -> Vec<u8> {
        let [mode, chips, more, battery] = self.header;
        let bank = self.bank();
        let skipped = bank - HALF_BANK;
        let mut rom = self.data();
        let size = u8::try_from(rom.len().next_power_of_two().ilog2() - 10).unwrap_or_default();
        let parts = self.bytes.chunks(HALF_BANK);
        for (part, bank) in parts.zip(rom[bank..].chunks_mut(bank)) {
            bank[skipped..skipped + part.len()].copy_from_slice(part);
        }
        let start = if mode & 0xf == 5 { EXTENDED } else { 0 } + skipped;
        let first = &mut rom[start..start + HALF_BANK];
        first[..PROGRAM.len()].copy_from_slice(PROGRAM);
        let header = &mut first[HEADER - 0x10..];
        // The RAM of a Super FX, 32 KB.
        header[0x0d] = if chips >> 4 == 1 { 5 } else { 0 };
        header[0x0f] = more;
        header[0x10..0x25].fill(b' ');
        header[0x10..0x10 + self.title.len()].copy_from_slice(self.title.as_bytes());
        // A country, a company, a version and a checksum that looks right.
        header[0x25..0x30]
            .copy_from_slice(&[mode, chips, size, battery, 1, 0x33, 0, 0xff, 0xff, 0, 0]);
        // The reset vector.
        header[0x4c..0x4e].copy_from_slice(&[0x00, 0x80]);
        rom
    }

    /// What each read gave, once the program has ended. `memory` has all of the work RAM somewhere.
    fn results(&self, memory: &[u8]) -> Option<Vec<String>> {
        let mut places = memory.windows(MARKER.len() + 1);
        let place = places.position(|bytes| bytes.strip_prefix(MARKER) == Some(&[DONE]))?;
        let mut rest = &memory[place + MARKER.len() + 1..];
        let mut results = Vec::with_capacity(self.reads.len());
        for &(_, count) in &self.reads {
            let (bytes, after) = rest.split_at_checked(count)?;
            let digits: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            results.push(digits.concat());
            rest = after;
        }
        Some(results)
    }

    /// Runs this on our machine, and gives an answer for each read.
    ///
    /// # Errors
    /// When it does not end.
    pub fn run(&self, way: Way) -> Result<Vec<String>, String> {
        let rom = self.rom();
        let mut machine = Machine::new(&rom)?;
        if way == Way::Compiled {
            machine.start_recompiler()?;
        }
        let mut state = vec![0; machine.state_size()];
        for _ in 0..FRAMES {
            machine.run_frame([0; 2]);
            machine.compile_misses()?;
            if way == Way::Moved {
                machine.save_state(&mut state);
                machine = Machine::new(&rom)?;
                if !machine.load_state(&state) {
                    return Err("the state does not load".to_owned());
                }
            }
            if let Some(results) = self.results(machine.bus.space.wram()) {
                return Ok(results);
            }
        }
        Err("the script did not end".to_owned())
    }

    /// Runs this on another core. Its ROM is at `path`, because some cores read the file themselves.
    ///
    /// # Errors
    /// When it does not end, or when the core does not take the ROM.
    pub fn run_on(&self, core: &Core, path: &str) -> Result<Vec<String>, String> {
        let rom = std::fs::read(path).map_err(|error| error.to_string())?;
        core.load(path, &rom)?;
        for _ in 0..FRAMES / STEP {
            for _ in 0..STEP {
                core.run_unseen([0; 2]);
            }
            if let Some(results) = self.results(&core.state()?) {
                return Ok(results);
            }
        }
        Err("the script did not end".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_reads_and_writes() {
        let first: String = PROGRAM[..2].iter().map(|b| format!("{b:02x}")).collect();
        for mode in ["20", "21"] {
            let mut text =
                format!("c {mode} 00 00 00 PROBE\nw 7f1234 010203\nr 7f1234 2\n= 0303\n");
            text += &format!("p 3\nm 008000 2\n= {first}\n");
            text += "s 7f1235 040506\nm 7f1234 4\n= 03040506\n";
            // More than one bank.
            for _ in 0..200 {
                text += &format!("w 7f0000 {}\n", "77".repeat(256));
            }
            text += "m 7f0000 1\n= 77\n";
            let script = Script::parse(&text).unwrap();
            let results = script.run(Way::Interpreted).unwrap();
            assert_eq!(results, script.answers());
            assert_eq!(script.with_answers(&results), text);
        }
    }
}
