//! DMA and HDMA.
//!
//! Follows ares, `ares/sfc/cpu/dma.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::SnesBus;
use super::again::Line;
use super::clock::Clock;
use super::events::NEVER;
use super::memory::{PAGE, WRAM};
use crate::bits::{high_byte, long, low_byte, word};
use crate::ppu::held::{PATTERNS, Pattern, Transfer};
use crate::state::{Field, State};
use std::ops::RangeInclusive;

/// Clocks for one byte, and for the start of a transfer and of each channel.
pub(super) const BYTE: u64 = 8;
/// Where in line 0 the tables are first read, and where in each line HDMA runs.
const SETUP_CLOCK: u64 = 20;
const RUN_CLOCK: u64 = 1104;
/// The most bytes in a pattern.
pub(super) const LONGEST: usize = 4;
/// `$2133` changes more than the picture, and those after it are no registers of the picture to write to.
const FIRST_ODD: u8 = 0x33;
/// The registers before `$2133` that `take_from_picture` looks at are among these.
const FIRST_WATCHED: u8 = 0x0d;
const LAST_WATCHED: u8 = 0x20;
/// The registers of a transfer that fills work RAM.
const TO_WORK_RAM: [u8; 2] = [0x80; 2];
/// The registers that give the product of Mode 7, and those that give what is in the memory of the PPU.
const PRODUCT: RangeInclusive<u8> = 0x34..=0x36;
const PICTURE_MEMORY: RangeInclusive<u8> = 0x38..=0x3b;
/// The places in `Channel::positions`.
const TABLE: usize = 0;
const COUNT: usize = 1;
/// Bits of the control register.
const FIXED: u8 = 0x08;
const DOWN: u8 = 0x10;
const INDIRECT: u8 = 0x40;
const TO_CPU: u8 = 0x80;

/// Its size makes it cheap to find one of the eight.
#[derive(Clone, Debug)]
#[repr(align(16))]
pub struct Channel {
    control: u8,
    /// The register at `$2100` that it writes.
    target: u8,
    source: u16,
    bank: u8,
    indirect_bank: u8,
    /// Where HDMA is in its table (`TABLE`), and where in its data when that is not in the table (`COUNT`). For DMA
    /// this is the number of bytes left.
    pub(super) positions: [u16; 2],
    /// The bank with the data of HDMA, and whether it is indirect, which tells the position.
    pub(super) data: (u8, bool),
    unused: u8,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            control: 0xff,
            target: 0xff,
            source: 0xffff,
            bank: 0xff,
            indirect_bank: 0xff,
            positions: [0xffff; 2],
            data: (0xff, true),
            unused: 0xff,
        }
    }
}

impl Channel {
    pub(super) const fn pattern(&self) -> Pattern {
        PATTERNS[(self.control & 7) as usize]
    }

    const fn find_data(&mut self) {
        self.data = if self.control & INDIRECT != 0 {
            (self.indirect_bank, true)
        } else {
            (self.bank, false)
        };
    }

    /// The next two registers that it uses, if all of them only fill the memory of the PPU, or work RAM, or read what
    /// nothing changes meanwhile.
    fn memory_registers(&self, step: usize) -> Option<[u8; 2]> {
        let pattern = self.pattern();
        let registers = [step, step + 1].map(|at| self.target.wrapping_add(pattern.offset(at)));
        let is_simple = if self.control & TO_CPU != 0 {
            let all_are = |range: RangeInclusive<u8>| registers.iter().all(|at| range.contains(at));
            all_are(PRODUCT) || all_are(PICTURE_MEMORY)
        } else {
            let is_memory = |&register| matches!(register, 0x04 | 0x18 | 0x19 | 0x22);
            registers.iter().all(is_memory) || registers == TO_WORK_RAM
        };
        (pattern.length() <= 2 && is_simple).then_some(registers)
    }

    fn read_register(&self, register: u8) -> Option<u8> {
        Some(match register {
            0x0 => self.control,
            0x1 => self.target,
            0x2 => low_byte(self.source),
            0x3 => high_byte(self.source),
            0x4 => self.bank,
            0x5 => low_byte(self.positions[COUNT]),
            0x6 => high_byte(self.positions[COUNT]),
            0x7 => self.indirect_bank,
            0x8 => low_byte(self.positions[TABLE]),
            0x9 => high_byte(self.positions[TABLE]),
            0xb | 0xf => self.unused,
            _ => return None,
        })
    }

