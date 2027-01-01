//! What compiled code writes to VRAM, one after the other.
//!
//! Games write thousands of words in some frames, or only one half of each, or both halves with two instructions.
//! While compiled code runs and does nothing else on the bus, all that only goes into a buffer here. Whatever else
//! comes first hands it on as one order.

use super::SnesBus;
use super::calls::PORT_TIME;

/// The registers of a word.
pub const WORD: [u8; 2] = [0x18, 0x19];
/// The most bytes of a run.
const MOST: usize = 2048;
/// Nothing can go into the buffer: this is more than any `left`, and the only limit with this bit.
const CLOSED: i32 = 1 << 30;

pub struct Words {
    /// With room for the second byte of a word, which the compiler cannot know to fit.
    buffer: Box<[u8; MOST + 1]>,
    count: usize,
    /// The registers of the next two bytes. The ones after them go to the same two.
    next: [u8; 2],
    /// While more clocks than this are left after a write, nothing is due, the line that it changes stays the same,
    /// and there is room for it.
    limit: i32,
}

impl Default for Words {
    fn default() -> Self {
        Self {
            buffer: Box::new([0; MOST + 1]),
            count: 0,
            next: WORD,
            limit: CLOSED,
        }
    }
}

impl Words {
    /// Takes a word if that is all there is to do. `left`: the clocks after it.
    #[inline]
    pub fn take(&mut self, left: i32, value: u16) -> bool {
        let fits = left > self.limit && self.next == WORD;
        if fits {
            let at = self.count % MOST;
            self.buffer[at..at + 2].copy_from_slice(&value.to_le_bytes());
            self.count += 2;
        }
        fits
    }

    /// The same for a byte to one of the two registers.
    #[inline]
    pub fn take_half(&mut self, left: i32, register: u8, value: u8) -> bool {
        let [now, other] = self.next;
        let fits = left > self.limit && now == register;
        if fits {
            // The limit leaves room for as many as this.
            self.buffer[self.count % MOST] = value;
            self.count += 1;
            self.next = [other, now];
        }
        fits
    }
}

impl SnesBus {
    /// More may follow a write that ends when `left` clocks are left. They go to the registers in `next` in turn.
    /// The line that they change is known.
    pub(super) fn open_words(&mut self, left: i32, next: [u8; 2]) {
        let same_line = self
            .stop
            .wrapping_sub(self.picture_line_until)
            .cast_signed();
        let same_line = i32::try_from(same_line).unwrap_or(if same_line < 0 { 0 } else { CLOSED });
        let has_room = left - PORT_TIME * i32::try_from(MOST).unwrap_or(0);
        self.words.limit = same_line.max(has_room).max(0);
        self.words.next = next;
    }

    /// To be called before anything else happens on the bus, and when compiled code stops.
    #[inline]
    pub fn close_words(&mut self) {
        if self.words.count > 0 {
            self.hand_on_words();
        }
        self.words.limit = CLOSED;
    }

    /// Whether anything is in the buffer, or may go into it.
    #[inline]
    pub(super) const fn has_words(&self) -> bool {
        self.words.limit & CLOSED == 0
    }

    /// Of its own, because all that is done on the bus asks for it and most of that comes after something else.
    #[inline(never)]
    fn hand_on_words(&mut self) {
        let words = &self.words;
        let bytes = &words.buffer[..words.count];
        if let Some(&last) = bytes.last() {
            let [next, other] = words.next;
            let registers = if bytes.len() % 2 == 0 {
                [next, other]
            } else {
                [other, next]
            };
            self.open_bus = last;
            self.ppu.fill_vram(self.picture_line, registers, bytes);
        }
        self.words.count = 0;
    }
}

#[cfg(test)]
#[allow(
    unsafe_code,
    reason = "the calls of compiled code are tested as it makes them"
)]
mod tests {
    use super::*;
    use crate::bus::calls;
    use crate::cart::Cart;
    use crate::state::{Field, State};

    /// Does what compiled code does: writes or reads here, `time` clocks after the last time. Gives what it read.
    /// `value` is a word, or only a byte.
    fn access(
        bus: &mut SnesBus,
        left: &mut i32,
        time: i32,
        address: u32,
        value: Option<(u16, bool)>,
    ) -> u16 {
        // Compiled code stops, time passes, and it goes on.
        if *left <= time {
            bus.go_to(*left);
            bus.close_words();
            bus.clock.now += u64::from(time.unsigned_abs());
            *left = 0;
        }
        let time = time & 15;
        while *left <= time {
            bus.clock.now += 16;
            bus.sync();
            bus.take_frame_done();
            *left = bus.plan_stop(true, false).unwrap_or(0);
        }
        *left -= time;
        // SAFETY: nobody else has the bus.
        unsafe {
            if let Some((value, is_word)) = value {
                let value = value.into();
                *left = match (address, is_word) {
                    (0x2118, true) => calls::write_vram(bus, *left, value),
                    (0x2118 | 0x2119, false) => calls::write_half(bus, *left, value, address),
                    _ => calls::write(bus, address, is_word.into(), *left, value),
                };
                return 0;
            }
            let both = calls::read(bus, address, 1, *left);
            let [low, high, _, _, rest @ ..] = both.to_le_bytes();
            *left = i32::from_le_bytes(rest);
            u16::from_le_bytes([low, high])
        }
    }

    #[test]
    fn words_wait_in_the_buffer_and_nobody_sees_it() {
        // VRAM, its address and the way it goes on, the screen that is off or on, open bus, the picture, a
        // multiplication, and RAM through its port.
        const PLACES: [u32; 8] = [
            0x2116, 0x2115, 0x2100, 0x2000, 0x2139, 0x2134, 0x4202, 0x2180,
        ];
        let rom = vec![0; 0x8000];
        let mut buses = [(); 2].map(|()| (SnesBus::new(Cart::new(&rom).unwrap()), 0));
        let mut random = 1u32;
        let mut taken = 0;
        for step in 0..200_000_u32 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, value, place, mut kind] = random.to_le_bytes();
            // There are thousands of words in a row now and then.
            if step & 0x2000 != 0 {
                kind = 2;
            }
            let time = if kind & 0x3f == 1 {
                9000
            } else {
                i32::from(kind & 15) + 1
            };
            // Words, one half of each, or both halves one after the other. Now and then something else for once.
            let way = if kind == 9 {
                place
            } else {
                step.to_le_bytes()[1] >> 2
            };
            let (address, is_word) = match way & 3 {
                _ if kind >= 240 => (PLACES[usize::from(place & 7)], true),
                0 => (0x2118, true),
                1 => (0x2118, false),
                2 => (0x2119, false),
                _ => (0x2118 + (step & 1), false),
            };
            let value = u16::from_le_bytes([value, place]);
            let write = (kind < 240 || kind & 8 != 0).then_some((value, is_word));
            let [(fast, left), (plain, other)] = &mut buses;
            let values = [
                access(fast, left, time, address, write),
                access(plain, other, time, address, write),
            ];
            taken += usize::from(fast.words.count > 0);
            plain.close_words();
            assert_eq!(values[0], values[1], "step {step}");
            assert_eq!(left, other, "step {step}");
            if !fast.has_words() {
                assert_eq!(fast.ppu.last_noted(), plain.ppu.last_noted(), "step {step}");
            }
        }
        assert!(taken > 100_000, "only {taken}");
        let states = buses.map(|(mut bus, left)| {
            bus.go_to(left);
            bus.close_words();
            let mut bytes = vec![0; 0x10_0000];
            bus.transfer(&mut State::save(&mut bytes));
            bytes
        });
        assert!(states[0] == states[1]);
    }
}
