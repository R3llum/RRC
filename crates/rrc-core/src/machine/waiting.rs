//! Skips loops that only wait. Section 5.6 of DESIGN.md.

use super::Machine;
use crate::bits::low_byte;
use crate::bus::chip::Look;
use crate::bus::quiet::{CHIP_RUNS, VERTICAL_BLANK, Watch};
use crate::decode::flag;
use crate::interp::Cpu;
use crate::recomp::key::Key;
use crate::recomp::wait::{Asked, Wait};
use std::ops::RangeInclusive;

/// A boundary in one pass of a loop.
pub struct Stop {
    /// Clocks since the start of the pass.
    time: u64,
    cpu: Cpu,
    /// The last byte on the bus.
    open_bus: u8,
    /// Which byte `$213D` gives next.
    line_high: bool,
    /// The instruction before it used a register, so HDMA may come in the middle of that.
    used_register: bool,
    /// The CPU stood still before it, so an event that is due at this very clock has happened.
    waited: bool,
    /// What the instruction before it read from the chip.
    look: Look,
}

/// What a pass looks at in a chip.
struct Looks {
    at: [Look; 2],
    /// When it has looked at the last one, and how long the pass is.
    last_at: u64,
    length: u64,
}

impl Looks {
    /// `None` if there are more than two, or if the pass is so long that a look at the chip is due in between.
    fn of(pass: &[Stop]) -> Option<Self> {
        const LONGEST: u64 = 500;
        let mut looks = pass.iter().filter(|stop| stop.look.count > 0);
        let first = looks.next()?;
        let last = looks.next().unwrap_or(first);
        let length = pass.last()?.time;
        (length < LONGEST && looks.next().is_none()).then_some(Self {
            at: [first.look, last.look],
            last_at: last.time,
            length,
        })
    }
}

/// What comes after a repeated pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Pass,
    /// The next boundary is after the end.
    End,
    /// The CPU does something else than in the pass before.
    Elsewhere,
}

impl Machine {
    /// Skips passes of a loop at `key` that asks the sound unit, after compiled code came back to it. The next one
    /// runs in compiled code again. False when the loop is another one, or has to wait for something else.
    pub(super) fn skip_asking_port(&mut self, key: Key) -> bool {
        let recompiler = self.recompiler.as_ref();
        let wait = recompiler.and_then(|recompiler| recompiler.wait(key));
        let Some(pass) = wait.and_then(|wait| wait.port) else {
            return false;
        };
        let masked = self.cpu.has(flag::I);
        self.bus.skip_asking_port(pass, masked)
    }

    /// Runs one pass of a loop that only waits, and skips those that would do the same.
    pub(super) fn run_wait(&mut self, wait: Wait) {
        let before = self.cpu.clone();
        let place = before.pc..=wait.last;
        let memory = self.bytes_at(wait.written);
        let start = self.bus.clock.now;
        let masked = before.has(flag::I);
        let asks_chip = wait.watch.has_chip();
        // When it comes to rest during the pass, it may have changed what the pass had read before.
        let is_quiet = !wait.watch.has_iram() || self.bus.cart.chip.rests();
        // A chip that may interrupt is looked at in every pass of a loop that asks it.
        let late = if asks_chip {
            self.bus.next_hdma()
        } else {
            self.bus.late()
        };
        let limit = self.bus.next_event(masked).min(late);
        let shows_line = self.bus.shows_line();
        if !self.run_pass(&place, limit) {
            return;
        }
        if let Some(line) = self.asked_line(wait) {
            if shows_line {
                let end = self.bus.almost_until_line(line, start, masked);
                self.repeat_carelessly(end, masked);
            }
            return;
        }
        if self.asks_for_vertical_blank(wait) {
            let end = self.bus.almost_until_blank(start, masked);
            if self.repeat_carelessly(end, masked) {
                return;
            }
        }
        if self.cpu != before || self.bytes_at(wait.written) != memory {
            return;
        }
        if !is_quiet {
            if wait.watch == Watch::iram() {
                self.ask_working_chip(masked);
            }
            return;
        }
        if asks_chip {
            self.wait_for_chip(place, self.bus.clock.now - start);
        } else {
            let end = self.bus.quiet_until(wait.watch, start, masked);
            // Where an instruction was run, the interrupts have been looked at.
            if self.repeat_pass(end) {
                self.at_boundary();
                self.check_exact(masked);
            }
        }
    }

