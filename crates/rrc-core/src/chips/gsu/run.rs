//! The instructions. `FROM`, `TO`, `WITH` and `ALT` change what the next one does, and last until
//! one that is not a prefix has run.

use super::{CHANGES, FAST_MULTIPLY, Gsu, NO_IRQ, status};
use crate::bits::{byte, high_byte, low_byte, low_word, sign_extend, word};
use crate::chips::Memories;

/// The program counter, and the address of the byte that is loaded from the ROM in advance.
const PC: u8 = 15;
const ROM_ADDRESS: u8 = 14;

const fn is_negative(value: u16) -> bool {
    value & 0x8000 != 0
}

impl Gsu {
    pub fn run_instruction(&mut self, memories: &mut Memories<'_>) {
        self.written = 0;
        let next = self.fetch(memories, self.r[15]);
        let op = std::mem::replace(&mut self.next_op, next);
        self.execute(memories, op);
        if self.written >> ROM_ADDRESS & 1 != 0 {
            self.load_rom(memories);
        }
        if self.written >> PC & 1 == 0 {
            self.r[15] = self.r[15].wrapping_add(1);
        }
        // `LOOP` and the branches count as jumps even when they do not jump.
        self.count_instruction(matches!(op, 0x05..=0x0f | 0x3c) || self.written >> PC & 1 != 0);
        if !self.is_running() {
            (self.since_boundary, self.jumped) = (0, true);
        }
    }

    /// Takes the byte after the opcode.
    fn operand(&mut self, memories: &Memories<'_>) -> u8 {
        self.r[15] = self.r[15].wrapping_add(1);
        let next = self.fetch(memories, self.r[15]);
        std::mem::replace(&mut self.next_op, next)
    }

    fn execute(&mut self, memories: &mut Memories<'_>, op: u8) {
        let n = op & 0x0f;
        let is_with = self.has(status::WITH);
        match op {
            0x05..=0x0f => self.branch(memories, op),
            0x10..=0x1f if !is_with => self.to = n,
            0x20..=0x2f => {
                (self.from, self.to) = (n, n);
                self.put(status::WITH, true);
            }
            0x3d..=0x3f => {
                self.put(status::WITH, false);
                self.status |= u16::from(op & 3) << 8;
            }
            0xb0..=0xbf if !is_with => self.from = n,
            _ => {
                match op {
                    0x00..=0x02 | 0x3c | 0x91..=0x94 | 0x98..=0x9d => self.control(op),
                    0x30..=0x3b | 0x40..=0x4c | 0x90 => self.use_ram(memories, op),
                    0xa0..=0xaf | 0xf0..=0xff => self.use_operand(memories, op),
                    0x4e | 0xdf | 0xef => self.use_color_and_rom(op),
                    _ => self.calculate(op),
                }
                self.status &= !(status::WITH | status::ALT1 | status::ALT2);
                (self.from, self.to) = (0, 0);
            }
        }
    }

    fn register(&self, n: u8) -> u16 {
        self.r[usize::from(n & 15)]
    }

    fn set_register(&mut self, n: u8, value: u16) {
        self.r[usize::from(n & 15)] = value;
        self.written |= 1 << (n & 15);
    }

    fn source(&self) -> u16 {
        self.register(self.from)
    }

    /// Writes a result, with the flags for its sign and for zero.
    fn finish(&mut self, value: u16) {
        self.set_register(self.to, value);
        self.set_sign_and_zero(value);
    }

    const fn set_sign_and_zero(&mut self, value: u16) {
        self.put(status::S, is_negative(value));
        self.put(status::Z, value == 0);
    }

    /// The other operand: a register, or after `ALT2` the number itself.
    fn other(&self, n: u8) -> u16 {
        if self.has(status::ALT2) {
            n.into()
        } else {
            self.register(n)
        }
    }

    fn branch(&mut self, memories: &Memories<'_>, op: u8) {
        let distance = sign_extend(self.operand(memories));
        let is_less = self.has(status::S) != self.has(status::OVERFLOW);
        let is_taken = match op {
            0x05 => true,
            0x06 => !is_less,
            0x07 => is_less,
            0x08 => !self.has(status::Z),
            0x09 => self.has(status::Z),
            0x0a => !self.has(status::S),
            0x0b => self.has(status::S),
            0x0c => !self.has(status::CARRY),
            0x0d => self.has(status::CARRY),
            0x0e => !self.has(status::OVERFLOW),
            _ => self.has(status::OVERFLOW),
        };
        if is_taken {
            self.set_register(PC, self.r[15].wrapping_add(distance));
        }
    }

