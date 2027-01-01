//! What the SPC700 sees: 64 KB of memory with the ports, the timers and the DSP inside.
//!
//! Follows ares, `ares/sfc/smp/io.cpp` and `memory.cpp` at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

use super::dsp::fast::MOST;
use super::dsp::fast::reach::{
    self, ECHO, FIRST, HEARD, Near, Pages, TABLE, UNKNOWN, VOICE, place_of,
};
use super::dsp::{Dsp, Ram};
use super::spc::Bus;
use super::timer::Timer;
use super::{boot, calls};
use crate::bits::high_byte;
use crate::state::{Field, State};
use std::collections::VecDeque;

/// The SPC700 runs this many cycles while the DSP makes one sample.
pub const CYCLES_PER_SAMPLE: u64 = 32;

/// What compiled code reaches from its base register, which points at `ram`. The rest is before it,
/// the most used last: there, an instruction can hold the distance.
#[repr(C)]
pub struct Shared {
    /// Where the DSP reads and writes, and where compiled code was made from. The DSP has to catch
    /// up before anybody changes something there, and the code has to be checked again.
    pub pages: Pages,
    /// What the main CPU wrote for the SPC700.
    pub to_spc: [u8; 4],
    pub dsp_register: u8,
    /// `Frame::left` when the next byte of the main CPU arrives. Compiled code that reads a port at
    /// this time or later has to ask for it.
    pub arrival: i32,
    pub frame: Frame,
    pub ram: Ram,
}

/// A byte that the main CPU wrote to a port.
#[derive(Clone, Copy, Default)]
pub struct Entry {
    /// Instructions that begin here or later see it.
    pub cycle: u64,
    pub port: u8,
    pub value: u8,
}

/// The registers while compiled code runs.
#[derive(Default)]
#[repr(C)]
pub struct Frame {
    /// The registers at the last jumps back, by the low bits of the place. They only tell where it is worth to look
    /// closer, so nobody has to clear them.
    pub seen: [u32; 8],
    /// Cycles until `Memory::stop`.
    pub left: i32,
    /// 1: a node may end after that, if it uses no port then. Otherwise 0.
    pub may_be_late: u32,
    pub a: u32,
    pub x: u32,
    pub y: u32,
    pub s: u32,
    /// The flags I and B, in their places. Compiled code never changes them.
    pub kept: u32,
    /// The other flags, and the place. See `recomp::status`.
    pub status: u64,
    /// The addresses of the table that finds compiled code, of the `Memory`, and of the functions in
    /// `calls`.
    pub table: u64,
    pub memory: u64,
    pub read: u64,
    pub write: u64,
    /// The same functions in `calls::kept`, and what the last of these gave.
    pub read_kept: u64,
    pub write_kept: u64,
    pub answer: u32,
}

/// In `Shared::pages`: compiled code was made from bytes in this page.
pub const CODE: u8 = 8;

