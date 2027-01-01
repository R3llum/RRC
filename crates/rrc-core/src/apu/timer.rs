//! The three timers of the SPC700. They count when someone looks.
//!
//! Follows ares, `ares/sfc/smp/timing.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use crate::bits::byte;
use crate::state::{Field, State};

#[derive(Clone, Copy, Debug)]
pub struct Timer {
    /// Cycles for each tick, as a power of two.
    shift: u32,
    /// Ticks since power on that have been counted.
    ticks: u64,
    enabled: bool,
    /// Ticks for each step of the output. 0 means 256.
    target: u8,
    count: u8,
    /// Four bits. Reading clears it.
    output: u8,
}

impl Timer {
    pub const fn new(shift: u32) -> Self {
        Self {
            shift,
            ticks: 0,
            enabled: false,
            target: 0,
            count: 0,
            output: 0,
        }
    }

    pub fn catch_up(&mut self, cycle: u64) {
        let ticks = cycle >> self.shift;
        let passed = ticks - self.ticks;
        self.ticks = ticks;
        if !self.enabled {
            return;
        }
        let period = if self.target == 0 {
            256
        } else {
            u64::from(self.target)
        };
        let first = self.ticks_to_output();
        if passed < first {
            self.count = self.count.wrapping_add(low(passed));
            return;
        }
        let rest = passed - first;
        self.output = self.output.wrapping_add(low(1 + rest / period)) & 0x0f;
        self.count = low(rest % period);
    }

    /// A count that is already past the target goes on to 256.
    fn ticks_to_output(&self) -> u64 {
        u64::from(self.target.wrapping_sub(self.count).wrapping_sub(1)) + 1
    }

    /// The first cycle from this one on in which the output is not 0. `None` when the timer is off.
    pub fn next_output(&mut self, cycle: u64) -> Option<u64> {
        self.catch_up(cycle);
        if self.output != 0 {
            return Some(cycle);
        }
        let tick = self.ticks + self.ticks_to_output();
        self.enabled.then_some(tick << self.shift)
    }

    pub const fn target(&self) -> u8 {
        self.target
    }

    pub fn set_target(&mut self, cycle: u64, target: u8) {
        self.catch_up(cycle);
        self.target = target;
    }

    /// Turning a timer on starts it from 0.
    pub fn enable(&mut self, cycle: u64, on: bool) {
        self.catch_up(cycle);
        if on && !self.enabled {
            (self.count, self.output) = (0, 0);
        }
        self.enabled = on;
    }

    pub fn read(&mut self, cycle: u64) -> u8 {
        self.catch_up(cycle);
        std::mem::take(&mut self.output)
    }
}

/// The lowest byte of a number.
const fn low(value: u64) -> u8 {
    byte((value & 0xff) as u32, 0)
}

impl Field for Timer {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.ticks,
            &mut self.enabled,
            &mut self.target,
            &mut self.count,
            &mut self.output,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timer_counts_the_same_in_small_and_large_steps() {
        for target in [0, 1, 7, 255] {
            let mut often = Timer::new(4);
            often.set_target(0, target);
            often.enable(0, true);
            let mut once = often;
            let end = 9 * 256 * 16 + 5;
            for cycle in 0..end {
                often.catch_up(cycle);
            }
            once.catch_up(end - 1);
            assert_eq!((often.count, often.output), (once.count, once.output));
        }
    }

    #[test]
    fn a_timer_knows_when_its_output_is_not_0_any_more() {
        for target in [0, 1, 7, 255] {
            let mut timer = Timer::new(4);
            timer.set_target(0, target);
            timer.enable(0, true);
            for cycle in 0..9 * 256 * 16 {
                let next = timer.next_output(cycle);
                assert_eq!(next == Some(cycle), timer.output != 0);
                let mut later = timer;
                later.catch_up(cycle + 1);
                let ticks = timer.output == 0 && later.output != 0;
                assert_eq!(next == Some(cycle + 1), ticks);
                if cycle % 5000 == 0 {
                    timer.read(cycle);
                }
            }
        }
        assert_eq!(Timer::new(4).next_output(9), None);
    }

    #[test]
    fn reading_clears_the_output() {
        let mut timer = Timer::new(7);
        timer.set_target(0, 2);
        timer.enable(0, true);
        assert_eq!(timer.read(255), 0);
        assert_eq!(timer.read(3 * 256), 3);
        assert_eq!(timer.read(3 * 256), 0);
    }

    #[test]
    fn a_target_below_the_count_is_met_after_a_full_round() {
        let mut timer = Timer::new(0);
        timer.set_target(0, 100);
        timer.enable(0, true);
        timer.set_target(50, 10);
        assert_eq!(timer.read(50 + 215), 0);
        assert_eq!(timer.read(50 + 216), 1);
    }
}
