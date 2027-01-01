//! The instructions of the CX4.

use super::{C, Cx4, N, RAM, V, WORD, WORDS, Z};
use crate::chips::Memories;

/// The highest bit of a word.
const SIGN: u32 = 0x80_0000;
/// What the registers from `$50` on always hold.
const CONSTANTS: [u32; 16] = [
    0x00_0000, 0xff_ffff, 0x00_ff00, 0xff_0000, 0x00_ffff, 0xff_ff00, 0x80_0000, 0x7f_ffff,
    0x00_8000, 0x00_7fff, 0xff_7fff, 0xff_ff7f, 0x01_0000, 0xfe_ffff, 0x00_0100, 0x00_feff,
];
/// How far arithmetic can move A before it is used.
const SHIFTS: [u32; 4] = [0, 1, 8, 16];
/// Registers that begin an access to the ROM or to a RAM.
const ROM_ACCESS: u16 = 0x2e;
const RAM_ACCESS: u16 = 0x2f;

/// Repeats bit 23.
const fn signed(value: u32) -> i64 {
    ((value << 8).cast_signed() >> 8) as i64
}

fn low_word(value: u64) -> u32 {
    u32::try_from(value & u64::from(WORD)).unwrap_or_default()
}

/// Up to three bytes: puts one of them into a word.
const fn with_byte(word: u32, index: u16, value: u8) -> u32 {
    let shift = 8 * index as u32;
    word & !(0xff << shift) | (value as u32) << shift
}

impl Cx4 {
    pub(super) fn run_one(&mut self, memories: &Memories<'_>) {
        if !self.find_page(memories) {
            self.halt();
            return;
        }
        let op = self.cache.words[self.cache.page][usize::from(self.registers.pc)];
        self.advance(memories);
        self.step(1, memories);
        self.execute(op, memories);
    }

    /// Goes to the next instruction. The second page follows the first, and nothing the second.
    fn advance(&mut self, memories: &Memories<'_>) {
        self.registers.pc = self.registers.pc.wrapping_add(1);
        if self.registers.pc != 0 {
            return;
        }
        let was_last = self.cache.page == 1;
        self.cache.page = 1;
        if was_last || self.cache.locked[1] {
            self.halt();
            return;
        }
        self.registers.page = self.registers.next_page;
        if !self.find_page(memories) {
            self.halt();
        }
    }

    /// The upper five bits choose a group.
    fn execute(&mut self, op: u16, memories: &Memories<'_>) {
        match op >> 11 {
            0x01..=0x03 | 0x05..=0x07 => self.jump(op, memories),
            0x04 if op & 0x400 != 0 => self.skip(op, memories),
            0x08 if op & 0x400 == 0 => {
                self.registers.bus_address = (self.registers.bus_address + 1) & WORD;
            }
            0x09 | 0x0a | 0x10..=0x12 => self.add(op),
            0x0b => self.extend(op),
            0x0c => self.load(op),
            0x0d => self.read_ram(op),
            0x0e => {
                let index = if op & 0x400 == 0 {
                    self.registers.a as usize
                } else {
                    usize::from(op)
                };
                self.registers.table_data = self.tables[index % WORDS];
            }
            0x0f => self.load_half(op),
            0x13 => {
                let product = signed(self.registers.a) * signed(self.operand(op));
                self.registers.product = product.cast_unsigned() & 0xffff_ffff_ffff;
            }
            0x14..=0x17 => self.combine(op),
            0x18..=0x1b => self.shift(op),
            0x1c => match op >> 8 & 7 {
                0 => self.write_register(op, self.registers.a),
                1 => self.write_register(op, self.registers.bus_data),
                _ => {}
            },
            0x1d => self.write_ram(op),
            0x1e if op & 0x400 == 0 => {
                let general = &mut self.registers.general[usize::from(op & 0xf)];
                std::mem::swap(&mut self.registers.a, general);
            }
            0x1f if op & 0x400 == 0 => {
                self.registers.a = 0;
                self.registers.next_page = 0;
                self.registers.ram_data = 0;
                self.registers.ram_address = 0;
            }
            0x1f => self.halt(),
            _ => {}
        }
    }

