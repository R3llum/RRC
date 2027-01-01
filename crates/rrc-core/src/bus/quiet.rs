//! How long the registers that a waiting loop reads stay as they are.

use super::SnesBus;
use super::clock::LINE;
use super::events::NEVER;
use super::snes::READ_ENDS;
use crate::recomp::wait::Pass;

/// A set of registers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Watch {
    /// `$2140-$217F`
    ports: bool,
    /// `$4210`
    nmi_flag: bool,
    /// `$4212`
    blanking: bool,
    /// `$3030` of a Super FX. Only the bit that tells whether it runs may matter to the loop.
    chip: bool,
    /// `$3000-$37FF`: the memory inside an SA-1.
    iram: bool,
}

/// That bit.
pub const CHIP_RUNS: u16 = 0x20;
/// The bit of `$4212` that is set in the vertical blank.
pub const VERTICAL_BLANK: u8 = 0x80;

impl Watch {
    /// The register at an address, if waiting for it is understood.
    #[must_use]
    pub const fn register(address: u32) -> Option<Self> {
        let mut watch = Self {
            ports: false,
            nmi_flag: false,
            blanking: false,
            chip: false,
            iram: false,
        };
        if address & 0x40_0000 != 0 {
            return None;
        }
        match address & 0xffff {
            0x2140..=0x217f => watch.ports = true,
            0x4210 => watch.nmi_flag = true,
            0x4212 => watch.blanking = true,
            _ => return None,
        }
        Some(watch)
    }

    /// The status of a Super FX.
    #[must_use]
    pub fn chip() -> Self {
        Self {
            chip: true,
            ..Self::default()
        }
    }

    /// The memory inside an SA-1.
    #[must_use]
    pub fn iram() -> Self {
        Self {
            iram: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub const fn has_chip(self) -> bool {
        self.chip
    }

    #[must_use]
    pub const fn has_iram(self) -> bool {
        self.iram
    }

    /// `$4212`, and no other register.
    #[must_use]
    pub fn is_blanking(self) -> bool {
        let only = Self {
            blanking: true,
            ..Self::default()
        };
        self == only
    }

    /// As a number, for a file.
    #[must_use]
    pub fn bits(self) -> u8 {
        u8::from(self.ports)
            | u8::from(self.nmi_flag) << 1
            | u8::from(self.blanking) << 2
            | u8::from(self.chip) << 3
            | u8::from(self.iram) << 4
    }

    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            ports: bits & 1 != 0,
            nmi_flag: bits & 2 != 0,
            blanking: bits & 4 != 0,
            chip: bits & 8 != 0,
            iram: bits & 16 != 0,
        }
    }

    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self {
            ports: self.ports || other.ports,
            nmi_flag: self.nmi_flag || other.nmi_flag,
            blanking: self.blanking || other.blanking,
            chip: self.chip || other.chip,
            iram: self.iram || other.iram,
        }
    }
}

impl SnesBus {
    /// When the next exact event is due, or taken. `masked` is the I flag.
    #[must_use]
    pub fn next_event(&self, masked: bool) -> u64 {
        self.events.next_event().min(self.exact(masked))
    }

    /// The time until which these registers, and all memory but that inside an SA-1, stay as they were
    /// since `start`.
    /// HDMA may come before it, but not one that changes anything of these.
    /// `masked` is the I flag. The sound unit may run ahead to that time, which nobody can see.
    pub fn quiet_until(&mut self, watch: Watch, start: u64, masked: bool) -> u64 {
        let now = self.clock.now;
        let mut end = self.next_event(masked);
        if !self.dma.only_draws() || self.chip_at < end {
            end = end.min(self.late());
        }
        if watch.nmi_flag && self.events.nmi_flag_moved_since(start) {
            return now;
        }
        if watch.blanking {
            // An instruction reads this register in its last clock, so it must end before the change.
            end = end.min(self.next_blanking(start) - 1);
        }
        if watch.ports && end > now {
            if self
                .apu
                .unit()
                .answered_since(self.clock.real_time_at(start))
            {
                return now;
            }
            end = self.ports_quiet_until(end);
        }
        end
    }

    /// As `quiet_until`, for a loop that only asks `$4212` for the vertical blank, but a line earlier. HDMA
    /// takes less than a half of it, and a pass of such a loop much less than the rest. The vertical blank
    /// begins and ends with an event.
    pub fn almost_until_blank(&mut self, start: u64, masked: bool) -> u64 {
        let quiet = self.quiet_until(Watch::default(), start, masked);
        quiet.saturating_sub(LINE)
    }

