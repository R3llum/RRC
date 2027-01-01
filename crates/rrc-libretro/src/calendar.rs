//! Keeps the clock of a cartridge going while the game is not running. The frontend saves these bytes
//! as it saves the battery memory.

use rrc_core::chips::calendar::{Calendar, SAVED};
use std::time::{SystemTime, UNIX_EPOCH};

/// The date in the cartridge, and from here on when that was, in seconds since 1970.
const WHEN: usize = 16;
const SIZE: usize = 24;

pub struct SavedClock {
    pub bytes: [u8; SIZE],
    /// The game has begun, so the cartridge knows the time.
    is_running: bool,
}

impl SavedClock {
    pub const fn new() -> Self {
        Self {
            bytes: [0; SIZE],
            is_running: false,
        }
    }

    /// Before each frame. The first time, the clock goes on by the time since it was saved. A clock
    /// that was never saved gets the time of the player.
    pub fn update(&mut self, clock: &mut Calendar, now: u64) {
        if !self.is_running {
            self.is_running = true;
            self.start(clock, now);
        }
        self.bytes[..SAVED].copy_from_slice(&clock.save());
        self.bytes[WHEN..].copy_from_slice(&now.to_le_bytes());
    }

    fn start(&self, clock: &mut Calendar, now: u64) {
        let (Some((saved, _)), Some((when, _))) = (
            self.bytes.split_first_chunk(),
            self.bytes[WHEN..].split_first_chunk(),
        ) else {
            return;
        };
        match u64::from_le_bytes(*when) {
            0 => clock.set(now),
            when => clock.restore(*saved, now.saturating_sub(when)),
        }
    }
}

/// Seconds since 1970 as a clock on the wall counts them where the player is.
pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let seconds = since.map_or(0, |since| since.as_secs());
    let Ok(time) = libc::time_t::try_from(seconds) else {
        return seconds;
    };
    // SAFETY: `tm` is a plain structure, for which all zeros are valid.
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live values of the right type.
    unsafe { libc::localtime_r(&raw const time, &raw mut local) };
    seconds.saturating_add_signed(local.tm_gmtoff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_goes_on_while_nobody_plays() {
        let mut saved = SavedClock::new();
        let mut clock = Calendar::default();
        // 29 December 2026, 12:34:56.
        saved.update(&mut clock, 1_798_547_696);
        assert_eq!((clock.year, clock.day, clock.second), (2026, 29, 56));
        saved.update(&mut clock, 1_798_547_700);
        assert_eq!(clock.second, 56, "in the game its own time counts");

        let mut next = SavedClock::new();
        next.bytes = saved.bytes;
        let mut clock = Calendar::default();
        next.update(&mut clock, 1_798_547_700 + 3 * 24 * 60 * 60 + 2);
        assert_eq!((clock.year, clock.month, clock.day), (2027, 1, 1));
        assert_eq!((clock.hour, clock.second), (12, 58));
    }
}
