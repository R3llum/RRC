//! What each CPU finds at its addresses.

use super::{BANKS, CYCLE, IRAM, PAGE, Parts, Sa1};
use crate::bits::low_word;
use crate::bus::Bus;
use crate::bus::map::Area;
use crate::bus::memory::Frame;
use crate::cart::mirror;
use crate::chips::Memories;

/// The parts of the chip with the memories around it, as its CPU sees them.
pub struct Side<'a, 'b> {
    pub parts: &'a mut Parts,
    memories: &'a mut Memories<'b>,
}

/// Where in the ROM an address is, for both CPUs. `banks` are the registers `$2220` to `$2223`: which
/// of the 1 MB parts of the ROM is in each quarter of the upper banks. With bit 7 the lower banks
/// follow, otherwise they always show the first 4 MB.
pub const fn rom_offset(banks: &[u8], address: u32) -> Option<usize> {
    let bank = address as usize >> 16 & 0xff;
    let low = address as usize & 0xffff;
    if bank >= 0xc0 {
        let part = banks[bank >> 4 & 3] & 7;
        return Some((part as usize) << 20 | (bank & 0x0f) << 16 | low);
    }
    if bank & 0x40 != 0 || low < 0x8000 {
        return None;
    }
    let quarter = bank >> 6 & 2 | bank >> 5 & 1;
    let control = banks[quarter];
    let part = if control & 0x80 != 0 {
        (control & 7) as usize
    } else {
        quarter
    };
    Some(part << 20 | (bank & 0x1f) << 15 | low & 0x7fff)
}

/// Clocks of an access to the battery memory. Everything else takes one cycle.
const BATTERY_CYCLE: u8 = 2 * CYCLE;

/// What the CPU of the chip finds at an address at any time, for the recompiler. The numbers are the sizes of
/// the ROM and of the battery memory. That the ROM is where it was after power on, and that this CPU may
/// write to the memory inside the chip, is checked before compiled code runs.
#[must_use]
pub fn area(rom: usize, battery: usize, address: u32) -> Area {
    if let Some(offset) = rom_offset(&BANKS, address) {
        return Area::Rom(mirror(offset, rom));
    }
    let has_battery = battery >= PAGE;
    match (address >> 16 & 0xff, low_word(address)) {
        (0x40..=0x5f, _) if has_battery => Area::Sram(address as usize & (battery - 1)),
        (0x40..=0x7f, _) => Area::Special,
        (_, 0x0000..=0x07ff | 0x3000..=0x37ff) => Area::Wram(address & 0x7ff),
        // A register says which part of it is here, or that there are pixels. Only the page table knows.
        (_, 0x6000..=0x7fff) if has_battery => Area::Sram(0),
        _ => Area::Special,
    }
}

/// Whether a loop that reads this register only waits. The others change when they are read.
#[must_use]
pub const fn may_wait_for(address: u32) -> bool {
    let register = address & 0xffff;
    let is_register = address & 0x40_0000 == 0 && matches!(register, 0x2300..=0x23ff);
    is_register && !matches!(register, 0x2302 | 0x230d)
}

impl Parts {
    /// Fills the page table of the chip's CPU.
    pub fn map_pages(&mut self, memories: &Memories<'_>) {
        self.is_mapped = true;
        let usual = self.banks() == BANKS;
        self.is_usual = usual && self.registers[0x2a] == 0xff;
        for address in (0..0x100_0000).step_by(PAGE) {
            self.map_page(memories, address);
        }
    }

    /// The same for the part of the battery memory that the lower banks show.
    pub fn map_window(&mut self, memories: &Memories<'_>) {
        for bank in (0x00..0x40).chain(0x80..0xc0) {
            for address in (0x6000..0x8000).step_by(PAGE) {
                self.map_page(memories, bank << 16 | address);
            }
        }
    }

    fn map_page(&mut self, memories: &Memories<'_>, address: u32) {
        let (read, write) = match self.place(address) {
            Place::Rom => {
                let offset = rom_offset(self.banks(), address).unwrap_or_default();
                let offset = mirror(offset, memories.rom.len());
                (memories.rom.entry(offset, PAGE, CYCLE), 0)
            }
            Place::Iram => {
                let entry = self.space.wram_entry(0, CYCLE);
                let is_free = self.registers[0x2a] == 0xff;
                (entry, if is_free { entry } else { 0 })
            }
            Place::Battery(offset) if memories.battery.len() >= PAGE => {
                let place = offset as usize & (memories.battery.len() - 1);
                let entry = memories.battery.entry(place, PAGE, BATTERY_CYCLE);
                let is_free = self.may_write_battery(offset);
                (entry, if is_free { entry } else { 0 })
            }
            Place::Battery(_) | Place::Pixel(_) | Place::Register | Place::Nothing => (0, 0),
        };
        self.space.set(address as usize / PAGE, read, write);
    }