pub struct Memory {
    pub shared: Box<Shared>,
    pub dsp: Dsp,
    /// Cycles since power on.
    pub cycle: u64,
    /// What the main CPU wrote and the SPC700 has not asked for yet, in order.
    pub log: VecDeque<Entry>,
    /// What the SPC700 wrote for the main CPU.
    pub to_cpu: [u8; 4],
    /// The end of the last instruction that changed `to_cpu`, or cleared bytes that the main CPU had sent.
    pub answered: u64,
    /// When the SPC700 last did that.
    pub cleared: u64,
    /// The samples made so far, left and right in turn.
    pub samples: Vec<i16>,
    /// The DSP makes no samples.
    pub silent: bool,
    /// Uses the plain version of the DSP, right after every instruction.
    pub plain: bool,
    /// When the next sample is due. The DSP may be behind.
    next_sample: u64,
    /// When the running instruction began.
    pub began: u64,
    /// The time to which `Frame::left` counts.
    pub stop: u64,
    /// What the voices reach in these pages.
    near: Near,
    /// The pages of compiled code. Like `Shared::pages`, but it stays when the DSP moves on.
    code: [u8; 256],
    /// A bit for each byte that compiled code was made from. Many programs have their variables in the
    /// same pages.
    code_bytes: Box<[u64; 0x1_0000 / 64]>,
    /// Writes that may have changed compiled code, until somebody looks.
    pub changed: Vec<u16>,
    /// The echo may have written over compiled code, or the boot program came or went.
    pub is_overwritten: bool,
    /// Compiled code can run now.
    pub suits_code: bool,
    timers: [Timer; 3],
    /// The boot program covers the end of memory.
    pub boot_visible: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            shared: Box::new(Shared {
                // Power on is like a register that changed.
                pages: [UNKNOWN; FIRST + 64],
                to_spc: [0; 4],
                dsp_register: 0,
                arrival: i32::MIN,
                frame: calls::frame(),
                ram: [0; 0x1_0000],
            }),
            dsp: Dsp::default(),
            cycle: 0,
            log: VecDeque::with_capacity(256),
            to_cpu: [0; 4],
            answered: 0,
            cleared: 0,
            samples: Vec::with_capacity(4096),
            silent: false,
            plain: false,
            next_sample: CYCLES_PER_SAMPLE,
            began: 0,
            stop: 0,
            near: Near::default(),
            code: [0; 256],
            code_bytes: Box::new([0; 0x1_0000 / 64]),
            changed: Vec::new(),
            is_overwritten: false,
            suits_code: false,
            timers: [Timer::new(7), Timer::new(7), Timer::new(4)],
            boot_visible: true,
        }
    }
}

impl Memory {
    /// Lets the plain DSP make every sample that is due.
    pub fn run_dsp(&mut self) {
        while self.plain && !self.silent && self.cycle >= self.next_sample {
            self.samples.extend(self.dsp.run(&mut self.shared.ram));
            self.next_sample += CYCLES_PER_SAMPLE;
        }
    }

    /// Lets the fast DSP make every sample that is due at `cycle`.
    pub fn run_dsp_until(&mut self, cycle: u64) {
        if self.make_samples(cycle) {
            self.find_reach();
        }
    }

    /// The same for a register that the SPC700 reads or writes now. Often only some voices have to catch up.
    fn make_samples_for(&mut self, value: u8) -> bool {
        let register = self.shared.dsp_register;
        let due = usize::try_from(self.samples_due(self.began)).unwrap_or(usize::MAX);
        if due > MOST {
            return self.make_samples(self.began);
        }
        let Shared { ram, pages, .. } = &mut *self.shared;
        match self.dsp.concerns(register, value) {
            Some(voices) if !self.dsp.is_tangled(ram, pages, due) => {
                self.dsp.run_ahead(ram, due, voices);
                false
            }
            _ => self.make_samples(self.began),
        }
    }

    /// The samples that are due at `cycle` and not made yet.
    const fn samples_due(&self, cycle: u64) -> u64 {
        if self.silent || self.plain || cycle < self.next_sample {
            return 0;
        }
        (cycle - self.next_sample) / CYCLES_PER_SAMPLE + 1
    }

    /// The same, but if it gives true, `find_reach` has to follow.
    fn make_samples(&mut self, cycle: u64) -> bool {
        let mut due = self.samples_due(cycle);
        if due == 0 {
            return false;
        }
        self.next_sample += due * CYCLES_PER_SAMPLE;
        loop {
            // What it reaches is known for so many samples only.
            let count = usize::try_from(due).unwrap_or(MOST).min(MOST);
            let Shared { ram, pages, .. } = &mut *self.shared;
            let is_tangled = self.dsp.is_tangled(ram, pages, count);
            // It was not when some voices went ahead.
            let least = self.dsp.most_ahead().max(1);
            let count = if is_tangled { least } else { count };
            self.dsp.run_many(ram, count, &mut self.samples);
            due -= count as u64;
            if due == 0 {
                return true;
            }
            self.find_reach();
        }
    }

    /// The DSP has to catch up now, or a little later. Never, when nobody listens.
    #[must_use]
    pub const fn dsp_is_due(&self) -> u64 {
        if self.silent {
            return u64::MAX;
        }
        self.next_sample + (MOST as u64 - 10) * CYCLES_PER_SAMPLE
    }