    /// Jumps, calls, the return, and the wait for an access.
    fn jump(&mut self, op: u16, memories: &Memories<'_>) {
        let is_call = op >> 13 != 0;
        let flags = self.registers.flags;
        let taken = match (op >> 10 & 7, is_call) {
            (2, _) => true,
            (3, _) => flags[Z],
            (4, _) => flags[C],
            (5, _) => flags[N],
            (6, _) => flags[V],
            (_, true) => {
                self.pull();
                self.step(2, memories);
                return;
            }
            (_, false) => {
                self.step(self.access.left.into(), memories);
                return;
            }
        };
        if !taken {
            return;
        }
        if is_call {
            self.registers.stack.rotate_right(1);
            let page = u32::from(self.registers.page);
            self.registers.stack[0] = page << 8 | u32::from(self.registers.pc);
        }
        if op & 0x200 != 0 {
            self.registers.page = self.registers.next_page;
        }
        self.registers.pc = crate::bits::low_byte(op);
        self.step(2, memories);
    }

    fn pull(&mut self) {
        let [pc, low, high, _] = self.registers.stack[0].to_le_bytes();
        self.registers.stack[0] = 0;
        self.registers.stack.rotate_left(1);
        self.registers.pc = pc;
        self.registers.page = u16::from_le_bytes([low, high]);
    }

    fn skip(&mut self, op: u16, memories: &Memories<'_>) {
        if self.registers.flags[usize::from(op >> 8 & 3)] == (op & 1 != 0) {
            self.advance(memories);
            self.step(1, memories);
        }
    }

    /// The lower byte, or the register that it names.
    fn operand(&mut self, op: u16) -> u32 {
        if op & 0x400 != 0 {
            u32::from(op & 0xff)
        } else {
            self.read_register(op)
        }
    }

    fn shifted(&self, op: u16) -> u32 {
        self.registers.a << SHIFTS[usize::from(op >> 8 & 3)] & WORD
    }

    /// Sums and differences, of which some only set the flags.
    fn add(&mut self, op: u16) {
        let (a, other) = (self.shifted(op), self.operand(op));
        let group = op >> 11;
        let (x, y) = if matches!(group, 0x09 | 0x11) {
            (other, a)
        } else {
            (a, other)
        };
        let (result, carry) = if group == 0x10 {
            (x + y, x + y > WORD)
        } else {
            (x.wrapping_sub(y), x >= y)
        };
        let result = result & WORD;
        self.set_sign(result);
        self.registers.flags[C] = carry;
        self.registers.flags[V] = !(x ^ y) & (x ^ result) & SIGN != 0;
        if group >= 0x10 {
            self.registers.a = result;
        }
    }

    const fn set_sign(&mut self, value: u32) {
        self.registers.flags[N] = value & SIGN != 0;
        self.registers.flags[Z] = value == 0;
    }

    const fn set_a(&mut self, value: u32) {
        self.registers.a = value & WORD;
        self.set_sign(self.registers.a);
    }

    fn combine(&mut self, op: u16) {
        let (a, other) = (self.shifted(op), self.operand(op));
        self.set_a(match op >> 11 & 3 {
            0 => !a ^ other,
            1 => a ^ other,
            2 => a & other,
            _ => a | other,
        });
    }

    fn shift(&mut self, op: u16) {
        let count = self.operand(op) & 0x1f;
        let count = if count > 24 { 0 } else { count };
        let a = self.registers.a;
        self.set_a(match op >> 11 & 3 {
            0 => a >> count,
            1 => low_word((signed(a) >> count).cast_unsigned()),
            2 => a >> count | a << (24 - count),
            _ => a << count,
        });
    }

