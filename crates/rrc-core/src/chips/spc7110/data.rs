//! The port that reads the data ROM of the SPC7110, one byte after the other.

use super::{Memories, SIZES, Spc7110, data};

/// Registers: the byte at the pointer, the pointer, what is added to it, how far it goes on, the mode.
const BYTE: usize = 0x10;
const POINTER: usize = 0x11;
const OFFSET: usize = 0x14;
const STEP: usize = 0x16;
const MODE: usize = 0x18;
/// Bits of the mode.
const OWN_STEP: u8 = 1;
const ADDS_OFFSET: u8 = 2;
const SIGNED_STEP: u8 = 4;
const SIGNED_OFFSET: u8 = 8;
const MOVES_OFFSET: u8 = 16;

impl Spc7110 {
    fn pointer(&self) -> u32 {
        let bytes = &self.registers[POINTER..];
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
    }

    fn set_pointer(&mut self, value: u32) {
        let bytes = value.to_le_bytes();
        self.registers[POINTER..OFFSET].copy_from_slice(&bytes[..3]);
        self.registers[OFFSET - 1] &= 0x7f;
    }

    /// A word that may be negative.
    fn signed(&self, at: usize, sign: u8) -> u32 {
        let value = self.word(at);
        if self.registers[MODE] & sign != 0 {
            i32::from(value.cast_signed()).cast_unsigned()
        } else {
            value.into()
        }
    }

    fn fetch(&mut self, rom: &impl Fn(u32) -> u8) {
        let adds = self.registers[MODE] & ADDS_OFFSET != 0;
        let offset = if adds {
            self.signed(OFFSET, SIGNED_OFFSET)
        } else {
            0
        };
        self.registers[BYTE] = rom(self.pointer().wrapping_add(offset));
    }

    pub(super) fn read_data(&mut self, rom: &impl Fn(u32) -> u8) -> u8 {
        let byte = self.registers[BYTE];
        let mode = self.registers[MODE];
        let step = if mode & OWN_STEP != 0 {
            self.signed(STEP, SIGNED_STEP)
        } else {
            1
        };
        if mode & MOVES_OFFSET != 0 {
            let offset = self.word(OFFSET).wrapping_add(crate::bits::low_word(step));
            self.set_word(OFFSET, offset);
        } else {
            self.set_pointer(self.pointer().wrapping_add(step));
        }
        self.fetch(rom);
        byte
    }

    /// Adds the offset to the pointer, if the mode wants it for this register: 1 and 2 are the bytes of
    /// the offset, 3 is `$481A`.
    pub(super) fn adjust(&mut self, which: u8, rom: &impl Fn(u32) -> u8) {
        if self.registers[MODE] >> 5 == which {
            let offset = self.signed(OFFSET, SIGNED_OFFSET);
            self.set_pointer(self.pointer().wrapping_add(offset));
            self.fetch(rom);
        }
    }

    pub(super) fn write_data(&mut self, register: usize, value: u8, memories: &Memories<'_>) {
        let rom = data(memories.rom.bytes(), self.registers[SIZES]);
        self.registers[register] = value
            & if matches!(register, 0x13 | MODE) {
                0x7f
            } else {
                0xff
            };
        match register {
            0x13 | MODE => self.fetch(&rom),
            OFFSET => self.adjust(1, &rom),
            0x15 => {
                if self.registers[MODE] & ADDS_OFFSET != 0 {
                    self.fetch(&rom);
                }
                self.adjust(2, &rom);
            }
            _ => {}
        }
    }
}