    pub const fn bus<'a, 'b>(&'a mut self, memories: &'a mut Memories<'b>) -> Side<'a, 'b> {
        Side {
            parts: self,
            memories,
        }
    }

    pub fn banks(&self) -> &[u8] {
        &self.registers[0x20..0x24]
    }

    pub fn read_iram(&self, address: u32) -> u8 {
        self.space.wram()[address as usize % IRAM]
    }

    pub fn write_iram(&mut self, address: u32, value: u8) {
        self.space.wram_mut()[address as usize % IRAM] = value;
    }

    /// Register `$2229` or `$222A` has a bit for each 256 bytes that may be written.
    const fn may_write_iram(&self, register: usize, address: u32) -> bool {
        self.registers[register] >> (address >> 8 & 7) & 1 != 0
    }

    /// The start of the battery memory is protected when neither CPU has lifted that.
    fn may_write_battery(&self, address: u32) -> bool {
        let is_lifted = (self.registers[0x26] | self.registers[0x27]) & 0x80 != 0;
        let protected = 0x100u32 << (self.registers[0x28] & 0x0f);
        is_lifted || address & 0x3_ffff >= protected
    }

    fn write_battery(&self, memories: &mut Memories<'_>, address: u32, value: u8) {
        if self.may_write_battery(address) {
            memories.write_battery(address, value);
        }
    }

    /// Where in the battery memory an address of the main CPU is.
    fn main_battery(&self, address: u32) -> u32 {
        if address & 0x40_0000 != 0 {
            address & 0xf_ffff
        } else {
            u32::from(self.registers[0x24] & 0x1f) << 13 | address & 0x1fff
        }
    }

    pub fn read_main(&mut self, memories: &mut Memories<'_>, address: u32, open_bus: u8) -> u8 {
        let is_battery = address & 0x40_0000 != 0 || address & 0xe000 == 0x6000;
        if is_battery {
            let place = self.main_battery(address);
            return if self.makes_tiles {
                self.read_tile(memories, place)
            } else {
                memories.read_battery(place).unwrap_or(open_bus)
            };
        }
        match address & 0xffff {
            0x3000.. => self.read_iram(address),
            0x2300 => self.main_flags | self.registers[0x09] & 0x5f,
            _ => open_bus,
        }
    }

    pub fn write_main(&mut self, memories: &mut Memories<'_>, address: u32, value: u8) {
        self.acted = true;
        let is_battery = address & 0x40_0000 != 0 || address & 0xe000 == 0x6000;
        if is_battery {
            self.write_battery(memories, self.main_battery(address), value);
        } else if address & 0xffff < 0x3000 {
            self.write_main_register(memories, address as usize & 0x1ff, value);
        } else if self.may_write_iram(0x29, address) {
            self.write_iram(address, value);
        }
    }
}

impl Sa1 {
    /// The battery memory from an address of the main CPU in the upper banks on, as long as it goes on in a
    /// row. `None` when the chip shows something else there.
    pub fn battery_from<'a>(&self, battery: &'a [u8], address: u32) -> Option<&'a [u8]> {
        if address & 0xf0_0000 != 0x40_0000 || self.parts.makes_tiles || battery.is_empty() {
            return None;
        }
        let start = self.parts.main_battery(address) as usize & (battery.len() - 1);
        let rest_of_bank = 0x1_0000 - (address as usize & 0xffff);
        let end = battery.len().min(start + rest_of_bank);
        Some(&battery[start..end])
    }
}

impl Memories<'_> {
    pub fn read_rom(&self, banks: &[u8], address: u32) -> Option<u8> {
        let offset = rom_offset(banks, address)?;
        Some(self.rom.bytes()[mirror(offset, self.rom.len())])
    }

    /// The battery memory repeats. `None` when there is none.
    pub fn read_battery(&self, address: u32) -> Option<u8> {
        let size = self.battery.len();
        (size > 0).then(|| self.battery.bytes()[address as usize & (size - 1)])
    }

    pub fn write_battery(&mut self, address: u32, value: u8) {
        let size = self.battery.len();
        if size > 0 {
            self.battery.bytes_mut()[address as usize & (size - 1)] = value;
        }
    }

    /// One of the pixels that `$60` to `$6F` shows as a byte each. `is_small`: 2 bits, not 4.
    fn read_pixel(&self, address: u32, is_small: bool) -> Option<u8> {
        let (byte, shift, mask) = pixel(address, is_small);
        Some(self.read_battery(byte)? >> shift & mask)
    }
}