    fn control(&mut self, op: u8) {
        match op {
            0x00 => {
                self.put(
                    status::IRQ,
                    self.config & NO_IRQ == 0 || self.has(status::IRQ),
                );
                self.put(status::GO, false);
                self.next_op = 1;
            }
            0x02 => self.move_cache(self.r[15] & 0xfff0),
            0x3c => {
                let count = self.r[12].wrapping_sub(1);
                self.set_register(12, count);
                self.set_sign_and_zero(count);
                if count != 0 {
                    self.set_register(PC, self.r[13]);
                }
            }
            0x91..=0x94 => {
                self.set_register(11, self.r[15].wrapping_add(u16::from(op & 0x0f)));
            }
            0x98..=0x9d if self.has(status::ALT1) => {
                self.program_bank = low_byte(self.register(op)) & 0x7f;
                self.set_register(PC, self.source());
                self.cache_base = self.r[15] & 0xfff0;
                self.empty_cache();
            }
            0x98..=0x9d => self.set_register(PC, self.register(op)),
            _ => {}
        }
    }

    const fn move_cache(&mut self, base: u16) {
        if self.cache_base != base {
            self.cache_base = base;
            self.empty_cache();
        }
    }

    fn use_ram(&mut self, memories: &mut Memories<'_>, op: u8) {
        let is_byte = self.has(status::ALT1);
        match op {
            0x30..=0x3b => {
                self.last_ram = self.register(op);
                self.store(memories, self.last_ram, low_byte(self.source()));
                if !is_byte {
                    self.store(memories, self.last_ram ^ 1, high_byte(self.source()));
                }
            }
            0x40..=0x4b => {
                self.last_ram = self.register(op);
                let low = self.load(memories, self.last_ram);
                let high = if is_byte {
                    0
                } else {
                    self.load(memories, self.last_ram ^ 1)
                };
                self.set_register(self.to, word(low, high));
            }
            0x4c => {
                let (x, y) = (low_byte(self.r[1]), low_byte(self.r[2]));
                if self.has(status::ALT1) {
                    let color = self.read_pixel(memories, x, y);
                    self.finish(color.into());
                } else {
                    self.plot(memories, x, y);
                    self.set_register(1, self.r[1].wrapping_add(1));
                }
            }
            _ => self.store_word(memories, self.source()),
        }
    }

    fn store_word(&mut self, memories: &mut Memories<'_>, value: u16) {
        self.store(memories, self.last_ram, low_byte(value));
        self.store(memories, self.last_ram ^ 1, high_byte(value));
    }

    /// `IBT` and `IWT` load what follows the opcode. The others use it as an address in the RAM.
    fn use_operand(&mut self, memories: &mut Memories<'_>, op: u8) {
        let is_word = op >= 0xf0;
        let low = self.operand(memories);
        let value = if is_word {
            word(low, self.operand(memories))
        } else {
            sign_extend(low)
        };
        if !self.has(status::ALT1 | status::ALT2) {
            self.set_register(op, value);
            return;
        }
        self.last_ram = if is_word { value } else { u16::from(low) << 1 };
        if self.has(status::ALT1) {
            let low = self.load(memories, self.last_ram);
            let high = self.load(memories, self.last_ram ^ 1);
            self.set_register(op, word(low, high));
        } else {
            self.store_word(memories, self.register(op));
        }
    }

    fn use_color_and_rom(&mut self, op: u8) {
        let source = self.source();
        let low = low_byte(source);
        match (op, self.has(status::ALT2), self.has(status::ALT1)) {
            (0x4e, _, false) => self.color = self.new_color(low),
            (0x4e, _, true) => {
                self.set_plot_options(low);
                self.written |= CHANGES;
            }
            (0xdf, false, _) => {
                self.wait_for_rom();
                self.color = self.new_color(self.rom_data);
            }
            (0xdf, true, false) => {
                self.wait_for_ram();
                self.ram_bank = low & 1;
                self.written |= CHANGES;
            }
            (0xdf, true, true) => {
                self.wait_for_rom();
                self.rom_bank = low & 0x7f;
                self.written |= CHANGES;
            }
            (_, takes_low, takes_high) => {
                self.wait_for_rom();
                let value = match (takes_low, takes_high) {
                    (false, false) => self.rom_data.into(),
                    (false, true) => word(low, self.rom_data),
                    (true, false) => word(self.rom_data, high_byte(source)),
                    (true, true) => sign_extend(self.rom_data),
                };
                self.set_register(self.to, value);
            }
        }
    }

