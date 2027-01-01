//! The cartridge: which board it is, and where its memory appears.
//!
//! Headers and memory maps follow fullsnes by Martin Korth, "SNES Cartridge ROM Header" and
//! "SNES Memory Map".

use crate::bus::memory::{Block, PAGE};
use crate::chips::sdd1::{self, Packed, Sdd1};
use crate::chips::{Chip, Label, Memories, gsu, obc1, st010};

/// How the ROM is wired to the address lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Board {
    LoRom,
    HiRom,
    ExLoRom,
    ExHiRom,
}

/// Where an address leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Rom(usize),
    Sram(usize),
    /// A register of the chip, or an address that it watches.
    Chip(u32),
    Nothing,
}

pub struct Cart {
    pub board: Board,
    pub pal: bool,
    pub rom: Block,
    pub sram: Block,
    pub chip: Chip,
}

const HEADER_LENGTH: usize = 0x50;
/// Where the header can be, and the board that puts it there.
const HEADERS: [(usize, Board); 4] = [
    (0x7fb0, Board::LoRom),
    (0xffb0, Board::HiRom),
    (0x40_7fb0, Board::ExLoRom),
    (0x40_ffb0, Board::ExHiRom),
];

#[derive(Clone, Copy)]
struct Header<'a>(&'a [u8]);

impl Header<'_> {
    const fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    /// How much this looks like a header of `board`.
    fn score(&self, board: Board, rom: &[u8]) -> i32 {
        let mode = self.0[0x25] & 0xef;
        let expected: &[u8] = match board {
            Board::LoRom => &[0x20, 0x22, 0x23],
            Board::HiRom => &[0x21, 0x2a],
            Board::ExLoRom => &[0x22],
            Board::ExHiRom => &[0x25],
        };
        let reset = self.word(0x4c);
        let sum_is_right = self.word(0x2c) ^ self.word(0x2e) == 0xffff;
        let title_is_text = self.0[0x10..0x25]
            .iter()
            .all(|&byte| byte == 0 || byte >= 0x20);
        let first = match board {
            Board::LoRom | Board::ExLoRom => usize::from(reset & 0x7fff),
            Board::HiRom | Board::ExHiRom => usize::from(reset),
        };
        // Programs start with SEI, CLC, SEC, a jump, a store or REP, not with BRK or an empty byte.
        let starts_well = rom.get(first).is_some_and(|op| {
            [0x78, 0x18, 0x38, 0x4c, 0x5c, 0x9c, 0xc2, 0xe2, 0x20, 0x22].contains(op)
        });
        let mut score = 0;
        score += if expected.contains(&mode) { 4 } else { 0 };
        score += if sum_is_right { 4 } else { 0 };
        score += if title_is_text { 1 } else { 0 };
        score += if starts_well { 2 } else { 0 };
        score + if reset >= 0x8000 { 2 } else { -8 }
    }
}

/// Removes the 512 bytes that a copier put in front of the ROM.
#[must_use]
pub fn without_copier_header(file: &[u8]) -> &[u8] {
    if file.len() % 1024 == 512 {
        &file[512..]
    } else {
        file
    }
}