    /// Marks bytes that compiled code was made from.
    pub fn mark_code(&mut self, start: u32, length: usize) {
        for address in start as usize..start as usize + length {
            let page = address >> 8;
            self.code[page] = CODE;
            self.shared.pages[page] |= CODE;
            self.code_bytes[address / 64] |= 1 << (address % 64);
        }
        self.check_code();
    }

    /// No compiled code was made from this byte.
    pub fn unmark_code(&mut self, address: u16) {
        self.code_bytes[usize::from(address / 64)] &= !(1 << (address % 64));
    }

    pub fn forget_code(&mut self) {
        self.code = [0; 256];
        self.code_bytes.fill(0);
        for page in &mut self.shared.pages {
            *page &= !CODE;
        }
        self.check_code();
    }

    /// Compiled code does not look whether the echo is in the direct page or the stack, nor whether
    /// it writes over the code.
    fn check_code(&mut self) {
        let pages = &self.shared.pages;
        let both = ECHO | CODE;
        self.is_overwritten |= reach::any(pages, |page| page & both == both);
        let is_free = (pages[0] | pages[1]) & ECHO == 0 && !self.is_overwritten;
        self.suits_code = is_free;
    }

    fn find_reach(&mut self) {
        self.near.forget();
        let Shared { ram, pages, .. } = &mut *self.shared;
        if self.silent || self.plain {
            pages.fill(0);
        } else {
            self.dsp.reach(ram, pages);
        }
        for (page, code) in pages.iter_mut().zip(&self.code) {
            *page |= code;
        }
        self.check_code();
    }

    /// Writes in a page where the DSP reads or writes, or where compiled code was made from.
    #[cold]
    fn write_in_reach(&mut self, address: u16, value: u8) {
        let place = usize::from(address);
        let page = self.shared.pages[place_of(address)];
        // What only voices read can wait until it changes. The echo may write here before that.
        if page & ECHO == 0 && self.shared.ram[place] == value {
            return;
        }
        let mut touches = page & UNKNOWN;
        if page & (VOICE | TABLE | ECHO | HEARD) != 0 {
            let due = usize::try_from(self.samples_due(self.began)).unwrap_or(MOST);
            let (dsp, ram) = (&self.dsp, &self.shared.ram);
            let is_echo = page & (ECHO | HEARD) != 0;
            if is_echo || self.near.may_have(dsp, ram, address, due) {
                touches |= dsp.touches(ram, address, due, page);
            }
        }
        let matters = touches & ECHO != 0 || touches != 0 && self.shared.ram[place] != value;
        let has_run = matters && touches != TABLE && self.make_samples(self.began);
        let is_new = self.shared.ram[place] != value;
        self.shared.ram[place] = value;
        if is_new && self.code_bytes[place / 64] >> (place % 64) & 1 != 0 {
            self.changed.push(address);
        }
        // Only registers and such writes move the table.
        if has_run || matters && touches & (TABLE | UNKNOWN) != 0 {
            self.find_reach();
        }
    }

    fn write_dsp(&mut self, value: u8) {
        if !self.dsp.changes(self.shared.dsp_register, value) {
            return;
        }
        let has_run = self.make_samples_for(value);
        self.dsp.write(self.shared.dsp_register, value);
        if has_run || self.dsp.reach_depends_on(self.shared.dsp_register) {
            self.find_reach();
        }
    }

    fn read_dsp(&mut self) -> u8 {
        if self.dsp.reports(self.shared.dsp_register) {
            let register = self.shared.dsp_register;
            if self.make_samples_for(self.dsp.read(register)) {
                self.find_reach();
            }
        }
        self.dsp.read(self.shared.dsp_register)
    }

    /// The DSP itself writes the register that `$F3` stands for now.
    pub const fn dsp_reports(&self) -> bool {
        self.dsp.reports(self.shared.dsp_register)
    }

    /// Lets the DSP catch up if it would write its echo over this byte.
    #[cold]
    fn read_echo(&mut self, address: u16) {
        let due = usize::try_from(self.samples_due(self.began)).unwrap_or(MOST);
        if self.dsp.echo_is_at(address, due) {
            self.run_dsp_until(self.began);
        }
    }