    /// Everything that only uses registers.
    fn calculate(&mut self, op: u8) {
        let source = self.source();
        match op {
            0x03 | 0x04 | 0x96 | 0x97 => self.shift(op, source),
            0x10..=0x1f => self.set_register(op, source),
            0x4d => self.finish(source.swap_bytes()),
            0x4f => self.finish(!source),
            0x50..=0x5f => self.add(source, self.other(op & 0x0f)),
            0x60..=0x6f => self.subtract(source, op & 0x0f),
            0x70 => self.merge(),
            0x71..=0x7f | 0xc1..=0xcf => self.combine(op, source),
            0x80..=0x8f => self.multiply_bytes(source, self.other(op & 0x0f)),
            0x95 => self.finish(sign_extend(low_byte(source))),
            0x9e => self.finish_byte(low_byte(source)),
            0x9f => self.multiply_words(source),
            0xb0..=0xbf => {
                let value = self.register(op);
                self.finish(value);
                self.put(status::OVERFLOW, value & 0x80 != 0);
            }
            0xc0 => self.finish_byte(high_byte(source)),
            0xd0..=0xde => self.count(op, 1),
            _ => self.count(op, 0xffff),
        }
    }

    /// The sign of a byte is its own highest bit.
    fn finish_byte(&mut self, value: u8) {
        self.finish(value.into());
        self.put(status::S, value & 0x80 != 0);
    }

    fn count(&mut self, op: u8, step: u16) {
        let value = self.register(op).wrapping_add(step);
        self.set_register(op, value);
        self.set_sign_and_zero(value);
    }

    fn shift(&mut self, op: u8, source: u16) {
        let carry = u16::from(self.has(status::CARRY));
        let sign = source & 0x8000;
        let (value, out) = match op {
            0x03 => (source >> 1, source & 1),
            0x04 => (source << 1 | carry, sign),
            // `DIV2` makes 0 of -1.
            0x96 if self.has(status::ALT1) && source == 0xffff => (0, 1),
            0x96 => (source >> 1 | sign, source & 1),
            _ => (source >> 1 | carry << 15, source & 1),
        };
        self.finish(value);
        self.put(status::CARRY, out != 0);
    }

    fn add(&mut self, a: u16, b: u16) {
        let carry = self.has(status::ALT1) && self.has(status::CARRY);
        let sum = u32::from(a) + u32::from(b) + u32::from(carry);
        let value = low_word(sum);
        self.finish(value);
        self.put(status::CARRY, sum > 0xffff);
        self.put(status::OVERFLOW, is_negative(!(a ^ b) & (b ^ value)));
    }

    /// `SUB`, `SBC`, `SUB` with a number, and `CMP`, which keeps only the flags.
    fn subtract(&mut self, a: u16, n: u8) {
        let (alt1, alt2) = (self.has(status::ALT1), self.has(status::ALT2));
        let b = if alt2 && !alt1 {
            n.into()
        } else {
            self.register(n)
        };
        let borrow = alt1 && !alt2 && !self.has(status::CARRY);
        let value = a.wrapping_sub(b).wrapping_sub(borrow.into());
        if alt1 && alt2 {
            self.set_sign_and_zero(value);
        } else {
            self.finish(value);
        }
        self.put(
            status::CARRY,
            u32::from(a) >= u32::from(b) + u32::from(borrow),
        );
        self.put(status::OVERFLOW, is_negative((a ^ b) & (a ^ value)));
    }

    /// Joins the upper halves of R7 and R8, two coordinates in a texture.
    fn merge(&mut self) {
        let value = word(high_byte(self.r[8]), high_byte(self.r[7]));
        self.set_register(self.to, value);
        self.put(status::OVERFLOW, value & 0xc0c0 != 0);
        self.put(status::S, value & 0x8080 != 0);
        self.put(status::CARRY, value & 0xe0e0 != 0);
        self.put(status::Z, value & 0xf0f0 != 0);
    }

    fn combine(&mut self, op: u8, source: u16) {
        let other = self.other(op & 0x0f);
        self.finish(match (op < 0x80, self.has(status::ALT1)) {
            (true, false) => source & other,
            (true, true) => source & !other,
            (false, false) => source | other,
            (false, true) => source ^ other,
        });
    }

    fn multiply_bytes(&mut self, a: u16, b: u16) {
        let (a, b) = (low_byte(a), low_byte(b));
        self.finish(if self.has(status::ALT1) {
            u16::from(a) * u16::from(b)
        } else {
            sign_extend(a).wrapping_mul(sign_extend(b))
        });
        if self.config & FAST_MULTIPLY == 0 {
            self.now += self.cache_time();
        }
    }

    /// `FMULT` keeps the upper half of the product, and `LMULT` puts the lower one in R4.
    fn multiply_words(&mut self, source: u16) {
        let product = i32::from(source.cast_signed()) * i32::from(self.r[6].cast_signed());
        let product = product.cast_unsigned();
        if self.has(status::ALT1) {
            self.set_register(4, low_word(product));
        }
        self.finish(word(byte(product, 2), byte(product, 3)));
        self.put(status::CARRY, product & 0x8000 != 0);
        let cycles = if self.config & FAST_MULTIPLY == 0 {
            7
        } else {
            3
        };
        self.now += cycles * self.cache_time();
    }
}
