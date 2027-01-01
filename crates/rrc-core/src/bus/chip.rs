//! When a chip in the cartridge runs, and what it does to the main CPU.

use super::SnesBus;
use super::events::NEVER;
use super::snes::READ_ENDS;
use crate::options::SuperFxSpeed;

/// Clocks between two looks at a chip that may interrupt the CPU.
const CHECK: u64 = 600;

/// What the main CPU last read from a chip in the cartridge.
#[derive(Clone, Copy, Default)]
pub struct Look {
    register: u32,
    value: u8,
    /// How many times it has read from it since somebody set this to 0.
    pub count: u32,
}

impl SnesBus {
    /// Reads from the chip.
    pub(super) fn look(&mut self, register: u32) -> u8 {
        // One that rests has nothing to do that this could show.
        let rests = self.cart.chip.rests();
        if !rests {
            self.cart.catch_up_chip(self.clock.real_time());
        }
        let value = self.cart.read_chip(register, self.open_bus);
        if !rests {
            self.look_at_chip();
        }
        self.last_look = Look {
            register,
            value,
            count: self.last_look.count + 1,
        };
        value
    }

    /// Lets the CPU do nothing but read a byte from the chip again, with an instruction that ends at `end`.
    /// False when it is another one now. Then only the chip has gone on.
    pub fn look_again(&mut self, look: Look, end: u64) -> bool {
        self.clock.now = end - READ_ENDS;
        self.cart.catch_up_chip(self.clock.real_time());
        let is_same = self.cart.read_chip(look.register, self.open_bus) == look.value;
        if is_same {
            self.look_at_chip();
        }
        is_same
    }

    /// Lets an SA-1 go on until the CPU looks at it with an instruction that ends at `last`, but only while
    /// those bytes stay the same. Up to the time that this gives, instructions that end then find what they did.
    pub fn look_until(&mut self, looks: [Look; 2], last: u64) -> u64 {
        let end = last - READ_ENDS;
        let time = self.clock.real_time_at(end);
        let watched = looks.map(|look| (look.register, look.value));
        let same = self.cart.run_sa1_ahead(time, watched).unwrap_or_default();
        if same < self.clock.real_time() {
            return self.clock.now;
        }
        self.last_until(end + 1, same) + READ_ENDS
    }

    /// The CPU has looked at the chip with an instruction that ended at `end`, and found what it did before.
    pub fn has_looked(&mut self, end: u64) {
        self.clock.now = end - READ_ENDS;
        self.plan_chip(self.cart.chip.may_interrupt());
    }

    /// When something is due other than the next look at the chip.
    pub fn next_other(&self, masked: bool) -> u64 {
        let late = self.hdma_at.min(self.share_at);
        late.min(self.next_event(masked))
    }

    /// Lets the chip run until now.
    pub(super) fn catch_up_chip(&mut self) {
        if self.cart.chip.runs() {
            self.cart.catch_up_chip(self.clock.real_time());
            self.look_at_chip();
        }
    }

    /// From now on a Super FX gets so many clocks.
    pub fn set_super_fx_speed(&mut self, speed: SuperFxSpeed) {
        self.catch_up_chip();
        if let Some(chip) = self.cart.chip.gsu() {
            chip.set_speed(self.clock.real_time(), speed);
        }
    }

    /// Follows what the chip has just changed.
    pub(super) fn look_at_chip(&mut self) {
        let now = self.clock.now;
        let chip = &self.cart.chip;
        self.events.set_chip_irq(now, chip.interrupts_main());
        self.plan_chip(chip.may_interrupt() && !chip.rests());
        if let Some(is_usual) = self.cart.chip.take_moved(self.cart.rom.len()) {
            self.rom_moved = !is_usual;
            self.map_pages();
        }
    }

    /// Plans the next look at the chip.
    #[inline]
    pub(super) fn plan_chip(&mut self, may_interrupt: bool) {
        self.chip_at = if may_interrupt {
            self.clock.after(CHECK)
        } else {
            NEVER
        };
        self.plan_late();
    }

    pub(super) fn plan_late(&mut self) {
        self.late = self.hdma_at.min(self.chip_at).min(self.share_at);
    }

    /// Where the CPU goes for an interrupt, if the chip and not the ROM decides that.
    #[must_use]
    pub const fn chip_vector(&self, vector: u16) -> Option<u16> {
        self.cart.chip.main_vector(vector)
    }
}