    /// The DSP writes its echo in this page.
    pub fn is_echo(&self, address: u16) -> bool {
        self.shared.pages[usize::from(high_byte(address))] & ECHO != 0
    }

    /// Compiled code was made from this byte, or the DSP uses it.
    pub fn is_reached(&self, address: u16) -> bool {
        self.shared.pages[place_of(address)] != 0
    }

    /// This is a register, and writing this value to it changes nothing at all.
    pub fn has_in_register(&self, address: u16, value: u8) -> bool {
        let has_it = match address {
            0xf2 => self.shared.dsp_register == value,
            0xf3..=0xf7 | 0xfa..=0xfc => !self.matters(address, value),
            _ => false,
        };
        has_it && self.shared.ram[usize::from(address)] == value
    }

    /// Writing this value has an effect that is not just a byte in memory.
    pub fn matters(&self, address: u16, value: u8) -> bool {
        match address {
            0xf1 => true,
            0xf3 => self.dsp.changes(self.shared.dsp_register, value),
            0xf4..=0xf7 => self.to_cpu[usize::from(address & 3)] != value,
            0xfa..=0xfc => self.timers[usize::from(address - 0xfa)].target() != value,
            _ => self.is_reached(address),
        }
    }

    /// The first cycle from now on in which one of these timers shows more than 0.
    pub fn next_tick(&mut self, timers: u8) -> u64 {
        let cycle = self.cycle;
        let all = self.timers.iter_mut().enumerate();
        let read = all.filter(|(index, _)| timers >> index & 1 != 0);
        let ticks = read.filter_map(|(_, timer)| timer.next_output(cycle));
        ticks.min().unwrap_or(u64::MAX)
    }

    fn read_register(&mut self, address: u16) -> u8 {
        match address {
            0xf2 => self.shared.dsp_register,
            0xf3 => self.read_dsp(),
            0xf4..=0xf7 => {
                self.receive(self.began);
                self.shared.to_spc[usize::from(address & 3)]
            }
            0xf8 | 0xf9 => self.shared.ram[usize::from(address)],
            0xfd..=0xff => self.timers[usize::from(address - 0xfd)].read(self.cycle),
            // The others can only be written.
            _ => 0,
        }
    }

    fn write_register(&mut self, address: u16, value: u8) {
        match address {
            0xf1 => self.write_control(value),
            0xf2 => self.shared.dsp_register = value,
            0xf3 => self.write_dsp(value),
            0xf4..=0xf7 => self.answer(usize::from(address & 3), value),
            0xfa..=0xfc => self.timers[usize::from(address - 0xfa)].set_target(self.cycle, value),
            // `$F0` is for tests in the factory. The others are plain memory or read only.
            _ => {}
        }
    }

    /// Lets the bytes arrive that an instruction sees when it begins at `cycle`.
    pub fn receive(&mut self, cycle: u64) {
        self.take_arrived(cycle);
        self.plan_arrival();
    }

    /// The same, but while compiled code runs it must not be used: that would miss the next arrival.
    pub fn take_arrived(&mut self, cycle: u64) {
        while let Some(&Entry {
            cycle: at,
            port,
            value,
        }) = self.log.front()
            && at <= cycle
        {
            self.shared.to_spc[usize::from(port & 3)] = value;
            self.log.pop_front();
        }
    }

    /// When the next byte arrives, if anything waits.
    pub fn arrives_at(&self) -> Option<u64> {
        self.log.front().map(|entry| entry.cycle)
    }

    /// Compiled code will run until `stop`.
    pub fn stop_at(&mut self, stop: u64) {
        self.stop = stop;
        self.plan_arrival();
    }

    fn plan_arrival(&mut self) {
        self.shared.arrival = self.arrives_at().map_or(i32::MIN, |at| {
            let left = self.stop.cast_signed().saturating_sub(at.cast_signed());
            i32::try_from(left).unwrap_or(if left < 0 { i32::MIN } else { i32::MAX })
        });
    }

    fn answer(&mut self, port: usize, value: u8) {
        if self.to_cpu[port] != value {
            self.to_cpu[port] = value;
            self.answered = self.cycle;
        }
    }