    /// Repeats the sign of a byte or of two.
    fn extend(&mut self, op: u16) {
        let unused = match op >> 8 & 7 {
            1 => 24,
            2 => 16,
            _ => return,
        };
        let a = self.registers.a << unused;
        self.set_a((a.cast_signed() >> unused).cast_unsigned());
    }

    fn load(&mut self, op: u16) {
        let to = op >> 8 & 3;
        if to == 3 {
            let low = if op & 0x400 != 0 {
                u32::from(op & 0xff)
            } else {
                self.registers.general[usize::from(op & 0xf)]
            };
            self.registers.next_page = crate::bits::low_word(low) & 0x7fff;
            return;
        }
        let value = self.operand(op);
        *match to {
            0 => &mut self.registers.a,
            1 => &mut self.registers.bus_data,
            _ => &mut self.registers.bus_address,
        } = value;
    }

    /// One half of the next page.
    const fn load_half(&mut self, op: u16) {
        let page = &mut self.registers.next_page;
        match op >> 8 & 7 {
            4 => *page = *page & 0x7f00 | op & 0xff,
            5 => *page = *page & 0x00ff | (op & 0x7f) << 8,
            _ => {}
        }
    }

    /// Where in the memory inside an instruction points.
    const fn ram_place(&self, op: u16) -> usize {
        let address = if op & 0x400 == 0 {
            self.registers.a
        } else {
            self.registers.ram_address + (op & 0xff) as u32
        } as usize;
        let address = address & 0xfff;
        if address < RAM {
            address
        } else {
            address - 0x400
        }
    }

    const fn read_ram(&mut self, op: u16) {
        let index = op >> 8 & 3;
        if index < 3 {
            let value = self.ram[self.ram_place(op)];
            self.registers.ram_data = with_byte(self.registers.ram_data, index, value);
        }
    }

    const fn write_ram(&mut self, op: u16) {
        let index = op >> 8 & 3;
        if index < 3 {
            let value = crate::bits::byte(self.registers.ram_data, index as u32);
            self.ram[self.ram_place(op)] = value;
        }
    }

    const fn begin(&mut self, register: u16) {
        let waits = if register == ROM_ACCESS {
            self.waits >> 4
        } else {
            self.waits & 7
        };
        self.access.left = waits as u32;
        self.access.address = self.registers.bus_address;
    }

    fn read_register(&mut self, op: u16) -> u32 {
        let registers = &self.registers;
        match op & 0x7f {
            0x01 => low_word(registers.product >> 24),
            0x02 => low_word(registers.product),
            0x03 => registers.bus_data,
            0x08 => registers.table_data,
            0x0c => registers.ram_data,
            0x13 => registers.bus_address,
            0x1c => registers.ram_address,
            0x20 => registers.pc.into(),
            0x28 => registers.next_page.into(),
            register @ (ROM_ACCESS | RAM_ACCESS) => {
                self.begin(register);
                self.access.reads = true;
                0
            }
            register @ 0x50..=0x5f => CONSTANTS[usize::from(register & 0xf)],
            register @ 0x60..=0x7f => registers.general[usize::from(register & 0xf)],
            _ => 0,
        }
    }

    fn write_register(&mut self, op: u16, value: u32) {
        let registers = &mut self.registers;
        let word = u64::from(WORD);
        match op & 0x7f {
            0x01 => registers.product = registers.product & word | u64::from(value) << 24,
            0x02 => registers.product = registers.product & word << 24 | u64::from(value),
            0x03 => registers.bus_data = value,
            0x08 => registers.table_data = value,
            0x0c => registers.ram_data = value,
            0x13 => registers.bus_address = value,
            0x1c => registers.ram_address = value,
            0x20 => registers.pc = value.to_le_bytes()[0],
            0x28 => registers.next_page = crate::bits::low_word(value) & 0x7fff,
            register @ (ROM_ACCESS | RAM_ACCESS) => {
                self.begin(register);
                self.access.writes = true;
            }
            register @ 0x60..=0x7f => registers.general[usize::from(register & 0xf)] = value,
            _ => {}
        }
    }
}
