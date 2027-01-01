//! Skips the loops in which the SPC700 waits for a timer or for the main CPU.
//!
//! When it jumps back to a place and its registers are as they were there before, one more pass is
//! run and watched. If that leaves no change behind, all passes do the same until a timer ticks or
//! a byte of the main CPU arrives.

use super::boot;
use super::dsp::Ram;
use super::memory::{Memory, Shared};
use super::spc::{Bus, Spc, step};
use super::unit::Unit;

/// A pass with more instructions is not a waiting loop. The longest ones in 25 games have 13 to 16.
const LONGEST_PASS: u32 = 16;
/// Most waiting loops write nothing. Some call routines, which leaves return addresses in memory.
const MOST_WRITES: usize = 12;

/// The registers at the last jumps back, by the low bits of the place.
#[derive(Clone, Copy, Default)]
pub struct Seen([Spc; 8]);

impl Seen {
    /// Notes the registers after a jump back. True when they were the same the last time.
    #[inline]
    pub fn again(&mut self, spc: &Spc) -> bool {
        let place = &mut self.0[usize::from(spc.pc & 7)];
        let same = *place == *spc;
        *place = *spc;
        same
    }
}

/// Loops that work can have the same registers after each pass. They are looked at once in so many times.
const PAUSE: u8 = 3;

/// Most different bytes that the instructions of a pass use, apart from their own.
const MOST_BYTES: usize = 24;

/// Added to the address of a register that a pass wrote, in its notes. The boot program can be there, so no other byte
/// is noted with such an address.
const WRITTEN: u16 = 0xff00;

/// A pass that left nothing behind. It does the same whenever all that it uses is the same again.
#[derive(Clone, Copy, Default)]
pub struct Proof {
    /// The registers when it began.
    spc: Spc,
    code: [(u16, [u8; 3]); LONGEST_PASS as usize],
    instructions: usize,
    /// Other bytes that it read or wrote, as they were when it began.
    bytes: [(u16, u8); MOST_BYTES],
    count: usize,
    /// The timers that it read, one bit for each.
    timers: u8,
    /// Its cycles. 0: this is no proof.
    length: u64,
    /// It used something that is not noted here.
    is_open: bool,
    /// How often nobody looks at the loop, because a pass was too long.
    pause: u8,
}

impl Proof {
    /// A pass begins with these registers. Gives the place to note it, unless that was not possible the last time.
    fn begin(&mut self, spc: &Spc) -> Option<&mut Self> {
        self.length = 0;
        if self.is_open && self.spc == *spc {
            return None;
        }
        (self.spc, self.is_open) = (*spc, false);
        (self.instructions, self.count) = (0, 0);
        Some(self)
    }

    fn note_code(&mut self, address: u16, ram: &Ram) {
        let code = ram[usize::from(address)..].first_chunk();
        match (self.code.get_mut(self.instructions), code) {
            (Some(place), Some(&code)) if !is_special(address) && !is_special(address + 2) => {
                *place = (address, code);
                self.instructions += 1;
            }
            _ => self.is_open = true,
        }
    }

    /// Notes a byte in memory or a port of the main CPU, or, with `WRITTEN`, what a register got.
    fn note(&mut self, address: u16, value: u8) {
        match self.bytes.get_mut(self.count) {
            Some(place) => {
                *place = (address, value);
                self.count += 1;
            }
            None => self.is_open = true,
        }
    }

    /// Everything that the pass uses is as it was, except perhaps the timers.
    pub fn holds(&self, spc: &Spc, memory: &Memory) -> bool {
        let Shared { ram, to_spc, .. } = &*memory.shared;
        let is_same = |&(address, value): &(u16, u8)| match address {
            0xf4..=0xf7 => to_spc[usize::from(address & 3)] == value,
            boot::START.. => memory.has_in_register(address - WRITTEN, value),
            _ => ram[usize::from(address)] == value && !memory.is_reached(address),
        };
        let is_same_code = |&(address, code): &(u16, [u8; 3])| {
            ram[usize::from(address)..].first_chunk() == Some(&code) && !memory.is_echo(address)
        };
        self.spc == *spc
            && self.bytes[..self.count].iter().all(is_same)
            && self.code[..self.instructions].iter().all(is_same_code)
    }
}

/// Which of the proofs is for the loop at this place. A program has few of them.
pub fn slot_of(spc: &Spc) -> usize {
    usize::from(spc.pc & 7)
}

/// Registers, and where the boot program can be.
const fn is_special(address: u16) -> bool {
    matches!(address, 0xf0..=0xff | boot::START..)
}

/// The bus during a pass that is watched.
struct Watched<'a> {
    memory: &'a mut Memory,
    /// Where the pass is noted.
    proof: Option<&'a mut Proof>,
    /// The first bytes that changed, with what was there before.
    writes: [(u16, u8); MOST_WRITES],
    count: usize,
    /// The timers that were read, one bit for each.
    timers: u8,
    /// Another pass would not do the same.
    differs: bool,
}

impl Bus for Watched<'_> {
    fn fetch(&mut self, address: u16) -> [u8; 3] {
        self.memory.fetch(address)
    }

    fn read(&mut self, address: u16) -> u8 {
        let value = self.memory.read(address);
        if is_special(address) && !matches!(address, 0xf4..=0xf7 | 0xfd..=0xff) {
            self.give_up();
        } else if !matches!(address, 0xfd..=0xff) && !self.has_changed(address) {
            // What the pass itself has changed was noted then, as it was before.
            self.note(address, value);
        }
        match address {
            0xf3 => self.differs |= self.memory.dsp_reports(),
            0xfd..=0xff => {
                self.timers |= 1 << (address - 0xfd);
                self.differs |= value != 0;
            }
            _ => self.differs |= self.memory.is_echo(address),
        }
        value
    }

    fn write(&mut self, address: u16, value: u8) {
        self.differs |= self.memory.matters(address, value);
        let before = self.memory.shared.ram[usize::from(address)];
        if self.memory.has_in_register(address, value) {
            self.note(WRITTEN + address, value);
        } else if is_special(address) {
            self.give_up();
        } else if !self.has_changed(address) {
            self.note(address, before);
        }
        if before != value && !self.has_changed(address) {
            match self.writes.get_mut(self.count) {
                Some(place) => {
                    *place = (address, before);
                    self.count += 1;
                }
                None => self.differs = true,
            }
        }
        self.memory.write(address, value);
    }

    fn spend(&mut self, cycles: u8) {
        self.memory.spend(cycles);
    }
}