    /// The same for a loop that asks for a line with this low byte: until a line before the next one.
    pub fn almost_until_line(&mut self, low: u8, start: u64, masked: bool) -> u64 {
        let line = self.clock.position().line;
        let asked = u16::from(low);
        let end = [asked, asked + 0x100]
            .into_iter()
            .find(|&asked| asked >= line)
            .map_or(NEVER, |asked| self.clock.time_of(asked, 0));
        let quiet = self.quiet_until(Watch::default(), start, masked);
        quiet.min(end).saturating_sub(LINE)
    }

    fn ports_quiet_until(&mut self, end: u64) -> u64 {
        let real_end = self.clock.real_time_at(end);
        let Some(cycle) = self.apu.unit().run_until_answer(real_end) else {
            return end;
        };
        // The last clock at which the CPU does not see the new value yet.
        self.last_until(end, self.apu.end_of(cycle))
    }

    pub(super) const fn note_port_use(&mut self) {
        self.port_used_before = [self.port_used_at, self.port_used_before[0]];
        self.port_used_at = self.clock.now;
    }

    /// Right after compiled code ran a pass of a loop that asks for a port, skips those that find the same value.
    /// `masked` is the I flag. False when that is not known.
    pub fn skip_asking_port(&mut self, pass: Pass, masked: bool) -> bool {
        // Two bytes, and the refresh.
        const LONGEST_READ: u64 = 12 + 40;
        let now = self.clock.now;
        let [after, before, first] = pass.after.map(u64::from);
        // Somebody may have come to the end of the loop from elsewhere, and has not seen the port.
        if self.port_used_at + after != now {
            return false;
        }
        let mut longest = after;
        if before != 0 {
            let [used, first_used] = self.port_used_before;
            if used + before != now || first != 0 && first_used + first != now {
                return false;
            }
            longest = before.max(first);
        }
        let read_at = self.clock.real_time() - longest - LONGEST_READ;
        if self.apu.unit().answered_since(read_at) {
            return true;
        }
        let limit = self.next_event(masked).min(self.late());
        let real_limit = self.clock.real_time_at(limit);
        // The SPC700 may also have cleared the ports: what is sent before that changes nothing.
        let answer = self.apu.unit().run_until_answer(real_limit);
        let same_until = answer.map_or(limit, |cycle| {
            self.last_until(limit, self.apu.end_of(cycle))
        });
        let length = u64::from(pass.clocks);
        // When the next pass reads its last byte.
        let next = now + length - after - READ_ENDS;
        let same = (same_until + length).saturating_sub(next) / length;
        let in_time = (limit - now).saturating_sub(1) / length;
        self.clock.now += same.min(in_time) * length;
        true
    }

    /// The last clock from now to the one before `end` that is not after `real` in real time. Now if there is none.
    pub(super) fn last_until(&self, end: u64, real: u64) -> u64 {
        let last = self.clock.last_before(real);
        last.min(end - 1).max(self.clock.now)
    }

    /// The last clock up to `end` at which the CPU finds the Super FX running, which goes ahead to it.
    pub fn chip_runs_until(&mut self, end: u64) -> u64 {
        let now = self.clock.now;
        let real_end = self.clock.real_time_at(end);
        match self.cart.run_chip_ahead(real_end) {
            Some(last) if last >= real_end => end,
            Some(last) => self.last_until(end, last),
            None => now,
        }
    }

    /// Lets time pass until `clock` in a loop that asks the Super FX all the time. The chip is ahead and
    /// still runs, so only the next look at it moves.
    pub fn skip_asking_chip(&mut self, clock: u64) {
        self.clock.now = clock;
        self.plan_chip(self.chip_at != NEVER);
    }

    /// When HDMA runs next, or the place comes where the frame may get more time.
    #[must_use]
    pub fn next_hdma(&self) -> u64 {
        self.hdma_at.min(self.hold_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cart::Cart;

    #[test]
    fn a_loop_that_did_not_see_the_port_is_not_skipped() {
        // After some lines the boot program shows that it is there.
        let is_skipped = |after: [u16; 3], used: [u64; 3]| {
            let mut bus = SnesBus::new(Cart::new(&vec![0; 0x8000]).unwrap());
            let pass = Pass {
                clocks: 152,
                after,
                sends: false,
            };
            bus.clock.now = 100;
            (0..100).any(|_| {
                bus.sync();
                bus.clock.now += 500;
                let now = bus.clock.now;
                bus.port_used_at = now - used[0];
                bus.port_used_before = [now - used[1], now - used[2]];
                bus.skip_asking_port(pass, true) && bus.clock.now > now
            })
        };
        assert!(is_skipped([22, 0, 0], [22, 60, 80]));
        assert!(!is_skipped([22, 0, 0], [21, 60, 80]));
        assert!(is_skipped([22, 52, 0], [22, 52, 80]));
        assert!(!is_skipped([22, 52, 0], [22, 60, 80]));
        assert!(is_skipped([22, 52, 90], [22, 52, 90]));
        assert!(!is_skipped([22, 52, 90], [22, 52, 80]));
    }
}