    fn write_register(&mut self, register: u8, value: u8) {
        match register {
            0x0 => self.control = value,
            0x1 => self.target = value,
            0x2 => self.source = word(value, high_byte(self.source)),
            0x3 => self.source = word(low_byte(self.source), value),
            0x4 => self.bank = value,
            0x5 => self.positions[COUNT] = word(value, high_byte(self.positions[COUNT])),
            0x6 => self.positions[COUNT] = word(low_byte(self.positions[COUNT]), value),
            0x7 => self.indirect_bank = value,
            0x8 => self.positions[TABLE] = word(value, high_byte(self.positions[TABLE])),
            0x9 => self.positions[TABLE] = word(low_byte(self.positions[TABLE]), value),
            0xb | 0xf => self.unused = value,
            _ => {}
        }
        if matches!(register, 0x0 | 0x4 | 0x7) {
            self.find_data();
        }
    }
}

pub struct Dma {
    pub(super) channels: [Channel; 8],
    pub(super) line_before: Line,
    /// For each channel, the lines left in this table entry, and in bit 7 whether to repeat. They are
    /// together because in most lines all of them only count down.
    lines: [u8; 8],
    /// The channels of a transfer that is running.
    running: u8,
    /// `$420C`
    hdma: u8,
    /// The channels whose table has ended for this frame.
    done: u8,
    /// The channels that transfer data in this line.
    transfers: u8,
    /// The tables were read in this frame.
    set_up: bool,
    /// The next line that HDMA runs in.
    line: u16,
}

impl Default for Dma {
    fn default() -> Self {
        Self {
            channels: Default::default(),
            line_before: Line::default(),
            lines: [0xff; 8],
            running: 0,
            hdma: 0,
            done: 0,
            transfers: 0,
            set_up: false,
            line: 0,
        }
    }
}

/// The lowest bit of each byte.
const ONES: u64 = 0x0101_0101_0101_0101;

/// The lowest bit of a byte for each bit of `mask`.
const fn spread(mask: u8) -> u64 {
    let bits = (mask as u64 * ONES) & 0x8040_2010_0804_0201;
    (bits + 0x7f * ONES) >> 7 & ONES
}

/// The highest bit of each byte.
const fn highest_bits(bytes: u64) -> u8 {
    let [.., bits] = ((bytes >> 7 & ONES).wrapping_mul(0x0102_0408_1020_4080)).to_le_bytes();
    bits
}

impl Dma {
    pub fn read(&self, address: u16) -> Option<u8> {
        let index = usize::from(address >> 4 & 7);
        match low_byte(address & 0xf) {
            0xa => Some(self.lines[index]),
            register => self.channels[index].read_register(register),
        }
    }

    pub fn write(&mut self, address: u16, value: u8) {
        let index = usize::from(address >> 4 & 7);
        match low_byte(address & 0xf) {
            0xa => self.lines[index] = value,
            register => self.channels[index].write_register(register, value),
        }
    }

    /// Counts one line down for all channels in `active` at once. False, with nothing done, if one of
    /// them may have to read its table.
    fn count_down(&mut self, active: u8) -> bool {
        let (lines, ones) = (u64::from_le_bytes(self.lines), spread(active));
        // The highest bit of each byte whose count is 2 or more.
        let goes_on = (lines & (0x7f * ONES)) + 0x7e * ONES;
        if ones & !(goes_on >> 7) != 0 {
            return false;
        }
        let lines = lines - ones;
        self.lines = lines.to_le_bytes();
        self.transfers = self.transfers & !active | highest_bits(lines) & active;
        true
    }

    /// The channels with HDMA left in this frame.
    const fn active(&self) -> u8 {
        self.hdma & !self.done
    }

    /// All HDMA goes to registers of the PPU.
    pub fn only_draws(&self) -> bool {
        each(self.active()).all(|index| {
            let channel = &self.channels[index];
            channel.control & TO_CPU == 0 && channel.target < 0x3c
        })
    }

    pub const fn start_frame(&mut self) {
        (self.done, self.transfers) = (0, 0);
        (self.set_up, self.line) = (false, 0);
    }

    /// `$420C`. Lines that have passed are not made up for.
    pub fn enable_hdma(&mut self, clock: &Clock, value: u8) {
        self.hdma = value;
        self.set_up |= clock.now >= clock.time_of(0, SETUP_CLOCK);
        let position = clock.position();
        let passed = u64::from(position.clock) >= RUN_CLOCK;
        self.line = self.line.max(position.line + u16::from(passed));
    }

    /// When HDMA must run next. `last_line` is the first line of vertical blank.
    pub fn next_hdma(&self, clock: &Clock, last_line: u16) -> u64 {
        if self.hdma == 0 {
            NEVER
        } else if !self.set_up {
            clock.time_of(0, SETUP_CLOCK)
        } else if self.line < last_line && self.active() != 0 {
            clock.time_of(self.line, RUN_CLOCK)
        } else {
            NEVER
        }
    }
}