    fn write_control(&mut self, value: u8) {
        for (index, timer) in self.timers.iter_mut().enumerate() {
            timer.enable(self.cycle, value >> index & 1 != 0);
        }
        self.receive(self.began);
        for pair in 0..2 {
            if value >> pair & 0x10 != 0 {
                let ports = &mut self.shared.to_spc[2 * pair..][..2];
                if *ports != [0; 2] {
                    (self.answered, self.cleared) = (self.cycle, self.began);
                }
                ports.fill(0);
            }
        }
        let is_visible = value & 0x80 != 0;
        self.is_overwritten |= is_visible != self.boot_visible;
        self.boot_visible = is_visible;
        self.check_code();
    }
}

impl Bus for Memory {
    #[inline]
    fn fetch(&mut self, address: u16) -> [u8; 3] {
        let start = usize::from(address);
        let is_plain = address < 0xee || matches!(address, 0x100..0xffbe);
        match self.shared.ram.get(start..start + 3) {
            Some(&[one, two, three]) if is_plain && !self.is_echo(address) => [one, two, three],
            _ => [0, 1, 2].map(|index| self.read(address.wrapping_add(index))),
        }
    }

    #[inline]
    fn read(&mut self, address: u16) -> u8 {
        match address {
            0xf0..=0xff => self.read_register(address),
            boot::START.. if self.boot_visible => boot::PROGRAM[usize::from(address - boot::START)],
            _ => {
                if self.is_echo(address) {
                    self.read_echo(address);
                }
                self.shared.ram[usize::from(address)]
            }
        }
    }

    /// Every write reaches the memory, also under registers and the boot program.
    #[inline]
    fn write(&mut self, address: u16, value: u8) {
        if self.shared.pages[place_of(address)] == 0 {
            self.shared.ram[usize::from(address)] = value;
        } else {
            self.write_in_reach(address, value);
        }
        if matches!(address, 0xf0..=0xff) {
            self.write_register(address, value);
        }
    }

    #[inline]
    fn spend(&mut self, cycles: u8) {
        self.cycle += u64::from(cycles);
    }
}

impl Field for Memory {
    fn transfer(&mut self, state: &mut State) {
        self.run_dsp_until(self.cycle);
        for timer in &mut self.timers {
            timer.catch_up(self.cycle);
        }
        state.all(&mut [
            &mut self.dsp,
            &mut self.cycle,
            &mut self.shared.to_spc,
            &mut self.to_cpu,
            &mut self.answered,
            &mut self.next_sample,
            &mut self.timers,
            &mut self.shared.dsp_register,
            &mut self.boot_visible,
        ]);
        state.bytes(self.shared.ram.as_mut_slice());
        if state.is_loading() {
            self.cleared = 0;
        }
        self.find_reach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIRECTORY: u8 = 0x5d;
    const ECHO_START: u8 = 0x6d;
    const KEY_ON: u8 = 0x4c;
    const KEY_OFF: u8 = 0x5c;
    const NOISE: u8 = 0x3d;
    const ECHO_LENGTH: u8 = 0x7d;
    const CONTROL: u8 = 0x6c;

    struct Random(u32);

    impl Random {
        fn byte(&mut self) -> u8 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.0.to_be_bytes()[0]
        }

        fn choose<T>(&mut self, chance: u8, first: T, second: impl FnOnce(&mut Self) -> T) -> T {
            if self.byte() < chance {
                first
            } else {
                second(self)
            }
        }

        /// An address, mostly close to something that the DSP reads, on both sides of its limits.
        fn address(&mut self, memory: &Memory) -> u16 {
            let voice = self.byte() & 7;
            let read = |register: u8| memory.dsp.read(register);
            let source = u16::from(read(voice << 4 | 4)) << 2;
            let entry = u16::from_be_bytes([read(DIRECTORY), 0]).wrapping_add(source);
            let word = |at: u16| {
                let ram = &memory.shared.ram;
                u16::from_le_bytes([at, at.wrapping_add(1)].map(|at| ram[usize::from(at)]))
            };
            let near = (u16::from(self.byte()) * 3 / 2).wrapping_sub(40);
            match self.byte() % 8 {
                0 => entry.wrapping_add(near % 8),
                1 => word(entry).wrapping_add(near),
                2 => word(entry.wrapping_add(2)).wrapping_add(near),
                // From just before the block that a voice is in to just after the last it can reach.
                3 | 4 => memory.dsp.block_of(voice.into()).wrapping_add(near),
                5 => u16::from_be_bytes([read(ECHO_START), self.byte()]),
                _ => u16::from_be_bytes([self.byte(), self.byte()]),
            }
        }
    }

