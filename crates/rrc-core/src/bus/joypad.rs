//! The two joypads: the automatic reading, and the serial ports `$4016` and `$4017`.

use crate::state::{Field, State};

/// Buttons in the order that the hardware sends them, first in bit 15:
/// B, Y, Select, Start, Up, Down, Left, Right, A, X, L, R, and four zeros.
#[derive(Clone, Debug, Default)]
pub struct Joypads {
    /// What the player holds now.
    pub held: [u16; 2],
    /// What the last automatic reading saw.
    pub read: [u16; 2],
    shift: [u16; 2],
    strobe: bool,
}

impl Joypads {
    pub fn read_all(&mut self) {
        self.read = self.held;
        self.shift = [0xffff; 2];
    }

    /// `$4016`
    pub fn set_strobe(&mut self, on: bool) {
        self.strobe = on;
        if on {
            self.shift = self.held;
        }
    }

    /// The next button of a port. After the last one a joypad sends ones.
    pub fn next_bit(&mut self, port: usize) -> u8 {
        if self.strobe {
            self.shift[port] = self.held[port];
        }
        let bit = self.shift[port] >> 15;
        self.shift[port] = self.shift[port] << 1 | 1;
        u8::from(bit != 0)
    }
}

impl Field for Joypads {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.read, &mut self.shift, &mut self.strobe]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_come_out_one_by_one_and_then_ones() {
        let mut pads = Joypads {
            held: [0xa000, 0],
            ..Joypads::default()
        };
        pads.set_strobe(true);
        pads.set_strobe(false);
        let bits: Vec<u8> = (0..18).map(|_| pads.next_bit(0)).collect();
        assert_eq!(bits[..4], [1, 0, 1, 0]);
        assert_eq!(bits[15..], [0, 1, 1]);
    }
}