impl Cart {
    /// Reads the header of a ROM without a copier header.
    ///
    /// # Errors
    /// When there is no SNES program in it.
    pub fn new(rom: &[u8]) -> Result<Self, &'static str> {
        let (board, header) = HEADERS
            .iter()
            .filter_map(|&(at, board)| Some((board, Header(rom.get(at..at + HEADER_LENGTH)?))))
            .max_by_key(|(board, header)| {
                // Of two equal headers the first counts. `max_by_key` would take the last.
                let place = HEADERS.iter().position(|entry| entry.1 == *board);
                (header.score(*board, rom), std::cmp::Reverse(place))
            })
            .ok_or("the file is too small for a SNES game")?;
        // A ROM above 4 MB cannot be on a plain board, whatever its header says.
        let is_large = rom.len() > 0x40_0000;
        let board = match board {
            Board::HiRom | Board::ExHiRom if is_large => Board::ExHiRom,
            Board::LoRom | Board::ExLoRom if is_large => Board::ExLoRom,
            Board::HiRom | Board::ExHiRom => Board::HiRom,
            Board::LoRom | Board::ExLoRom => Board::LoRom,
        };
        let mut rom = rom.to_vec();
        rom.resize(rom.len().next_multiple_of(PAGE), 0xff);
        let pal = matches!(header.0[0x29], 0x02..=0x0c | 0x11);
        let chip = Chip::new(Label {
            title: &header.0[0x10..0x25],
            chips: header.0[0x26],
            more: header.0[0x0f],
            pal,
        });
        let sram = match (&chip, header.0[0x28], header.0[0x0d]) {
            // Its RAM has a byte of its own, which older games do not have.
            (Chip::SuperFx(_), _, size @ 1..=7) => 0x400 << size,
            (Chip::SuperFx(_), ..) => 0x8000,
            (Chip::Obc1, ..) => obc1::RAM,
            (Chip::St010(_), ..) => st010::RAM,
            (_, 0, _) => 0,
            (_, size, _) => 0x400 << size.min(8),
        };
        Ok(Self {
            board,
            pal,
            rom: Block::new(rom),
            sram: Block::new(vec![0xff; sram]),
            chip,
        })
    }

    /// Where `address` leads on this board.
    #[must_use]
    pub fn place(&self, address: u32) -> Place {
        let bank = address as usize >> 16;
        let low = address as usize & 0xffff;
        match &self.chip {
            Chip::Sa1(chip) => {
                return match chip.rom_offset(address) {
                    Some(offset) => Place::Rom(mirror(offset, self.rom.len())),
                    None if is_watched_by_sa1(bank, low) => Place::Chip(address),
                    None => Place::Nothing,
                };
            }
            Chip::SuperFx(_) => return self.super_fx_place(address),
            Chip::Sdd1(chip) => return self.sdd1_place(chip, address),
            Chip::Spc7110(chip) => return chip.place(address, self.rom.len(), self.sram.len()),
            Chip::Dsp1(_)
            | Chip::Dsp2(_)
            | Chip::Cx4(_)
            | Chip::Obc1
            | Chip::St010(_)
            | Chip::Srtc(_)
            | Chip::None
            | Chip::Missing(_) => {}
        }
        if let Some(register) = self.register(address) {
            return Place::Chip(register);
        }
        if !self.sram.is_empty()
            && let Some(offset) = self.sram_offset(bank, low)
        {
            return Place::Sram(offset % self.sram.len());
        }
        match self.rom_offset(bank, low) {
            Some(offset) => Place::Rom(mirror(offset, self.rom.len())),
            None => Place::Nothing,
        }
    }

    /// Runs the chip until `now`, in clocks since power on.
    pub fn catch_up_chip(&mut self, now: u64) {
        let (chip, mut memories) = self.split();
        chip.catch_up(&mut memories, now);
    }

    /// Lets a running Super FX go on until `time`, but not to the end of its program. Gives the last
    /// moment at which it is certain to run. `None` when it stands still.
    pub fn run_chip_ahead(&mut self, time: u64) -> Option<u64> {
        let (chip, mut memories) = self.split();
        let chip = chip.gsu().filter(|chip| chip.is_running())?;
        Some(chip.run_ahead(time, &mut memories))
    }

    /// `Sa1::run_ahead`. `None` for any other chip too.
    pub fn run_sa1_ahead(&mut self, time: u64, watched: [(u32, u8); 2]) -> Option<u64> {
        let (chip, mut memories) = self.split();
        let Chip::Sa1(chip) = chip else {
            return None;
        };
        chip.run_ahead(time, watched, &mut memories)
    }

    /// Whether the chip unpacks what a DMA reads from a fixed address. Then it has done so already.
    pub fn unpack(&mut self, channel: usize, address: u32, length: usize) -> bool {
        let chip = self.chip.sdd1();
        chip.is_some_and(|chip| chip.unpack(self.rom.bytes(), channel, address, length))
    }

    /// Unpacks graphics before the game asks for them.
    pub fn unpack_early(&mut self, all: &[Packed]) {
        if let Some(chip) = self.chip.sdd1() {
            chip.unpack_early(self.rom.bytes(), all);
        }
    }

    /// What was unpacked, from this byte on.
    pub fn unpacked_from(&mut self, index: usize) -> &[u8] {
        self.chip
            .sdd1()
            .map_or(&[0], |chip| &chip.unpacked[index..])
    }

    /// The bytes from an address on, in memory that belongs to a chip which does nothing now.
    #[must_use]
    pub fn resting_bytes(&self, address: u32) -> Option<&[u8]> {
        let Chip::Sa1(chip) = &self.chip else {
            return None;
        };
        let chip = Some(chip).filter(|chip| chip.rests())?;
        chip.battery_from(self.sram.bytes(), address)
    }

    pub fn read_chip(&mut self, register: u32, open_bus: u8) -> u8 {
        let (chip, mut memories) = self.split();
        chip.read(&mut memories, register, open_bus)
    }

    pub fn write_chip(&mut self, register: u32, value: u8) {
        let (chip, mut memories) = self.split();
        chip.write(&mut memories, register, value);
    }

    const fn split(&mut self) -> (&mut Chip, Memories<'_>) {
        let memories = Memories {
            rom: &self.rom,
            battery: &mut self.sram,
        };
        (&mut self.chip, memories)
    }

    /// The board of the Super FX. The first 8 KB of its RAM are also in the lower banks.
    const fn super_fx_place(&self, address: u32) -> Place {
        let bank = address as usize >> 16 & 0x7f;
        let low = address as usize & 0xffff;
        let ram = match (bank, low) {
            (0x00..=0x3f, 0x3000..=0x34ff) => return Place::Chip(address & 0x3ff),
            (0x00..=0x3f, 0x6000..=0x7fff) => low & 0x1fff,
            (0x70 | 0x71, _) => (bank & 1) << 16 | low,
            (0x00..=0x3f, 0..=0x7fff) => return Place::Nothing,
            _ => {
                return match gsu::rom_offset(bank, low) {
                    Some(offset) => Place::Rom(mirror(offset, self.rom.len())),
                    None => Place::Nothing,
                };
            }
        };
        Place::Sram(ram % self.sram.len())
    }

    /// The board of the S-DD1.
    fn sdd1_place(&self, chip: &Sdd1, address: u32) -> Place {
        let bank = address as usize >> 16;
        let low = address as usize & 0xffff;
        let ram = match (bank & 0x7f, low) {
            (0x00..=0x3f, 0x4800..=0x480f) => return Place::Chip(address & 0xf),
            (0x00..=0x3f, 0x6000..=0x7fff) => low & 0x1fff,
            (0x70..=0x73, 0..=0x7fff) if bank < 0x80 => (bank & 3) << 15 | low,
            _ => {
                return match chip.rom_offset(bank, low) {
                    Some(offset) => Place::Rom(mirror(offset, self.rom.len())),
                    None => Place::Nothing,
                };
            }
        };
        if self.sram.is_empty() {
            return Place::Nothing;
        }
        Place::Sram(ram % self.sram.len())
    }

    /// The register of a chip that adds only a few addresses to a plain board.
    fn register(&self, address: u32) -> Option<u32> {
        // The upper half of the banks is like the lower one.
        let (bank, low) = (address as usize >> 16 & 0x7f, address as usize & 0xffff);
        match self.chip {
            Chip::Dsp1(_) | Chip::Dsp2(_) => self.dsp1_register(bank, low),
            Chip::Cx4(_) => (address & 0x40_e000 == 0x6000).then_some(address),
            Chip::Obc1 => {
                let is_there = match bank {
                    0x00..=0x3f => low & 0xe000 == 0x6000,
                    0x70 | 0x71 => low & 0x6000 == 0x6000,
                    _ => false,
                };
                is_there.then_some(address & 0x1fff)
            }
            Chip::St010(_) => {
                (matches!(bank, 0x68..=0x6f) && low < 0x8000).then_some(address & 0xfff)
            }
            Chip::Srtc(_) => (bank < 0x40 && matches!(low, 0x2800 | 0x2801)).then_some(address & 1),
            Chip::None
            | Chip::Sa1(_)
            | Chip::SuperFx(_)
            | Chip::Sdd1(_)
            | Chip::Spc7110(_)
            | Chip::Missing(_) => None,
        }
    }

    /// 0 for data, 1 for the status.
    fn dsp1_register(&self, bank: usize, low: usize) -> Option<u32> {
        let ports = match self.board {
            Board::HiRom | Board::ExHiRom if bank < 0x20 => 0x6000..0x8000,
            Board::LoRom if self.rom.len() <= 0x10_0000 && (0x20..0x40).contains(&bank) => {
                0x8000..0x1_0000
            }
            Board::LoRom if self.rom.len() > 0x10_0000 && (0x60..0x70).contains(&bank) => 0..0x8000,
            Board::HiRom | Board::ExHiRom | Board::LoRom | Board::ExLoRom => return None,
        };
        let half: usize = (ports.end - ports.start) / 2;
        let is_second = low >= ports.start + half;
        ports.contains(&low).then_some(is_second.into())
    }

    /// The chip can put something else here without `SnesBus::rom_moved`. So the recompiler must not
    /// count on what is there now.
    #[must_use]
    pub fn may_change(&self, address: u32) -> bool {
        match &self.chip {
            // Its RAM can be switched off, and only its first megabyte always shows the same.
            Chip::Spc7110(_) => address & 0x40_8000 == 0 || address & 0x30_0000 != 0,
            Chip::Sdd1(_) => address >= 0xd0_0000 && self.rom.len() > sdd1::PLAIN,
            Chip::Dsp1(_)
            | Chip::Dsp2(_)
            | Chip::Sa1(_)
            | Chip::SuperFx(_)
            | Chip::Cx4(_)
            | Chip::Obc1
            | Chip::St010(_)
            | Chip::Srtc(_)
            | Chip::None
            | Chip::Missing(_) => false,
        }
    }

    const fn rom_offset(&self, bank: usize, low: usize) -> Option<usize> {
        // Only the extended boards have more than 4 MB, and put the rest in the lower banks.
        let rest = if bank < 0x80 { 0x40_0000 } else { 0 };
        if bank & 0x40 == 0 && low < 0x8000 {
            return None;
        }
        let half_banks = (bank & 0x7f) << 15 | low & 0x7fff;
        let whole_banks = (bank & 0x3f) << 16 | low;
        Some(match self.board {
            Board::LoRom => half_banks,
            Board::ExLoRom => half_banks + rest,
            Board::HiRom => whole_banks,
            Board::ExHiRom => whole_banks + rest,
        })
    }

    fn sram_offset(&self, bank: usize, low: usize) -> Option<usize> {
        let high = bank & 0x7f;
        let small_window = (0x6000..0x8000).contains(&low) && high < 0x40;
        let there = match self.board {
            Board::LoRom | Board::ExLoRom => high >= 0x70 && low < 0x8000,
            Board::HiRom => small_window && high >= 0x20,
            Board::ExHiRom => small_window,
        };
        let offset = match self.board {
            Board::LoRom | Board::ExLoRom => (bank & 0x0f) << 15 | low,
            Board::HiRom | Board::ExHiRom => (bank & 0x1f) << 13 | low & 0x1fff,
        };
        there.then_some(offset)
    }
}