/// The CPU's side of a transfer cannot reach the registers.
const fn is_register(address: u32) -> bool {
    address & 0x40_ff00 == 0x2100
        || address & 0x40_fe00 == 0x4000
        || address & 0x40_ffe0 == 0x4200
        || address & 0x40_ff80 == 0x4300
}

const fn with_bit(mask: u8, index: usize, is_on: bool) -> u8 {
    mask & !(1 << index) | (is_on as u8) << index
}

/// The numbers of the bits that are set, the lowest first.
fn each(mut mask: u8) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let index = mask.trailing_zeros() as usize;
        mask &= mask.checked_sub(1)?;
        Some(index)
    })
}

impl SnesBus {
    /// `$420B`: runs every channel in `mask` at once.
    pub(super) fn run_dma(&mut self, mask: u8) {
        if mask == 0 {
            return;
        }
        self.dma.running = mask;
        self.clock.now = (self.clock.now + 1).next_multiple_of(BYTE) + BYTE;
        for channel in each(mask) {
            // HDMA may have ended it meanwhile.
            if self.dma.running >> channel & 1 != 0 {
                self.clock.now += BYTE;
                self.run_channel(channel);
            }
        }
        self.dma.running = 0;
    }

    /// Whether the chip of the cartridge unpacks this transfer.
    fn unpack(&mut self, index: usize) -> bool {
        let channel = &self.dma.channels[index];
        if channel.control & (FIXED | TO_CPU) != FIXED {
            return false;
        }
        let address = long(channel.bank, channel.source);
        let length = usize::from(channel.positions[COUNT].wrapping_sub(1)) + 1;
        self.cart.unpack(index, address, length)
    }

    fn run_channel(&mut self, index: usize) {
        let is_packed = self.unpack(index);
        let mut step = 0;
        loop {
            step += usize::from(self.run_together(index, step, is_packed));
            let channel = &mut self.dma.channels[index];
            let address = long(channel.bank, channel.source);
            let register = channel.target.wrapping_add(channel.pattern().offset(step));
            if channel.control & FIXED == 0 {
                let down = channel.control & DOWN != 0;
                channel.source = channel.source.wrapping_add(if down { 0xffff } else { 1 });
            }
            channel.positions[COUNT] = channel.positions[COUNT].wrapping_sub(1);
            let to_cpu = channel.control & TO_CPU != 0;
            let finished = channel.positions[COUNT] == 0;
            if is_packed {
                self.clock.now += BYTE;
                self.open_bus = self.cart.unpacked_from(step)[0];
                self.write_b(register, self.open_bus);
            } else {
                self.transfer(address, register, to_cpu);
            }
            if self.clock.now >= self.hdma_at.min(self.events.next_event()) {
                self.end_hold();
                self.sync();
            }
            // HDMA on the same channel ends a transfer.
            if finished || self.dma.running >> index & 1 == 0 {
                return;
            }
            step += 1;
        }
    }

    /// Gives the PPU all bytes but the last one that come before anything else can happen, as if each
    /// was sent alone. Gives their number.
    fn run_together(&mut self, index: usize, step: usize, is_packed: bool) -> u16 {
        let channel = &self.dma.channels[index];
        let is_fixed = channel.control & FIXED != 0;
        let is_down = channel.control & DOWN != 0 && !is_fixed;
        let to_cpu = channel.control & TO_CPU != 0;
        let registers = channel.memory_registers(step);
        let Some(registers) = registers.filter(|_| !self.plain) else {
            return 0;
        };
        let address = long(channel.bank, channel.source);
        if to_cpu || registers == TO_WORK_RAM {
            let most = self.bytes_until(index, self.hdma_at.min(self.events.next_event()));
            return match (to_cpu, is_down, is_fixed) {
                (true, false, false) => self.read_picture_run(index, registers, most),
                (false, false, _) if !is_packed => self.fill_work_ram(index, address, most),
                _ => 0,
            };
        }
        let (line, end) = self.next_byte_line();
        let most = self.bytes_until(index, end);
        let bytes = if is_packed {
            Some(self.cart.unpacked_from(step))
        } else if is_down {
            self.space.page_up_to(address)
        } else {
            let bytes = self.space.rest_of_page(address);
            bytes.or_else(|| self.cart.resting_bytes(address))
        };
        let Some(bytes) = bytes.filter(|_| most > 0) else {
            return 0;
        };
        let channel = &mut self.dma.channels[index];
        let count = if is_fixed && !is_packed {
            self.open_bus = bytes[0];
            let bytes = std::iter::repeat(bytes[0]);
            self.ppu.write_run(line, registers, most, bytes);
            most
        } else if is_down {
            let count = u16::try_from(bytes.len()).map_or(most, |length| most.min(length));
            let bytes = &bytes[bytes.len() - usize::from(count)..];
            self.open_bus = bytes[0];
            let bytes = bytes.iter().rev().copied();
            self.ppu.write_run(line, registers, count, bytes);
            channel.source = channel.source.wrapping_sub(count);
            count
        } else {
            let count = u16::try_from(bytes.len()).map_or(most, |length| most.min(length));
            // The source may go on where there is no memory. Then this byte stays on the bus.
            self.open_bus = bytes[usize::from(count) - 1];
            let bytes = bytes.iter().copied();
            self.ppu.write_run(line, registers, count, bytes);
            let way = if is_packed { 0 } else { count };
            channel.source = channel.source.wrapping_add(way);
            count
        };
        channel.positions[COUNT] = channel.positions[COUNT].wrapping_sub(count);
        self.clock.now += BYTE * u64::from(count);
        count
    }