    /// Runs one pass and remembers it. False when it leaves the loop or comes to `limit`, where
    /// other things happen.
    fn run_pass(&mut self, place: &RangeInclusive<u16>, limit: u64) -> bool {
        let start = self.bus.clock.now;
        self.pass.clear();
        loop {
            let waited = self.cpu.waiting;
            self.bus.last_look = Look::default();
            let used_register = if waited {
                self.wait();
                false
            } else {
                self.interpret()
            };
            if self.since_boundary == 0 {
                self.pass.push(Stop {
                    time: self.bus.clock.now - start,
                    cpu: self.cpu.clone(),
                    open_bus: self.bus.open_bus,
                    line_high: self.bus.line_high(),
                    used_register,
                    waited,
                    look: self.bus.last_look,
                });
            }
            if !place.contains(&self.cpu.pc) || self.bus.clock.now >= limit {
                return false;
            }
            if self.cpu.pc == *place.start() {
                return true;
            }
        }
    }

    /// Whether nothing else that the loop reads can end it.
    fn asks_for_vertical_blank(&self, wait: Wait) -> bool {
        let bits = match wait.asked {
            None | Some(Asked::Line(_) | Asked::LineAt(_)) => return false,
            Some(Asked::These(bits)) => bits,
            Some(Asked::OfA) => low_byte(self.cpu.a),
        };
        bits == VERTICAL_BLANK
    }

    /// The low byte of the line that the loop waits for, if it does.
    fn asked_line(&self, wait: Wait) -> Option<u8> {
        match wait.asked {
            Some(Asked::Line(line)) => Some(line),
            Some(Asked::LineAt(place)) => Some(self.bus.space.wram()[place as usize]),
            _ => None,
        }
    }

    /// Skips the passes of such a loop up to `end`. On the way the CPU does not hold what else it reads as
    /// it is, so `end` must be early enough to read that again before anything happens. False when it is too
    /// late to skip any.
    fn repeat_carelessly(&mut self, end: u64, masked: bool) -> bool {
        if end <= self.bus.clock.now {
            return false;
        }
        if self.repeat_pass(end) {
            self.at_boundary();
            self.check_exact(masked);
        }
        true
    }