/// Its registers and memory, and the battery memory, which both CPUs use.
const fn is_watched_by_sa1(bank: usize, low: usize) -> bool {
    match bank {
        0x40..=0x4f => true,
        0x00..=0x3f | 0x80..=0xbf => {
            matches!(low, 0x2200..=0x23ff | 0x3000..=0x37ff | 0x6000..=0x7fff)
        }
        _ => false,
    }
}

/// Folds an offset into a ROM whose size need not be a power of two: the largest power of two
/// comes first, and the rest repeats after it.
pub const fn mirror(mut offset: usize, mut size: usize) -> usize {
    let mut base = 0;
    loop {
        if offset < size {
            return base + offset;
        }
        let half = offset.next_power_of_two() >> !offset.is_power_of_two() as u32;
        offset -= half;
        if size > half {
            base += half;
            size -= half;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rom_of_three_parts_repeats_its_last_part() {
        assert_eq!(mirror(0x2f_ffff, 0x30_0000), 0x2f_ffff);
        assert_eq!(mirror(0x30_0000, 0x30_0000), 0x20_0000);
        assert_eq!(mirror(0x50_1234, 0x30_0000), 0x10_1234);
        assert_eq!(mirror(0x7f_ffff, 0x08_0000), 0x07_ffff);
    }

    fn cart(board: Board, rom: usize, sram: usize) -> Cart {
        let (rom, sram) = (Block::new(vec![0; rom]), Block::new(vec![0; sram]));
        Cart {
            board,
            pal: false,
            rom,
            sram,
            chip: Chip::None,
        }
    }

    #[test]
    fn each_board_puts_its_memory_where_the_games_expect_it() {
        let lo = cart(Board::LoRom, 0x10_0000, 0x2000);
        assert_eq!(lo.place(0x00_8000), Place::Rom(0));
        assert_eq!(lo.place(0x81_ffff), Place::Rom(0xffff));
        assert_eq!(lo.place(0x70_2001), Place::Sram(1));
        assert_eq!(lo.place(0x00_6000), Place::Nothing);
        let hi = cart(Board::HiRom, 0x40_0000, 0x2000);
        assert_eq!(hi.place(0xc0_1234), Place::Rom(0x1234));
        assert_eq!(hi.place(0x00_8000), Place::Rom(0x8000));
        assert_eq!(hi.place(0x30_6005), Place::Sram(5));
        let ex = cart(Board::ExHiRom, 0x60_0000, 0x2000);
        assert_eq!(ex.place(0xc0_0000), Place::Rom(0));
        assert_eq!(ex.place(0x40_0000), Place::Rom(0x40_0000));
        assert_eq!(ex.place(0x00_8000), Place::Rom(0x40_8000));
    }

    #[test]
    fn the_dsp_1_is_where_each_board_has_it() {
        let with_chip = |board, rom| Cart {
            chip: Chip::Dsp1(Box::default()),
            ..cart(board, rom, 0x2000)
        };
        let hi = with_chip(Board::HiRom, 0x8_0000);
        assert_eq!(hi.place(0x00_6fff), Place::Chip(0));
        assert_eq!(hi.place(0x9f_7000), Place::Chip(1));
        assert_eq!(hi.place(0x20_6000), Place::Sram(0));
        let lo = with_chip(Board::LoRom, 0x10_0000);
        assert_eq!(lo.place(0x3f_bfff), Place::Chip(0));
        assert_eq!(lo.place(0xa0_c000), Place::Chip(1));
        assert_eq!(lo.place(0x00_c000), Place::Rom(0x4000));
        let large = with_chip(Board::LoRom, 0x20_0000);
        assert_eq!(large.place(0x60_3fff), Place::Chip(0));
        assert_eq!(large.place(0xef_4000), Place::Chip(1));
        assert_eq!(large.place(0x20_8000), Place::Rom(0x10_0000));
    }
}