    /// The value that a register begins with. When there are few writes, the DSP is late by as many
    /// samples as it can be. The voices are then as loud and as fast as possible, so that they get far
    /// and a mistake is heard.
    fn first_value(random: &mut Random, register: u8, writes_often: bool, keys: u8) -> u8 {
        match (register, register & 0x0f) {
            // Neither a reset nor silence, which would hide mistakes.
            (CONTROL, _) => random.byte() & 0x3f,
            (KEY_ON, _) => keys,
            (KEY_OFF | NOISE | ECHO_LENGTH, _) | (_, 5) if !writes_often => 0,
            (_, 3) if !writes_often => 0x3f,
            (_, 7) if !writes_often => 0x7f,
            _ => random.byte(),
        }
    }

    /// What a program writes in one step: perhaps a register, perhaps a byte.
    fn some_writes(random: &mut Random, memory: &Memory, writes_often: bool) -> Vec<(u16, u8)> {
        let mut writes = Vec::new();
        // The DSP is up to date for the second register that a program writes in a row.
        let registers = if random.byte() < 6 {
            random.byte() % 3 + 1
        } else {
            0
        };
        for _ in 0..if writes_often { registers } else { 0 } {
            let usual = random.choose(32, CONTROL, |_| KEY_ON);
            let register = random.choose(128, usual, |random| random.byte() & 0x7f);
            let value = random.byte();
            // Neither a reset nor silence, but the echo may stop writing.
            let value = if register == CONTROL {
                value & 0x3f
            } else {
                value
            };
            writes.extend([(0xf2, register), (0xf3, value)]);
        }
        let address = random.address(memory);
        let is_register = matches!(address, 0xf0..=0xff);
        if !is_register && (writes_often || random.byte() < 4) {
            let old = memory.shared.ram[usize::from(address)];
            writes.push((address, random.choose(64, old, Random::byte)));
        }
        writes
    }

    fn state(memory: &mut Memory) -> Vec<u8> {
        let mut measure = State::measure();
        memory.transfer(&mut measure);
        let mut bytes = vec![0; measure.size()];
        memory.transfer(&mut State::save(&mut bytes));
        bytes
    }

    /// Reads a byte, unless it is a register, then writes, and lets time pass.
    fn advance(
        memory: &mut Memory,
        place: Option<u16>,
        writes: &[(u16, u8)],
        time: u64,
    ) -> Option<u8> {
        memory.began = memory.cycle;
        let place = place.filter(|place| !matches!(place, 0xf0..=0xff));
        let seen = place.map(|place| memory.read(place));
        for &(address, value) in writes {
            memory.write(address, value);
        }
        memory.cycle += time;
        memory.run_dsp();
        if memory.dsp_is_due() <= memory.cycle {
            memory.run_dsp_until(memory.cycle);
        }
        seen
    }

    /// Reads a register that the DSP writes, and may write to it.
    fn report(memory: &mut Memory, register: u8, is_cleared: bool) -> u8 {
        memory.began = memory.cycle;
        let before = memory.read(0xf2);
        memory.write(0xf2, register);
        let seen = memory.read(0xf3);
        if is_cleared {
            memory.write(0xf3, 0);
        }
        memory.write(0xf2, before);
        seen
    }