    /// The bytes that a channel moves before `end`, without the last one of the transfer.
    fn bytes_until(&self, index: usize, end: u64) -> u16 {
        let left = self.dma.channels[index].positions[COUNT].wrapping_sub(1);
        let time = end.saturating_sub(self.clock.now + 1) / BYTE;
        u16::try_from(time).map_or(left, |time| left.min(time))
    }

    /// The same for bytes that go from the PPU to work RAM, at most `most`.
    fn read_picture_run(&mut self, index: usize, registers: [u8; 2], most: u16) -> u16 {
        let channel = &self.dma.channels[index];
        let address = long(channel.bank, channel.source);
        if !Self::is_work_ram(address) {
            return 0;
        }
        // In the banks of the program it is only the first page.
        let whole = if address & 0x40_0000 != 0 {
            0x1_ffff
        } else {
            0x1fff
        };
        let from = address as usize & whole;
        let count = usize::from(most).min(PAGE - from % PAGE);
        let values = PRODUCT
            .contains(&registers[0])
            .then(|| registers.map(|register| self.read_picture(register)));
        let to = &mut self.space.wram_mut()[from..from + count];
        if let Some(values) = values {
            for (to, value) in to.iter_mut().zip(values.into_iter().cycle()) {
                *to = value;
            }
        } else {
            self.ppu.read_run(registers, to);
        }
        let count = u16::try_from(count).unwrap_or(0);
        let channel = &mut self.dma.channels[index];
        channel.source = channel.source.wrapping_add(count);
        channel.positions[COUNT] = channel.positions[COUNT].wrapping_sub(count);
        self.clock.now += BYTE * u64::from(count);
        count
    }

    /// The same for bytes that go to work RAM, at most `most`.
    fn fill_work_ram(&mut self, index: usize, address: u32, most: u16) -> u16 {
        let to = self.registers.wram_address as usize;
        let Some(source) = self.space.rest_of_page(address) else {
            return 0;
        };
        let is_fixed = self.dma.channels[index].control & FIXED != 0;
        // The bytes go through here, because the source and work RAM may not be borrowed together.
        let mut bytes = [source[0]; 256];
        let mut count = bytes.len().min(most.into()).min(WRAM - to);
        if !is_fixed {
            count = count.min(source.len());
            bytes[..count].copy_from_slice(&source[..count]);
        }
        if count == 0 || Self::is_work_ram(address) {
            return 0;
        }
        self.space.wram_mut()[to..to + count].copy_from_slice(&bytes[..count]);
        self.open_bus = bytes[count - 1];
        let count = u16::try_from(count).unwrap_or(0);
        self.registers.wram_address = (self.registers.wram_address + u32::from(count)) & 0x1_ffff;
        let channel = &mut self.dma.channels[index];
        if !is_fixed {
            channel.source = channel.source.wrapping_add(count);
        }
        channel.positions[COUNT] = channel.positions[COUNT].wrapping_sub(count);
        self.clock.now += BYTE * u64::from(count);
        count
    }

    /// The first line that the next byte changes, and how long that and everything else stays so.
    fn next_byte_line(&mut self) -> (u16, u64) {
        self.clock.now += BYTE;
        let line = self.picture_line();
        self.clock.now -= BYTE;
        let next = self.hdma_at.min(self.events.next_event());
        (line, next.min(self.picture_line_until))
    }

    fn transfer(&mut self, address: u32, register: u8, to_cpu: bool) {
        // Work RAM cannot be on both sides.
        let both_work_ram = register == 0x80 && Self::is_work_ram(address);
        self.clock.now += BYTE;
        if to_cpu {
            let value = if both_work_ram {
                0
            } else {
                self.read_b(register)
            };
            self.write_a(address, value);
        } else {
            let value = self.read_a(address);
            if !both_work_ram {
                self.write_b(register, value);
            }
        }
    }

    const fn is_work_ram(address: u32) -> bool {
        address & 0xfe_0000 == 0x7e_0000 || address & 0x40_e000 == 0
    }

