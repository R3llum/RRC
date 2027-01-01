//! The time of a Super FX that may run faster than on the console. Section 7.3 of DESIGN.md.

use super::Gsu;
use crate::options::SuperFxSpeed;

/// Leads from the time of the console to that of the chip, and back.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pace {
    speed: SuperFxSpeed,
    /// The clocks that the chip would have had more when both times were the same.
    since: u64,
}

impl Pace {
    /// Both times are the same at `time`.
    const fn from(speed: SuperFxSpeed, time: u64) -> Self {
        let since = Self { speed, since: 0 }.more(time);
        Self { speed, since }
    }

    /// The clocks that the chip has had more than the console if both began at 0.
    const fn more(self, time: u64) -> u64 {
        match self.speed {
            SuperFxSpeed::Usual => 0,
            SuperFxSpeed::Faster => time / 2,
            SuperFxSpeed::Double => time,
        }
    }

    pub const fn to_chip(self, time: u64) -> u64 {
        time + self.more(time) - self.since
    }

    /// The last time of the console at which the chip has not gone past `time`.
    pub const fn to_console(self, time: u64) -> u64 {
        let all = time + self.since;
        match self.speed {
            SuperFxSpeed::Usual => all,
            SuperFxSpeed::Faster => (2 * all + 1) / 3,
            SuperFxSpeed::Double => all / 2,
        }
    }
}

impl Gsu {
    /// Goes on at another speed from now on. `time` is that of the console, and the chip has come to it.
    pub const fn set_speed(&mut self, time: u64, speed: SuperFxSpeed) {
        self.settle(time);
        self.pace = Pace::from(speed, time);
    }

    /// Takes the time of the console for that of the chip, which has come to it. A state is saved like this, so that it
    /// can go on at any speed.
    pub const fn settle(&mut self, time: u64) {
        let ahead = self.pace.to_chip(time) - time;
        // What is long over stays over.
        self.now = self.now.saturating_sub(ahead);
        self.rom_ready = self.rom_ready.saturating_sub(ahead);
        self.ram_ready = self.ram_ready.saturating_sub(ahead);
        self.has_loaded(time);
    }

    /// A state was loaded that was saved at `time`.
    pub const fn has_loaded(&mut self, time: u64) {
        self.pace = Pace::from(self.pace.speed, time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chip_gets_as_many_clocks_as_its_speed_says() {
        for (speed, halves) in [
            (SuperFxSpeed::Usual, 2),
            (SuperFxSpeed::Faster, 3),
            (SuperFxSpeed::Double, 4),
        ] {
            let pace = Pace::from(speed, 1001);
            assert_eq!(pace.to_chip(1001), 1001);
            assert_eq!(pace.to_chip(3001), 1001 + 1000 * halves);
        }
    }

    #[test]
    fn the_way_back_leads_to_the_last_time_before() {
        for speed in [
            SuperFxSpeed::Usual,
            SuperFxSpeed::Faster,
            SuperFxSpeed::Double,
        ] {
            let pace = Pace::from(speed, 777);
            for time in 800..900 {
                let back = pace.to_console(time);
                assert!(pace.to_chip(back) <= time && pace.to_chip(back + 1) > time);
            }
        }
    }
}