    fn compare(seed: u32) {
        let mut random = Random(seed);
        let (mut plain, mut fast) = (Memory::default(), Memory::default());
        plain.plain = true;
        for byte in &mut plain.shared.ram {
            // Bit 0 of a block's first byte ends the sample. Few do, so that voices get far.
            let kept = random.choose(16, 0xff, |_| 0xfe);
            *byte = random.byte() & kept;
        }
        fast.shared.ram = plain.shared.ram;
        let writes_often = seed.is_multiple_of(4);
        // Voices that never play still read, and may run ahead of the others.
        let keys = if seed.is_multiple_of(3) { 0x55 } else { 0xff };
        for register in 0..0x80 {
            let value = first_value(&mut random, register, writes_often, keys);
            for memory in [&mut plain, &mut fast] {
                memory.write(0xf2, register);
                memory.write(0xf3, value);
            }
        }
        for step in 0..10_000 {
            let writes = some_writes(&mut random, &fast, writes_often);
            let time = u64::from(random.byte() >> 3) + 1;
            let place = random.address(&fast);
            let place = (random.byte() < 16).then_some(place);
            let [seen, expected] =
                [&mut fast, &mut plain].map(|memory| advance(memory, place, &writes, time));
            assert!(seen == expected, "read {place:04x?}, seed {seed}");
            let register = random.byte();
            let register = random.choose(64, 0x7c, |_| register & 0x71 | 8);
            let is_cleared = random.byte() < 64;
            let [seen, expected] =
                [&mut fast, &mut plain].map(|memory| report(memory, register, is_cleared));
            assert!(seen == expected, "register {register:02x}, seed {seed}");
            if step % 100 == 0 {
                let [plain, fast] = [&mut plain, &mut fast].map(state);
                assert!(plain == fast, "state, seed {seed}, step {step}");
            }
        }
        fast.run_dsp_until(fast.cycle);
        assert!(plain.samples == fast.samples, "sound, seed {seed}");
        assert!(plain.shared.ram == fast.shared.ram, "memory, seed {seed}");
        let registers =
            |memory: &Memory| -> Vec<u8> { (0..0x80).map(|at| memory.dsp.read(at)).collect() };
        assert_eq!(registers(&plain), registers(&fast), "seed {seed}");
        assert!(plain.samples.iter().any(|&sample| sample != 0));
    }

    #[test]
    fn it_does_not_matter_that_the_dsp_is_late_whatever_is_written() {
        for seed in 1..=40 {
            compare(seed);
        }
    }

    #[test]
    fn a_register_can_change_long_after_the_last_sample() {
        let (mut plain, mut fast) = (Memory::default(), Memory::default());
        plain.plain = true;
        for memory in [&mut plain, &mut fast] {
            // One block that goes on for ever.
            memory.shared.ram[0x100..0x109].fill(0x73);
            memory.shared.ram[0x200..0x204].copy_from_slice(&[0, 1, 0, 1]);
            let first = [
                (CONTROL, 0x20),
                (DIRECTORY, 2),
                (0x0c, 0x7f),
                (3, 0x10),
                (7, 0x7f),
                (KEY_ON, 1),
            ];
            for (register, value) in first {
                memory.write(0xf2, register);
                memory.write(0xf3, value);
            }
            for volume in 1..100 {
                memory.cycle += u64::from(volume) * 7 * CYCLES_PER_SAMPLE;
                memory.run_dsp();
                memory.began = memory.cycle;
                memory.write(0xf2, 0);
                memory.write(0xf3, volume);
            }
            memory.run_dsp_until(memory.cycle);
        }
        assert!(plain.samples == fast.samples);
        assert!(plain.samples.iter().any(|&sample| sample != 0));
    }