/// The byte of a pixel, and the shift and mask to find it there.
const fn pixel(address: u32, is_small: bool) -> (u32, u32, u8) {
    let address = address & 0xf_ffff;
    if is_small {
        (address >> 2, 2 * (address & 3), 3)
    } else {
        (address >> 1, 4 * (address & 1), 15)
    }
}

/// What the CPU of the chip finds at an address.
enum Place {
    Rom,
    Iram,
    Register,
    /// Battery memory at this offset.
    Battery(u32),
    /// The same, seen as pixels.
    Pixel(u32),
    Nothing,
}

impl Parts {
    fn place(&self, address: u32) -> Place {
        let low = address & 0xffff;
        match address >> 16 & 0xff {
            0x40..=0x5f => Place::Battery(address & 0x1f_ffff),
            0x60..=0x6f => Place::Pixel(address & 0xf_ffff),
            0x70..=0x7f => Place::Nothing,
            0xc0.. => Place::Rom,
            _ => match low {
                0x0000..=0x07ff | 0x3000..=0x37ff => Place::Iram,
                0x2200..=0x23ff => Place::Register,
                0x6000..=0x7fff => {
                    let window = self.registers[0x25];
                    let place = |mask| u32::from(window & mask) << 13 | low & 0x1fff;
                    if window & 0x80 == 0 {
                        Place::Battery(place(0x1f))
                    } else {
                        Place::Pixel(place(0x7f))
                    }
                }
                0x8000.. => Place::Rom,
                _ => Place::Nothing,
            },
        }
    }
}

impl Side<'_, '_> {
    /// The registers while compiled code runs.
    pub const fn frame(&mut self) -> &mut Frame {
        self.parts.space.frame()
    }

    const fn has_small_pixels(&self) -> bool {
        self.parts.registers[0x3f] & 0x80 != 0
    }

    const fn spend(&mut self, place: &Place) {
        self.parts.now += match place {
            Place::Battery(_) | Place::Pixel(_) => BATTERY_CYCLE,
            Place::Rom | Place::Iram | Place::Register | Place::Nothing => CYCLE,
        } as u64;
    }

    /// For the bit stream: memory without side effects.
    pub fn read_stream(&self, address: u32) -> u8 {
        match self.parts.place(address) {
            Place::Rom => self.memories.read_rom(self.parts.banks(), address),
            Place::Iram => Some(self.parts.read_iram(address)),
            Place::Battery(_) | Place::Pixel(_) => self.memories.read_battery(address & 0x1f_ffff),
            Place::Register | Place::Nothing => None,
        }
        .unwrap_or(0xff)
    }
}

impl Bus for Side<'_, '_> {
    fn read(&mut self, address: u32) -> u8 {
        if let Some((value, clocks)) = self.parts.space.read(address) {
            self.parts.now += clocks;
            self.parts.open_bus = value;
            return value;
        }
        self.parts.special = true;
        let place = self.parts.place(address);
        self.spend(&place);
        let value = match place {
            Place::Rom => self.memories.read_rom(self.parts.banks(), address),
            Place::Iram => Some(self.parts.read_iram(address)),
            Place::Battery(offset) => self.memories.read_battery(offset),
            Place::Pixel(offset) => self.memories.read_pixel(offset, self.has_small_pixels()),
            Place::Register => Some(self.read_register(address as usize & 0x1ff)),
            Place::Nothing => None,
        };
        let value = value.unwrap_or(self.parts.open_bus);
        self.parts.open_bus = value;
        value
    }

    fn write(&mut self, address: u32, value: u8) {
        self.parts.open_bus = value;
        self.parts.acted = true;
        if let Some(clocks) = self.parts.space.write(address, value) {
            self.parts.now += clocks;
            return;
        }
        self.parts.special = true;
        let place = self.parts.place(address);
        self.spend(&place);
        match place {
            Place::Iram if self.parts.may_write_iram(0x2a, address) => {
                self.parts.write_iram(address, value);
            }
            Place::Battery(offset) => self.parts.write_battery(self.memories, offset, value),
            Place::Pixel(offset) => {
                let (byte, shift, mask) = pixel(offset, self.has_small_pixels());
                let old = self.memories.read_battery(byte).unwrap_or(0);
                let new = old & !(mask << shift) | (value & mask) << shift;
                self.memories.write_battery(byte, new);
            }
            Place::Register => {
                let register = address as usize & 0x1ff;
                self.parts.write_register(self.memories, register, value);
            }
            Place::Rom | Place::Iram | Place::Nothing => {}
        }
    }

