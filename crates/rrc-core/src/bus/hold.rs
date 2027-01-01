//! More time for the CPU in a frame whose work does not fit. Section 2.4 of DESIGN.md.
//!
//! A line before vertical blank a hold may begin. `Clock::now` goes on in it, but the picture, the sound, the chips
//! and everything that is due stay where they are, as during the refresh of the memory. At its end `now` goes back
//! to where it was. So the CPU, compiled or not, counts its clocks as always.

use super::SnesBus;
use super::clock::Clock;
use super::events::NEVER;
use crate::recomp::wait::MOST_USES;

impl SnesBus {
    /// Gives frames more time from now on, or no longer.
    pub fn reduce_slowdown(&mut self, is_on: bool) {
        self.may_hold = is_on;
        self.plan_hold();
    }

    /// Finds the place in this frame where a hold may begin, and the next one where the picture may follow.
    pub(super) fn plan_hold(&mut self) {
        if self.clock.is_held() {
            return;
        }
        let begin = self.clock.time_of(self.events.last_line - 1, 0);
        let may_begin = self.may_hold && self.clock.now < begin;
        self.hold_at = if may_begin { begin } else { NEVER };
        self.plan_share();
    }

    /// Begins the hold if the CPU still works, and the picture is not finished yet. Otherwise this frame has none.
    #[cold]
    pub fn begin_hold(&mut self, works: bool) {
        self.hold_at = NEVER;
        if works && self.clock.position().line < self.events.last_line {
            self.hold_at = self.clock.hold();
            self.move_events(Clock::later);
        }
        self.plan_share();
    }

    /// Ends the hold, if there is one.
    pub fn end_hold(&mut self) {
        if !self.clock.is_held() {
            return;
        }
        self.move_events(Clock::without_hold);
        self.clock.go_on();
        self.hold_at = NEVER;
        self.plan_share();
        // These times were in the hold.
        self.port_used_at = 0;
        self.port_used_before = [0; MOST_USES - 1];
    }

    /// Moves all that is to come.
    fn move_events(&mut self, to: fn(&Clock, u64) -> u64) {
        let clock = &self.clock;
        self.events.move_all(|time| to(clock, time));
        self.hdma_at = to(clock, self.hdma_at);
        self.chip_at = to(clock, self.chip_at);
        // The line that a write changes is looked up again.
        self.picture_line = 0;
        self.picture_line_until = 0;
    }
}