    fn read_a(&mut self, address: u32) -> u8 {
        let value = if let Some((value, _)) = self.space.read(address) {
            value
        } else if is_register(address) {
            0
        } else {
            self.read_board(address)
        };
        self.open_bus = value;
        value
    }

    fn write_a(&mut self, address: u32, value: u8) {
        if self.space.write(address, value).is_none() && !is_register(address) {
            self.write_board(address, value);
        }
    }

    /// Runs the HDMA that is due. It writes with the time when it was due, not the time now.
    pub(super) fn run_hdma(&mut self) {
        // Compiled code does not keep the last byte on the bus.
        self.open_bus = 0;
        let active = self.dma.active();
        self.dma.running &= !active;
        self.clock.now = (self.clock.now + 1).next_multiple_of(BYTE) + BYTE;
        if self.dma.set_up {
            self.picture_line = self.dma.line + 1;
            self.picture_line_until = self.clock.time_of(self.dma.line + 1, 0);
            // A channel can only end by itself, in `advance`.
            let channels = active & self.dma.transfers;
            if channels != 0 && !self.send_again(channels) {
                let mut is_new = false;
                for index in each(channels) {
                    let sent = self.go_on(index);
                    is_new |= sent.unwrap_or_else(|| self.transfer_line(index));
                }
                self.dma.line_before.forget();
                if !is_new {
                    self.note_line(channels);
                }
            }
            if self.dma.count_down(active) {
                // The hardware reads the tables in any case, and drops the bytes.
                self.clock.now += BYTE * u64::from(active.count_ones());
            } else {
                for index in each(active) {
                    self.advance(index);
                }
            }
            self.dma.line += 1;
        } else {
            self.dma.set_up = true;
            for index in 0..8 {
                self.set_up_channel(index);
            }
        }
        self.plan_hdma();
    }

    /// The short way for a channel that goes on where nobody has disturbed it. Tells whether it sent anything new. None,
    /// with nothing done, if it needs the long way.
    #[inline]
    fn go_on(&mut self, index: usize) -> Option<bool> {
        let channel = &mut self.dma.channels[index];
        let (bank, is_indirect) = channel.data;
        let position = &mut channel.positions[usize::from(is_indirect)];
        let rest = self.space.rest_of_page(long(bank, *position));
        let bytes = *rest?.first_chunk::<LONGEST>()?;
        let values = u32::from_le_bytes(bytes);
        let is_late = self.clock.now + BYTE * LONGEST as u64 >= self.picture_line_until;
        let next = self.ppu.go_on(self.picture_line, index, values, is_late)?;
        if next.is_new || !next.is_simple {
            self.watch_transfer(next.target, next.pattern, values, next.is_new);
        }
        let length = next.pattern.length();
        let channel = &mut self.dma.channels[index];
        let position = &mut channel.positions[usize::from(is_indirect)];
        *position = position.wrapping_add(length.into());
        self.clock.now += BYTE * u64::from(length);
        self.open_bus = bytes[usize::from(length - 1) & 3];
        Some(next.is_new)
    }

    /// As `watch_picture`, for what HDMA wrote or left out.
    #[inline]
    fn watch_transfer(&mut self, target: u8, pattern: Pattern, values: u32, is_new: bool) {
        if !is_new {
            if let Some(value) = self.ppu.mode7_latch() {
                self.registers.set_mode7_latch(value);
            }
        } else if target <= LAST_WATCHED && target + pattern.last() >= FIRST_WATCHED {
            for (offset, value) in pattern.offsets().zip(values.to_le_bytes()) {
                self.take_from_picture(target + offset, value);
            }
        }
    }

    pub(super) fn plan_hdma(&mut self) {
        self.hdma_at = self.dma.next_hdma(&self.clock, self.events.last_line);
        self.plan_late();
    }

    fn set_up_channel(&mut self, index: usize) {
        let enabled = self.dma.hdma >> index & 1 != 0;
        self.dma.transfers |= 1 << index;
        let channel = &mut self.dma.channels[index];
        if enabled {
            channel.positions[TABLE] = channel.source;
            self.dma.lines[index] = 0;
            self.reload(index);
        }
    }

    fn read_table(&mut self, index: usize) -> u8 {
        let channel = &mut self.dma.channels[index];
        let address = long(channel.bank, channel.positions[TABLE]);
        channel.positions[TABLE] = channel.positions[TABLE].wrapping_add(1);
        self.clock.now += BYTE;
        self.read_a(address)
    }

