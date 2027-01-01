//! The sound unit: the processor SPC700 with its timers and ports, and the DSP.
//!
//! It runs behind the main CPU, and may be on another thread. It catches up when the CPU reads a port
//! and at the end of a frame.

mod alu;
mod boot;
mod calls;
pub mod decode;
mod dsp;
mod memory;
pub mod recomp;
pub mod spc;
mod timer;
pub mod unit;
mod waiting;

use crate::lend::Lent;
use crate::state::{Field, State};
use unit::Unit;

/// Cycles of the SPC700 for each clock of the main CPU, as a fraction.
#[derive(Clone, Copy)]
struct Speed(u64, u64);

impl Speed {
    /// 1,025,280 cycles a second (as in ares, `ares/sfc/system/system.cpp`) against 21,477,272 and
    /// 21,281,370 clocks.
    const fn new(pal: bool) -> Self {
        if pal {
            Self(102_528, 2_128_137)
        } else {
            Self(128_160, 2_684_659)
        }
    }

    const fn cycle_at(self, clock: u64) -> u64 {
        clock * self.0 / self.1
    }

    /// The last clock in a cycle.
    const fn end_of(self, cycle: u64) -> u64 {
        ((cycle + 1) * self.1).div_ceil(self.0) - 1
    }
}

/// What the unit shall do. All clocks are in real time.
#[derive(Clone, Copy, Debug)]
pub enum Order {
    /// The main CPU wrote to a port.
    Write {
        clock: u64,
        port: u8,
        value: u8,
    },
    CatchUp(u64),
    StartFrame,
    FinishFrame(u64),
}

/// The sound unit as the bus sees it.
pub struct Apu {
    unit: Lent<Unit>,
    speed: Speed,
}

impl Apu {
    #[must_use]
    pub fn new(pal: bool) -> Self {
        Self {
            unit: Lent::new(Unit::new(pal)),
            speed: Speed::new(pal),
        }
    }

    /// From now on another thread makes the sound, while the game goes on.
    pub fn start_thread(&mut self) {
        self.unit.start_thread("sound");
    }

    /// The unit, after everything so far is done.
    #[inline]
    pub fn unit(&mut self) -> &mut Unit {
        self.unit.get_again()
    }

    /// The last clock in a cycle of the SPC700.
    pub const fn end_of(&self, cycle: u64) -> u64 {
        self.speed.end_of(cycle)
    }

    #[inline]
    pub fn write_port(&mut self, clock: u64, port: u8, value: u8) {
        match self.unit.at_rest() {
            Some(unit) => unit.write_port(clock, port, value),
            None => self.unit.log().push(Order::Write { clock, port, value }),
        }
    }

    /// The game has come to `clock`, so the sound can follow.
    pub fn follow(&mut self, clock: u64) {
        self.unit.log().push(Order::CatchUp(clock));
        self.unit.send();
    }

    /// The state was saved, if anybody wanted that, and the game goes on.
    pub fn start_frame(&mut self) {
        self.unit.log().push(Order::StartFrame);
    }

    /// Makes all samples until `clock`.
    pub fn finish_frame(&mut self, clock: u64) {
        self.unit.log().push(Order::FinishFrame(clock));
        self.unit.send();
    }
}

impl Field for Apu {
    fn transfer(&mut self, state: &mut State) {
        self.unit().transfer(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycle_ends_right_before_the_next_one() {
        for speed in [Speed::new(false), Speed::new(true)] {
            for cycle in (0..50_000).chain(1 << 40..(1 << 40) + 50_000) {
                let end = speed.end_of(cycle);
                assert_eq!(
                    [end, end + 1].map(|clock| speed.cycle_at(clock)),
                    [cycle, cycle + 1]
                );
            }
        }
    }
}