    fn idle(&mut self, cycles: u8) {
        self.parts.now += u64::from(cycles * CYCLE);
    }
}

impl Side<'_, '_> {
    fn read_register(&mut self, register: usize) -> u8 {
        let stream = matches!(register, 0x10c | 0x10d).then(|| {
            let start = self.parts.long(0x59);
            let bytes = [0, 1, 2].map(|offset| self.read_stream(start + offset));
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
        });
        self.parts.read_register(register, stream.unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::low_byte;
    use crate::bus::memory::Block;

    #[test]
    fn the_rom_is_in_four_movable_parts() {
        let banks = [0x00, 0x81, 0x06, 0x83];
        assert_eq!(rom_offset(&banks, 0x00_8000), Some(0));
        assert_eq!(rom_offset(&banks, 0x3f_ffff), Some(0x1f_ffff));
        assert_eq!(
            rom_offset(&banks, 0x80_8000),
            Some(0x20_0000),
            "does not follow"
        );
        assert_eq!(rom_offset(&banks, 0xe1_2345), Some(0x61_2345));
        assert_eq!(rom_offset(&[0, 0x84, 2, 3], 0x20_8001), Some(0x40_0001));
        assert_eq!(rom_offset(&banks, 0x00_7fff), None);
    }

    /// The value and the clocks of a read, and the clocks of a write and what is there after it.
    fn use_memory(side: &mut Side<'_, '_>, address: u32, value: u8) -> (u8, u64, u64, u8) {
        let start = side.parts.now;
        let old = side.read(address);
        let middle = side.parts.now;
        side.write(address, value);
        let end = side.parts.now;
        side.write(address, value);
        let new = side.read(address);
        (old, middle - start, end - middle, new)
    }

    #[test]
    fn the_page_table_says_what_the_registers_say() {
        let byte = |number: u32| low_byte(low_word(number));
        let bytes = |size| Block::new((0..size).map(|at| byte(at / 251 + at)).collect());
        let (rom, mut battery) = (bytes(0x18_0000), bytes(0x1_0000));
        let mut memories = Memories {
            rom: &rom,
            battery: &mut battery,
        };
        // Where the ROM is, the window, and what may be written.
        let settings: [&[(u32, u8)]; 6] = [
            &[],
            &[(0x2225, 0x03)],
            &[(0x2220, 0x81), (0x2221, 0x80), (0x2225, 0x03)],
            &[(0x2225, 0x82), (0x222a, 0xff)],
            &[(0x2225, 0x01), (0x2228, 0x05), (0x222a, 0x7f)],
            &[
                (0x2225, 0x02),
                (0x2227, 0x80),
                (0x2228, 0x05),
                (0x222a, 0xff),
            ],
        ];
        for writes in settings {
            let [mut table, mut registers] = [0; 2].map(|_| Sa1::new(false));
            table.parts.map_pages(&memories);
            for &(register, value) in writes {
                // Both CPUs have registers here, and both must keep the table right.
                for chip in [&mut table, &mut registers] {
                    chip.write(&mut memories, register, value);
                    chip.parts.bus(&mut memories).write(register, value);
                }
            }
            if !table.parts.is_mapped {
                table.parts.map_pages(&memories);
            }
            for page in 0..0x100_0000 / PAGE {
                registers.parts.space.set(page, 0, 0);
            }
            for page in 0..0x2000 {
                let address = page << 11 | page & 0x7ff;
                if matches!(table.parts.place(address), Place::Register) {
                    continue;
                }
                let value = byte(page * 7) | 1;
                let before = memories.battery.bytes().to_vec();
                let [one, two] = [&mut table, &mut registers].map(|chip| {
                    memories.battery.bytes_mut().copy_from_slice(&before);
                    chip.parts.open_bus = 0;
                    use_memory(&mut chip.parts.bus(&mut memories), address, value)
                });
                assert_eq!(one, two, "{address:06x} {writes:x?}");
            }
        }
    }

    #[test]
    fn a_pixel_is_part_of_a_byte() {
        assert_eq!(pixel(0x60_0003, false), (1, 4, 15));
        assert_eq!(pixel(0x60_0007, true), (1, 6, 3));
    }
}
