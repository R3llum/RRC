//! The echo: a ring in the sound memory, read back through a filter of eight steps.
//!
//! Follows ares, `ares/sfc/dsp/echo.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::{Dsp, Ram, clamp, low_half, read_word};
use crate::bits::byte;
use crate::state::{Field, State};

pub(super) const FEEDBACK: usize = 0x0d;
pub(super) const START: usize = 0x6d;
pub(super) const LENGTH: usize = 0x7d;
/// The eight weights of the filter are here and every 16 registers further.
pub(super) const FILTER: usize = 0x0f;

#[derive(Clone, Copy, Debug, Default)]
pub struct Echo {
    /// The last eight samples read, left and right.
    pub(super) history: [[i16; 2]; 8],
    pub(super) newest: u8,
    /// Page of the ring. A change of the register is seen one sample later.
    pub(super) page: u8,
    pub(super) offset: u16,
    pub(super) length: u16,
}

impl Dsp {
    /// Runs the echo for one sample. `sent` is what the voices sent to it. Gives what comes back.
    pub(super) fn run_echo(&mut self, ram: &mut Ram, sent: [i32; 2]) -> [i32; 2] {
        let place = u16::from_be_bytes([self.echo.page, 0]).wrapping_add(self.echo.offset);
        let places = [place, place.wrapping_add(2)];
        self.echo.newest = (self.echo.newest + 1) % 8;
        self.echo.history[usize::from(self.echo.newest)] =
            places.map(|place| read_word(ram, place).cast_signed() >> 1);
        let heard = [0, 1].map(|side| self.filter(side));

        self.advance_ring();
        if !self.echo_is_read_only() {
            let feedback = self.signed(FEEDBACK);
            for (side, place) in places.into_iter().enumerate() {
                let back = low_half((heard[side] * feedback) >> 7);
                let value = (clamp(sent[side] + back) & !1).cast_unsigned();
                ram[usize::from(place)] = byte(value, 0);
                ram[usize::from(place.wrapping_add(1))] = byte(value, 1);
            }
        }
        heard
    }

    fn filter(&self, side: usize) -> i32 {
        let part = |step: usize| {
            let at = (usize::from(self.echo.newest) + 1 + step) % 8;
            let weight = self.signed(FILTER + 16 * step);
            (i32::from(self.echo.history[at][side]) * weight) >> 6
        };
        // Only the last addition has a limit.
        let sum = low_half((0..7).map(part).sum());
        clamp(sum + low_half(part(7))) & !1
    }

    fn advance_ring(&mut self) {
        let echo = &mut self.echo;
        echo.page = self.registers[START];
        if echo.offset == 0 {
            echo.length = u16::from(self.registers[LENGTH] & 0x0f) << 11;
        }
        echo.offset += 4;
        if echo.offset >= echo.length {
            echo.offset = 0;
        }
    }
}

impl Field for Echo {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.history,
            &mut self.newest,
            &mut self.page,
            &mut self.offset,
            &mut self.length,
        ]);
    }
}