    /// Reads the next entry of the table.
    fn reload(&mut self, index: usize) {
        let lines = self.read_table(index);
        self.dma.done = with_bit(self.dma.done, index, lines == 0);
        self.dma.transfers = with_bit(self.dma.transfers, index, lines != 0);
        self.dma.lines[index] = lines;
        if self.dma.channels[index].control & INDIRECT == 0 {
            return;
        }
        let low = self.read_table(index);
        self.dma.channels[index].positions[COUNT] = word(0, low);
        // The last channel to end does not read the second half.
        let others = self.dma.active() & 0xfe << index;
        if lines != 0 || others != 0 {
            let high = self.read_table(index);
            self.dma.channels[index].positions[COUNT] = word(low, high);
        }
    }

    /// The long way. False if it is certain that it sent nothing new.
    fn transfer_line(&mut self, index: usize) -> bool {
        let channel = &mut self.dma.channels[index];
        let (target, pattern) = (channel.target, channel.pattern());
        let to_cpu = channel.control & TO_CPU != 0;
        let (bank, is_indirect) = channel.data;
        let position = &mut channel.positions[usize::from(is_indirect)];
        let mut from = *position;
        // A transfer cannot reach these registers, so nobody sees that this comes first.
        *position = from.wrapping_add(pattern.length().into());
        if !to_cpu && let Some(is_new) = self.draw_together(index, long(bank, from)) {
            return is_new;
        }
        for offset in pattern.offsets() {
            self.transfer(long(bank, from), target.wrapping_add(offset), to_cpu);
            from = from.wrapping_add(1);
        }
        true
    }

    /// Gives the PPU all bytes of a line at once, if nothing comes between them. Most HDMA is like that.
    #[inline]
    fn draw_together(&mut self, index: usize, address: u32) -> Option<bool> {
        let channel = &self.dma.channels[index];
        let (target, pattern) = (channel.target, channel.pattern());
        let mode = channel.control & 7;
        let end = self.clock.now + BYTE * u64::from(pattern.length());
        let last = target.saturating_add(pattern.last());
        let is_odd = last >= FIRST_ODD;
        if is_odd || end >= self.picture_line_until || self.plain {
            return None;
        }
        let rest = self.space.rest_of_page(address);
        let bytes = *rest?.first_chunk::<LONGEST>()?;
        let values = u32::from_le_bytes(bytes);
        let transfer = Transfer {
            channel: index,
            target,
            mode,
            pattern,
            values,
        };
        let is_new = self.ppu.write_together(self.picture_line, &transfer);
        self.watch_transfer(target, pattern, values, is_new);
        self.open_bus = pattern.last_of(values);
        self.clock.now = end;
        Some(is_new)
    }

    fn advance(&mut self, index: usize) {
        let lines = &mut self.dma.lines[index];
        *lines = lines.wrapping_sub(1);
        if *lines & 0x7f == 0 {
            return self.reload(index);
        }
        let repeats = *lines & 0x80 != 0;
        self.dma.transfers = with_bit(self.dma.transfers, index, repeats);
        self.clock.now += BYTE;
    }
}

impl Channel {
    fn transfer(&mut self, lines: &mut u8, state: &mut State) {
        let [table, count] = &mut self.positions;
        state.all(&mut [
            &mut self.control,
            &mut self.target,
            &mut self.source,
            &mut self.bank,
            count,
            &mut self.indirect_bank,
            table,
            lines,
            &mut self.unused,
        ]);
        self.find_data();
    }
}