    /// It reads all the same, from the sample on in which it gets a pitch.
    #[test]
    fn a_silent_voice_meets_the_echo() {
        let mut random = Random(1);
        let (mut plain, mut fast) = (Memory::default(), Memory::default());
        plain.plain = true;
        plain.shared.ram.fill_with(|| random.byte() & 0xfe);
        fast.shared.ram = plain.shared.ram;
        let write = |memory: &mut Memory, register, value| {
            memory.write(0xf2, register);
            memory.write(0xf3, value);
        };
        let as_fast_as_possible = [(CONTROL, 0), (DIRECTORY, 0x90), (2, 0xff), (3, 0x3f)];
        // Another voice plays, so that there is something to hear in the echo. It ends when it comes to
        // the wrong byte there, and begins again.
        let other = [
            (0x10, 0x7f),
            (0x11, 0x7f),
            (0x13, 0x3f),
            (0x14, 1),
            (0x17, 0x7f),
        ];
        let echo = [(ECHO_START, 3), (ECHO_LENGTH, 1), (0x4d, 2), (KEY_ON, 2)];
        let registers = as_fast_as_possible.into_iter().chain(other).chain(echo);
        for (register, value) in registers {
            write(&mut plain, register, value);
            write(&mut fast, register, value);
        }
        for round in 0..5_000 {
            let late = u64::from(random.byte() % 100) * CYCLES_PER_SAMPLE;
            let start = [0x9000, 0x9001].map(|at| fast.shared.ram[at]);
            let block = fast.dsp.block_of(0);
            let block = random.choose(96, u16::from_le_bytes(start), |_| block);
            let near = block.wrapping_add((random.byte() % 20).into());
            let keys = random.byte();
            let value = random.byte() & 0xfe;
            // The second write in a row finds the DSP up to date.
            let control = (random.byte() < 64).then(|| random.byte() & 0x20);
            let pitch = [2, 3].map(|register| (register, random.choose(200, 0, Random::byte)));
            let pitch = if random.byte() < 64 { &pitch[..] } else { &[] };
            let place = 0x300 + u16::from_be_bytes([random.byte() & 7, random.byte()]);
            let [seen, expected] = [&mut fast, &mut plain].map(|memory| {
                memory.began = memory.cycle;
                if let Some(control) = control {
                    write(memory, KEY_OFF, keys >> 1 & 1);
                    write(memory, KEY_ON, 2 | keys & 1);
                    write(memory, CONTROL, control ^ 0x20);
                    write(memory, CONTROL, control);
                }
                for &(register, value) in pitch {
                    write(memory, register, value);
                }
                memory.cycle += late;
                memory.run_dsp();
                memory.began = memory.cycle;
                if !matches!(near, 0xf0..=0xff) {
                    memory.write(near, value);
                }
                (memory.read(place), memory.read(place ^ 0x80))
            });
            assert!(seen == expected, "{place:04x}, round {round}");
            assert!(state(&mut plain) == state(&mut fast), "round {round}");
        }
    }

    /// The voice still plays something else when the byte is written, as far as the late DSP knows.
    #[test]
    fn a_write_to_a_source_that_begins_comes_neither_early_nor_late() {
        let mut random = Random(1);
        let (mut plain, mut fast) = (Memory::default(), Memory::default());
        plain.plain = true;
        // Where it starts and where it loops.
        let table = [0x00, 0x03, 0x00, 0x08];
        for memory in [&mut plain, &mut fast] {
            memory.shared.ram[0x200..0x204].copy_from_slice(&table);
            // As loud and as fast as possible, and without an echo.
            let loud = [(0x00, 0x7f), (0x07, 0x7f), (0x0c, 0x7f)];
            for (register, value) in
                loud.into_iter()
                    .chain([(3, 0x3f), (CONTROL, 0x20), (DIRECTORY, 2)])
            {
                memory.write(0xf2, register);
                memory.write(0xf3, value);
            }
        }
        for round in 0..2_000 {
            let late = u64::from(random.byte() % 24) * CYCLES_PER_SAMPLE;
            // Or where it still reads until then.
            let old = fast.dsp.block_of(0);
            let start = random.choose(128, old, |_| 0x0300);
            let address = start.wrapping_add((random.byte() % 27).into());
            let most = if start == old { 4 } else { 24 };
            let late = late.min(most * CYCLES_PER_SAMPLE);
            let value = random.byte() & 0xfe;
            for memory in [&mut plain, &mut fast] {
                memory.began = memory.cycle;
                memory.write(0xf2, KEY_ON);
                memory.write(0xf3, 0);
                memory.write(0xf3, 1);
                memory.cycle += late;
                memory.run_dsp();
                memory.began = memory.cycle;
                memory.write(address, value);
                memory.cycle += 64 * CYCLES_PER_SAMPLE;
                memory.run_dsp();
            }
            fast.run_dsp_until(fast.cycle);
            assert!(plain.samples == fast.samples, "sound, round {round}");
        }
        assert!(plain.samples.iter().any(|&sample| sample != 0));
    }
}