    /// Repeats a pass that reads the memory of an SA-1, which works on. The chip catches up for every look as
    /// it always does, but the CPU has nothing to do as long as it finds the same.
    fn ask_working_chip(&mut self, masked: bool) {
        // Of two bytes, the first one may change while the chip goes on for the second one.
        if self.pass.iter().any(|stop| stop.look.count > 1) {
            return;
        }
        let pass = std::mem::take(&mut self.pass);
        let looks = Looks::of(&pass);
        let mut now = self.bus.clock.now;
        let mut last = None;
        'passes: while !self.bus.cart.chip.rests() {
            let mut same_until = 0;
            if let Some(looks) = &looks {
                let passes;
                (passes, same_until) = self.look_ahead(now, looks, masked);
                if passes > 0 {
                    now += passes * looks.length;
                    last = pass.last();
                }
            }
            let start = now;
            for stop in &pass {
                let time = start + stop.time;
                if time >= self.bus.late().min(self.bus.next_event(masked)) {
                    break 'passes;
                }
                if stop.look.count > 0 {
                    if time <= same_until {
                        self.bus.has_looked(time);
                    } else if !self.bus.look_again(stop.look, time) {
                        break 'passes;
                    }
                }
                now = time;
                last = Some(stop);
            }
        }
        // The CPU runs the next instruction itself.
        self.bus.clock.now = now;
        if let Some(stop) = last {
            self.bus.open_bus = stop.open_bus;
            self.cpu.clone_from(&stop.cpu);
            self.at_boundary();
            self.check_exact(masked);
        }
        self.pass = pass;
    }

    /// Lets the chip go on for all passes from `start` on that come before anything else. Gives how many of
    /// them find what the last one did, and until when the looks of the next one do.
    fn look_ahead(&mut self, start: u64, looks: &Looks, masked: bool) -> (u64, u64) {
        let due = self.bus.next_other(masked);
        let most = due.saturating_sub(start + 1) / looks.length;
        if most == 0 {
            return (0, 0);
        }
        let first = start + looks.last_at;
        let same_until = self
            .bus
            .look_until(looks.at, first + (most - 1) * looks.length);
        let passes = (same_until + looks.length).saturating_sub(first) / looks.length;
        if passes > 0 {
            self.bus.has_looked(first + (passes - 1) * looks.length);
        }
        (passes, same_until)
    }

    /// Skips passes of a loop that asks whether the Super FX runs. In the middle of a pass the CPU holds
    /// other bits of the status too, and the chip is ahead. So the last passes before an event run as
    /// they are.
    fn wait_for_chip(&mut self, place: RangeInclusive<u16>, length: u64) {
        const LAST_PASSES: u64 = 3;
        let mask = if self.cpu.has(flag::M) { 0xff } else { 0xffff };
        let masked = self.cpu.has(flag::I);
        let limit = self
            .bus
            .next_event(masked)
            .saturating_sub(LAST_PASSES * length);
        if self.cpu.a & mask & !CHIP_RUNS != 0 || limit <= self.bus.clock.now {
            return;
        }
        let end = self.bus.chip_runs_until(limit);
        while self.bus.clock.now < end {
            let quiet = end.min(self.bus.next_hdma());
            let passes = quiet.saturating_sub(self.bus.clock.now) / length;
            if passes > 0 {
                let clock = self.bus.clock.now + passes * length;
                self.bus.skip_asking_chip(clock);
                self.at_boundary();
                self.check_exact(masked);
            }
            let is_at_start = self.cpu.pc == *place.start();
            if quiet == end || !is_at_start || !self.ask_chip_once(&place, end) {
                return;
            }
        }
    }

    /// Runs one pass with HDMA in it. False when the CPU is not back at the start after that.
    fn ask_chip_once(&mut self, place: &RangeInclusive<u16>, end: u64) -> bool {
        let masked = self.cpu.has(flag::I);
        let pass = std::mem::take(&mut self.pass);
        let mut before = 0;
        for stop in &pass {
            let time = self.bus.clock.now + stop.time - before;
            before = stop.time;
            // Up to `end` the CPU finds the chip running, so the pass goes on like the first one.
            if time >= end || stop.used_register && time >= self.bus.late() {
                self.interpret_block();
            } else {
                self.bus.skip_asking_chip(time);
                self.go_to(stop, time);
                self.check_exact(masked);
            }
            if !place.contains(&self.cpu.pc) {
                break;
            }
        }
        self.pass = pass;
        self.cpu.pc == *place.start()
    }

    /// Goes on as if the pass was run again and again, to the last boundary that is not after `end`.
    /// HDMA takes its time in between, but changes nothing that the loop can see. False when the CPU
    /// left the loop, for an interrupt that came while HDMA ran.
    fn repeat_pass(&mut self, end: u64) -> bool {
        let pass = std::mem::take(&mut self.pass);
        let mut next = Next::Pass;
        while next == Next::Pass && self.skip_passes(&pass, end) {
            next = self.repeat_once(&pass, end);
        }
        self.pass = pass;
        next != Next::Elsewhere
    }

    /// Skips the whole passes before the next HDMA. False when nothing is left until `end`.
    fn skip_passes(&mut self, pass: &[Stop], end: u64) -> bool {
        let Some(last) = pass.last() else {
            return false;
        };
        let now = self.bus.clock.now;
        let quiet = end.min(self.bus.late());
        let passes = quiet.saturating_sub(now) / last.time;
        if passes > 0 {
            self.go_to(last, now + passes * last.time);
        }
        self.bus.clock.now < end
    }

    /// Runs one pass, with an HDMA in it.
    fn repeat_once(&mut self, pass: &[Stop], end: u64) -> Next {
        let mut before = 0;
        for stop in pass {
            let time = self.bus.clock.now + stop.time - before;
            before = stop.time;
            if time > end {
                return Next::End;
            }
            if stop.used_register && time >= self.bus.late() {
                self.interpret_block();
                // It may have read other bits than in the first pass, but none that matter.
                if self.cpu.pc != stop.cpu.pc {
                    return Next::Elsewhere;
                }
            } else {
                self.go_to(stop, time);
            }
        }
        Next::Pass
    }

    #[inline]
    fn go_to(&mut self, stop: &Stop, time: u64) {
        self.bus.clock.now = time;
        self.bus.open_bus = stop.open_bus;
        self.bus.set_line_high(stop.line_high);
        self.cpu.clone_from(&stop.cpu);
        if stop.waited {
            self.sync_waiting();
        } else {
            self.at_boundary();
        }
    }

    fn interpret_block(&mut self) {
        self.interpret();
        while self.since_boundary != 0 {
            self.interpret();
        }
    }

    /// Bytes of work RAM.
    fn bytes_at<const N: usize>(&self, places: [Option<u32>; N]) -> [u8; N] {
        let wram = self.bus.space.wram();
        places.map(|place| place.map_or(0, |offset| wram[offset as usize]))
    }
}