impl Field for Dma {
    fn transfer(&mut self, state: &mut State) {
        let channels = self.channels.iter_mut().zip(&mut self.lines);
        for (index, (channel, lines)) in channels.enumerate() {
            channel.transfer(lines, state);
            for mask in [&mut self.done, &mut self.transfers] {
                let mut is_on = *mask >> index & 1 != 0;
                is_on.transfer(state);
                *mask = with_bit(*mask, index, is_on);
            }
        }
        state.all(&mut [
            &mut self.running,
            &mut self.hdma,
            &mut self.set_up,
            &mut self.line,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Bus;
    use crate::cart::Cart;

    struct Random(u32);

    impl Random {
        fn below(&mut self, end: u32) -> u32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) % end
        }

        fn byte(&mut self) -> u8 {
            self.below(256).to_le_bytes()[0]
        }

        fn pick(&mut self, values: &[u8]) -> u8 {
            values[usize::from(self.byte()) % values.len()]
        }
    }

    #[test]
    fn counting_down_at_once_does_the_same_as_channel_by_channel() {
        let mut random = Random(5);
        let mut done = 0;
        for _ in 0..20_000 {
            let counts = [0, 1, 2, 3, 0x7f, 0x80, 0x81, 0x82, 0x83, 0xff, 0x40, 0xc0];
            let lines = std::array::from_fn(|_| random.pick(&counts));
            let (active, transfers) = (random.byte() & random.byte(), random.byte());
            let mut dma = Dma {
                lines,
                transfers,
                ..Dma::default()
            };
            let is_near = each(active).any(|index| lines[index] & 0x7f < 2);
            assert_eq!(dma.count_down(active), !is_near);
            let (mut lines, mut transfers) = (lines, transfers);
            if !is_near {
                done += 1;
                for index in each(active) {
                    lines[index] -= 1;
                    transfers = with_bit(transfers, index, lines[index] & 0x80 != 0);
                }
            }
            assert_eq!((dma.lines, dma.transfers), (lines, transfers));
        }
        assert!(done > 1000);
    }

    fn state(bus: &mut SnesBus) -> Vec<u8> {
        let mut size = State::measure();
        Field::transfer(bus, &mut size);
        let mut bytes = vec![0; size.size()];
        Field::transfer(bus, &mut State::save(&mut bytes));
        bytes
    }

    /// The writes that set a transfer up and start it, perhaps with HDMA next to it.
    fn transfer(random: &mut Random) -> Vec<(u32, u8)> {
        let channel = random.below(8);
        let register = 0x4300 | channel << 4;
        let step = random.pick(&[0x80, 0x80, 0x80, 0x00, 0x81, 0x84]);
        let mut writes = vec![(0x2115, step), (0x2116, random.byte())];
        let brightness = (0x2100, random.pick(&[0x80, 0x80, 0x0f]));
        writes.push(brightness);
        let modes = [
            0, 1, 1, 1, 2, 3, 4, 8, 9, 0x10, 0x11, 0x42, 0x80, 0x80, 0x81, 0x88, 0x90,
        ];
        let targets = [
            0x18, 0x18, 0x18, 0x22, 0x04, 0x19, 0x80, 0x80, 0x7f, 0x2c, 0x33, 0x39, 0x39, 0x3a,
            0x38, 0x3b, 0x34, 0x35, 0x36, 0x37,
        ];
        // Near the end of work RAM, where the address begins again.
        writes.extend([(0x2181, random.byte()), (0x2182, 0xfe), (0x2183, 1)]);
        writes.push((register, random.pick(&modes)));
        writes.push((register | 1, random.pick(&targets)));
        writes.push((register | 2, random.byte()));
        writes.push((register | 3, random.byte()));
        writes.push((register | 4, random.pick(&[0x7e, 0x7f, 0x00, 0x00, 0xc0])));
        // The chip of the cartridge unpacks what comes from there, if it is asked to.
        let asked = random.pick(&[0, 1]) << channel;
        writes.extend([(0x4800, asked), (0x4801, asked)]);
        writes.push((register | 5, random.byte()));
        writes.push((register | 6, random.pick(&[0, 1, 8, 0x40])));
        // HDMA on channel 0, to any register of the PPU and those after them.
        writes.extend([
            (0x4300, random.pick(&modes)),
            (0x4301, random.byte() & 0x3f),
        ]);
        writes.push((0x420c, random.pick(&[0, 0, 0x81])));
        writes.push((0x420b, 1 << channel));
        // Both must have drawn the same lines, and the one that leaves writes of HDMA out may be behind.
        writes.push(brightness);
        writes
    }

    #[test]
    fn a_run_does_the_same_as_its_bytes() {
        let mut random = Random(1);
        let mut rom = vec![0; 0x8000];
        rom[..0x7f00].fill_with(|| random.byte());
        // An S-DD1.
        rom[0x7fd6] = 0x43;
        let mut both = [true, false].map(|plain| {
            let mut bus = SnesBus::new(Cart::new(&rom).unwrap());
            bus.plain = plain;
            bus
        });
        let memory: Vec<u8> = (0..0x2_0000).map(|_| random.byte()).collect();
        for bus in &mut both {
            bus.space.wram_mut().copy_from_slice(&memory);
        }
        for round in 0..1000 {
            let writes = transfer(&mut random);
            let pause = u64::from(random.below(4000));
            let [plain, fast] = both.each_mut().map(|bus| {
                for &(address, value) in &writes {
                    bus.write(address, value);
                }
                let after = state(bus);
                bus.clock.now += pause;
                bus.sync();
                after
            });
            assert!(plain == fast, "round {round}: {writes:x?}");
        }
    }

    /// Tables that begin with 127 lines of data, which mostly repeats after 1, 2 or 4 bytes.
    fn fill_with_tables(random: &mut Random, memory: &mut [u8]) {
        for table in memory.chunks_mut(0x300) {
            let period = random.pick(&[1, 2, 4]);
            let mut bytes = [0; 4].map(|_| random.byte());
            for (at, byte) in table.iter_mut().enumerate() {
                if random.below(150) == 0 {
                    bytes[random.below(4) as usize] = random.byte();
                }
                *byte = bytes[at % usize::from(period)];
            }
            table[0] = 0xff;
        }
    }

    /// Something that the CPU does while HDMA runs.
    fn disturbance(random: &mut Random) -> Option<(u32, u8)> {
        let address = match random.below(60) {
            0 => 0x2100 | random.below(0x34),
            1 => 0x4300 | random.below(8) << 4 | u32::from(random.pick(&[0, 1, 4, 7, 8, 9])),
            2 => 0x7e_0000 | random.below(0x4000),
            3 => 0x420c,
            _ => return None,
        };
        Some((address, random.byte()))
    }

    #[test]
    fn hdma_takes_its_data_from_the_table_or_from_where_that_points() {
        let mut rom = vec![0; 0x8000];
        rom[..6].copy_from_slice(&[0x82, 1, 2, 1, 3, 0]);
        rom[0x1234..0x1238].copy_from_slice(&[4, 5, 6, 7]);
        for (mode, table, wanted) in [
            (0x00, 0x00_8000, [1, 2, 3, 0x55]),
            (0x40, 0x7e_0100, [4, 5, 6, 0x55]),
        ] {
            let mut bus = SnesBus::new(Cart::new(&rom).unwrap());
            // The tables are read when the next frame begins.
            bus.clock.now = bus.clock.frame_end() - 1000;
            bus.sync();
            // Two lines from $9234, and one from $9236.
            bus.space.wram_mut()[0x100..0x107]
                .copy_from_slice(&[0x82, 0x34, 0x92, 1, 0x36, 0x92, 0]);
            let [low, high, bank, _] = u32::to_le_bytes(table);
            for (register, value) in [(0, mode), (1, 0x80), (2, low), (3, high), (4, bank), (7, 0)]
            {
                bus.write(0x4310 | register, value);
            }
            bus.write(0x2181, 0);
            bus.write(0x2182, 2);
            bus.write(0x420c, 2);
            for _ in 0..8 {
                bus.clock.now = bus.clock.now.max(bus.hdma_at.min(bus.clock.now + 1364));
                bus.sync();
            }
            assert_eq!(bus.space.wram_mut()[0x200..0x204], wanted, "mode {mode:x}");
        }
    }

    #[test]
    fn lines_that_are_like_the_ones_before_do_the_same() {
        let mut random = Random(1);
        let mut rom = vec![0; 0x8000];
        fill_with_tables(&mut random, &mut rom[..0x7c00]);
        let mut memory = vec![0; 0x4000];
        fill_with_tables(&mut random, &mut memory);
        let mut both = [true, false].map(|plain| {
            let mut bus = SnesBus::new(Cart::new(&rom).unwrap());
            bus.plain = plain;
            bus.space.wram_mut()[..0x4000].copy_from_slice(&memory);
            bus
        });
        let mut again = 0;
        for round in 0..600 {
            let mut writes = Vec::new();
            for channel in 0..8 {
                let register = 0x4300 | channel << 4;
                let is_rom = random.below(2) == 0;
                let start = if is_rom { 0x80 } else { 0 } + 3 * random.pick(&[0, 1, 2, 10]);
                let mode = random.pick(&[0, 1, 2, 3, 4, 5, 0x40, 0x42, 0x43, 0x44]);
                let target = random.pick(&[0x05, 0x0d, 0x0f, 0x1b, 0x1f, 0x26, 0x32, 0x2c, 0x80]);
                writes.extend([(register, mode), (register | 1, target)]);
                writes.extend([(register | 2, 0), (register | 3, start)]);
                let bank = random.pick(&[0, 0x7e]);
                writes.extend([(register | 4, if is_rom { 0 } else { 0x7e })]);
                writes.push((register | 7, bank));
            }
            writes.push((0x420c, random.byte() & random.byte()));
            for bus in &mut both {
                // The tables are read when the next frame begins.
                bus.clock.now = bus.clock.frame_end() - 1000;
                bus.sync();
                for &(address, value) in &writes {
                    bus.write(address, value);
                }
            }
            for _ in 0..100 {
                let write = disturbance(&mut random);
                // Something may hold it up until the next line has begun.
                let late = 4 * u64::from(random.pick(&[0, 0, 0, 0, 0, 40, 250, 255]));
                for bus in &mut both {
                    if let Some((address, value)) = write {
                        bus.write(address, value);
                    }
                    let due = bus.hdma_at.min(bus.clock.now + 1364);
                    bus.clock.now = bus.clock.now.max(due) + late;
                    bus.sync();
                }
                assert_eq!(both[0].open_bus, both[1].open_bus, "round {round}");
                again += u32::from(both[1].dma.line_before.is_known());
            }
            let [plain, fast] = both.each_mut().map(|bus| {
                // Both must have drawn the same lines, and the one that left writes out may be behind.
                bus.write(0x2100, 0x0f);
                state(bus)
            });
            assert!(plain == fast, "round {round}: {writes:x?}");
        }
        assert!(again > 5_000, "{again}");
    }
}