impl Watched<'_> {
    /// Runs one pass, and gives whether it came back to where it began. `None` if it cannot be one that only waits.
    #[inline]
    fn run_pass(&mut self, spc: &mut Spc, end: u64) -> Option<bool> {
        let (first, answered) = (spc.pc, self.memory.answered);
        for _ in 0..LONGEST_PASS {
            let now = self.memory.cycle;
            if now >= end || self.memory.dsp_is_due() <= now {
                return None;
            }
            self.memory.began = now;
            if let Some(proof) = &mut self.proof {
                proof.note_code(spc.pc, &self.memory.shared.ram);
            }
            step(spc, self);
            if self.differs || spc.halted {
                return None;
            }
            let is_over = self.memory.answered != answered || !self.memory.changed.is_empty();
            if spc.pc == first || is_over {
                break;
            }
        }
        Some(spc.pc == first)
    }

    fn note(&mut self, address: u16, value: u8) {
        if let Some(proof) = &mut self.proof {
            proof.note(address, value);
        }
    }

    /// The pass uses something that cannot be noted.
    fn give_up(&mut self) {
        if let Some(proof) = &mut self.proof {
            proof.is_open = true;
        }
    }

    fn has_changed(&self, address: u16) -> bool {
        let mut known = self.writes[..self.count].iter();
        known.any(|&(place, _)| place == address)
    }
}

impl Unit {
    /// Skips the passes of a waiting loop that was watched before and does the same now. False if it is another one.
    pub(super) fn skip_known_wait(&mut self, end: u64) -> bool {
        let slot = slot_of(self.spc());
        let proof = &self.proofs[slot];
        if proof.spc != self.spc || proof.length == 0 || self.memory.cycle >= end {
            return false;
        }
        self.memory.receive(self.memory.cycle);
        let end = self.memory.arrives_at().map_or(end, |at| end.min(at));
        let (timers, length) = (proof.timers, proof.length);
        let time = self.whole_passes(end, timers, length);
        // Without time for a pass it does not matter what the loop does.
        let is_known = time == 0 || self.proofs[slot].holds(&self.spc, &self.memory);
        if is_known {
            self.memory.cycle += time;
        }
        is_known
    }

    /// The time of all passes that end before `end` and before one of these timers ticks.
    fn whole_passes(&mut self, end: u64, timers: u8, length: u64) -> u64 {
        let now = self.memory.cycle;
        // A read in the very cycle in which a timer ticks already sees that.
        let quiet = end.min(self.memory.next_tick(timers).saturating_sub(1));
        quiet.saturating_sub(now) / length * length
    }

    /// Runs one pass of what may be a waiting loop, and skips those that would do the same.
    #[cold]
    pub(super) fn run_wait(&mut self, end: u64) {
        let slot = slot_of(self.spc());
        let proof = &mut self.proofs[slot];
        if self.memory.cycle >= end || proof.pause > 0 {
            proof.pause = proof.pause.saturating_sub(1);
            return;
        }
        self.memory.receive(self.memory.cycle);
        let end = self.memory.arrives_at().map_or(end, |at| end.min(at));
        let before = (
            self.spc,
            self.memory.shared.dsp_register,
            self.memory.answered,
        );
        let start = self.memory.cycle;
        let mut bus = Watched {
            memory: &mut self.memory,
            proof: self.proofs[slot].begin(&self.spc),
            writes: [(0, 0); MOST_WRITES],
            count: 0,
            timers: 0,
            differs: false,
        };
        let Some(is_whole) = bus.run_pass(&mut self.spc, end) else {
            return;
        };
        let mut writes = bus.writes[..bus.count].iter();
        let stays =
            writes.all(|&(address, value)| bus.memory.shared.ram[usize::from(address)] == value);
        let timers = bus.timers;
        let is_noted = bus.proof.is_some();
        let after = (
            self.spc,
            self.memory.shared.dsp_register,
            self.memory.answered,
        );
        if !is_whole {
            self.proofs[slot].pause = PAUSE;
        }
        if !stays || after != before {
            return;
        }
        let length = self.memory.cycle - start;
        let proof = &mut self.proofs[slot];
        if is_noted && !proof.is_open {
            (proof.timers, proof.length) = (timers, length);
        }
        self.memory.cycle += self.whole_passes(end, timers, length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_ends_where_the_program_halts() {
        // Counts at `$20` and jumps back with the same registers twice. The third time it halts before INC A.
        const PROGRAM: [u8; 13] = [
            0xab, 0x20, 0x78, 0x03, 0x20, 0xf0, 0x04, 0xe4, 0x21, 0x2f, 0xf5, 0xff, 0xbc,
        ];
        let mut unit = Unit::new(false);
        for (address, byte) in (0x400..).zip(PROGRAM) {
            unit.memory.write(address, byte);
        }
        unit.spc().pc = 0x400;
        unit.catch_up(100_000);
        assert!(unit.spc().halted);
        assert_eq!((unit.spc().pc, unit.spc().a), (0x40c, 0));
    }
}
