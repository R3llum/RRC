//! The SPC700 and the DSP, with everything that they work on.
//!
//! What the CPU wrote waits in a log until the SPC700 reaches its time.

use super::decode::{self, Op, flag};
use super::memory::{Entry, Memory};
use super::recomp::{Recompiler, Stop};
use super::spc::{Spc, step};
use super::waiting::{Proof, Seen};
use super::{Order, Speed, boot};
use crate::lend::Worker;
use crate::recomp::key::Key;
use crate::state::{Field, State};

/// The most writes that can come in one cycle: DMA needs 8 clocks for each, a cycle lasts 21.
const WAITING: usize = 4;

/// No frame has fewer cycles. When a game changes the height of the picture, 15 lines of 65 cycles are missing.
const SHORTEST_FRAME: u64 = 15_900;

/// Cycles that the DSP may lag behind the time when it is due.
const DSP_MARGIN: u64 = 128;

pub struct Unit {
    pub(super) spc: Spc,
    /// The registers are still where compiled code left them, and `spc` is old. That code often goes on from there.
    in_frame: bool,
    pub memory: Memory,
    /// The cycle of an answer that the main CPU cannot see yet, and the ports before it.
    early: Option<(u64, [u8; 4])>,
    speed: Speed,
    /// Until this cycle, compiled code may end late. At the end of a frame all has to be exact, because the state of
    /// the machine may be saved then.
    late_until: u64,
    /// The same for the next frame.
    next_late_until: u64,
    seen: Seen,
    pub(super) proofs: [Proof; 8],
    /// `None`: everything runs in the interpreter.
    pub code: Option<Recompiler>,
    /// Instructions that the interpreter ran.
    pub interpreted: u64,
}

impl Worker for Unit {
    type Log = Vec<Order>;

    fn work(&mut self, log: &mut Vec<Order>) {
        // Whenever the thread gets the unit there are orders.
        if let Some(code) = &self.code {
            code.look_again();
        }
        for order in log.drain(..) {
            match order {
                Order::Write { clock, port, value } => self.write_port(clock, port, value),
                Order::CatchUp(clock) => self.catch_up(clock),
                Order::StartFrame => self.start_frame(),
                Order::FinishFrame(clock) => self.finish_frame(clock),
            }
        }
    }
}

impl Unit {
    #[must_use]
    pub fn new(pal: bool) -> Self {
        Self {
            spc: Spc {
                pc: boot::START,
                s: 0xef,
                p: decode::flag::Z,
                ..Spc::default()
            },
            in_frame: false,
            memory: Memory::default(),
            early: None,
            speed: Speed::new(pal),
            late_until: 0,
            next_late_until: 0,
            seen: Seen::default(),
            proofs: [Proof::default(); 8],
            code: None,
            interpreted: 0,
        }
    }

    pub fn spc(&mut self) -> &mut Spc {
        if std::mem::take(&mut self.in_frame) {
            self.spc.leave(&self.memory.shared.frame);
        }
        &mut self.spc
    }

    /// The console was reset, and its memory with it.
    pub fn reset_code(&mut self) {
        if let Some(code) = &mut self.code {
            code.forget(&mut self.memory);
        }
    }

    /// Notes a write of the main CPU at `clock`, in real time. It arrives in the next cycle: some
    /// programs answer the CPU before they read the byte, and Terranigma's CPU is fast enough to
    /// replace that byte in the same cycle.
    pub fn write_port(&mut self, clock: u64, port: u8, value: u8) {
        let cycle = self.speed.cycle_at(clock) + 1;
        // The SPC700 only goes ahead of the main CPU while that sends the same again. If it has cleared the port
        // since then, this comes too late.
        if cycle > self.memory.cleared {
            self.memory.log.push_back(Entry {
                cycle,
                port: port & 3,
                value,
            });
        }
    }

    /// What the main CPU reads at `clock`.
    pub fn read_port(&mut self, clock: u64, port: u8) -> u8 {
        let port = usize::from(port & 3);
        self.catch_up(clock);
        self.early.map_or(self.memory.to_cpu, |(_, before)| before)[port]
    }

    /// Runs every instruction that begins before `clock`. What the main CPU wrote arrives between
    /// two instructions, so the result does not depend on how often this is called.
    pub fn catch_up(&mut self, clock: u64) {
        let is_ahead = |(cycle, _)| self.speed.cycle_at(clock) <= cycle;
        if !self.early.is_some_and(is_ahead) {
            self.run(clock, false);
        }
    }

    /// Runs up to `clock` and makes all samples until then.
    pub fn finish_frame(&mut self, clock: u64) {
        self.catch_up(clock);
        self.memory.run_dsp_until(self.memory.cycle);
        self.late_until = 0;
        self.next_late_until = self.speed.cycle_at(clock) + SHORTEST_FRAME;
    }

    /// Nobody looks at the state until the end of the next frame.
    pub const fn start_frame(&mut self) {
        self.late_until = self.next_late_until;
    }

    /// As `catch_up`, but stops after an instruction that changes a port, and gives the cycle in which
    /// it began. The main CPU must not write before it has seen that.
    pub fn run_until_answer(&mut self, clock: u64) -> Option<u64> {
        self.run(clock, true);
        self.early.map(|(cycle, _)| cycle)
    }

    /// The SPC700 has changed a port at `clock` or later.
    #[must_use]
    pub const fn answered_since(&self, clock: u64) -> bool {
        self.memory.answered > self.speed.cycle_at(clock)
    }

    fn run(&mut self, clock: u64, until_answer: bool) {
        self.early = None;
        let end = self.speed.cycle_at(clock);
        self.run_to(end, until_answer);
        let now = self.early.map_or(end, |(began, _)| began);
        // Compiled code asks for the next arrival when it starts.
        self.memory.take_arrived(now);
    }

    fn run_to(&mut self, end: u64, until_answer: bool) {
        let before = self.memory.to_cpu;
        while self.memory.cycle < end {
            // Compiled code leaves that to the interpreter.
            if !self.in_frame && self.spc.halted {
                self.memory.cycle = end;
                self.memory.run_dsp();
                return;
            }
            if self.memory.dsp_is_due() <= self.memory.cycle {
                self.memory.run_dsp_until(self.memory.cycle);
            }
            self.memory.began = self.memory.cycle;
            if self.advance(end) && !self.skip_known_wait(end) {
                self.run_wait(end);
            }
            let begin = self.memory.began;
            if until_answer && self.memory.answered > begin {
                self.early = Some((begin, before));
                return;
            }
        }
    }

    /// Runs a piece of compiled code or one instruction. True after a jump back with the same registers as the last
    /// time, which may be the next pass of a waiting loop.
    fn advance(&mut self, end: u64) -> bool {
        if !self.memory.changed.is_empty() || self.memory.is_overwritten {
            self.check_code();
        }
        let why = self.run_compiled(end);
        match why {
            Some(Stop::Back | Stop::Missing) => {
                self.arrive();
                return why == Some(Stop::Back);
            }
            // The interpreter goes on from here, and the next pass may stop here again.
            Some(Stop::Time) => {
                self.arrive();
                if self.memory.cycle >= end {
                    return false;
                }
            }
            Some(Stop::Cannot) if self.memory.cycle >= end => return false,
            Some(Stop::Cannot) | None => {}
        }
        self.spc();
        let place = self.spc.pc;
        self.memory.began = self.memory.cycle;
        let instr = step(&mut self.spc, &mut self.memory);
        self.interpreted += 1;
        self.memory.run_dsp();
        let is_back = self.spc.pc <= place;
        if is_back || why == Some(Stop::Cannot) || matches!(instr.op, Op::Jump(_)) {
            self.arrive();
        }
        is_back && !self.memory.plain && self.seen.again(&self.spc)
    }

    /// Something was written where compiled code came from.
    #[cold]
    fn check_code(&mut self) {
        if std::mem::take(&mut self.memory.is_overwritten) {
            self.reset_code();
        }
        while let Some(address) = self.memory.changed.pop() {
            if let Some(code) = &mut self.code {
                code.change(address, &mut self.memory);
            }
        }
    }

    fn key(&self) -> Key {
        if self.in_frame {
            self.memory.shared.frame.stopped().0
        } else {
            Key::of_sound(self.spc.pc, self.spc.p & flag::P != 0)
        }
    }

    /// Runs compiled code from here on, if there is any. Gives the reason why it stopped.
    #[inline]
    fn run_compiled(&mut self, end: u64) -> Option<Stop> {
        let code = self.code.as_ref().filter(|_| self.memory.suits_code)?;
        let address = code.find(self.key())?;
        // The DSP may lag a little more, so that this rarely stops in the middle of a node.
        let memory = &mut self.memory;
        memory.stop_at(end.min(memory.dsp_is_due().saturating_add(DSP_MARGIN)));
        let left = memory.stop.saturating_sub(memory.cycle);
        let frame = &mut memory.shared.frame;
        if !self.in_frame {
            self.spc.enter(frame);
        }
        frame.left = i32::try_from(left).unwrap_or(i32::MAX);
        frame.may_be_late = (end < self.late_until).into();
        code.run(memory, address);
        self.in_frame = true;
        let frame = &memory.shared.frame;
        memory.cycle = memory.stop.wrapping_add_signed(-i64::from(frame.left));
        Some(frame.stopped().1)
    }

    /// The SPC700 jumped to a place. Finds the compiled code for it.
    fn arrive(&mut self) {
        let key = self.key();
        if let Some(code) = &mut self.code
            && self.memory.suits_code
            && code.find(key).is_none()
        {
            code.arrive(key, &mut self.memory);
        }
    }
}

impl Field for Entry {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.cycle, &mut self.port, &mut self.value]);
    }
}

/// After `catch_up`, which the machine calls first, only writes of the last cycle still wait.
impl Field for Unit {
    fn transfer(&mut self, state: &mut State) {
        let mut waiting = [Entry::default(); WAITING];
        for (place, entry) in waiting.iter_mut().zip(&self.memory.log) {
            *place = *entry;
        }
        self.spc();
        state.all(&mut [&mut self.spc, &mut self.memory, &mut waiting]);
        self.seen = Seen::default();
        if state.is_loading() {
            (self.late_until, self.next_late_until) = (0, 0);
            self.reset_code();
        }
        let log = &mut self.memory.log;
        log.clear();
        log.extend(waiting.iter().filter(|entry| entry.cycle != 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apu::recomp;
    use crate::apu::spc::Bus;
    use crate::apu::waiting::slot_of;
    use crate::parallel;
    use crate::recomp::backend::Backend;

    /// Clocks in one cycle, rounded up.
    const CYCLE: u64 = 21;

    #[test]
    fn it_does_not_matter_how_often_the_sound_unit_catches_up() {
        let (mut often, mut once) = (Unit::new(false), Unit::new(false));
        let mut random = 1u32;
        for step in 1..200_000u64 {
            let clock = step * 7;
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if random >> 24 == 0 {
                let [value, port, ..] = random.to_le_bytes();
                often.write_port(clock, port, value);
                once.write_port(clock, port, value);
            }
            often.catch_up(clock);
        }
        once.catch_up(199_999 * 7);
        assert_eq!(often.spc(), once.spc());
        assert_eq!(often.memory.cycle, once.memory.cycle);
        assert_eq!(often.memory.to_cpu, once.memory.to_cpu);
        assert_eq!(often.memory.shared.ram, once.memory.shared.ram);
    }

    #[test]
    fn a_write_does_not_reach_an_instruction_that_begins_in_the_same_cycle() {
        let mut apu = Unit::new(false);
        apu.write_port(100 * CYCLE, 0, 1);
        let written = apu.speed.cycle_at(100 * CYCLE);
        apu.run_to(written, false);
        assert_eq!(apu.memory.arrives_at(), Some(written + 1));
    }

    /// Bytes that mean nothing, with fewer instructions that end everything.
    fn noise(random: &mut u32) -> u8 {
        *random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [byte, other, ..] = random.to_be_bytes();
        if matches!(byte, 0xef | 0xff) {
            other
        } else {
            byte
        }
    }

    fn state(apu: &mut Unit) -> Vec<u8> {
        let mut measure = State::measure();
        apu.transfer(&mut measure);
        let mut bytes = vec![0; measure.size()];
        apu.transfer(&mut State::save(&mut bytes));
        bytes
    }

    /// Puts the program back that the last round wrote over, and the echo away from it.
    fn repair(apu: &mut Unit, program: &[u8]) {
        for (address, &byte) in (0x400..0x800).zip(&program[0x400..]) {
            if apu.memory.shared.ram[usize::from(address)] != byte {
                apu.memory.write(address, byte);
                apu.check_code();
            }
        }
        apu.memory.write(0xf2, 0x6d);
        apu.memory.write(0xf3, 0x90);
    }

    /// Compiles what is missing so far.
    fn learn(apu: &mut Unit, backend: &Backend) {
        let code = apu.code.as_mut().unwrap();
        let misses = code.take_misses().into_iter();
        let pieces: Vec<_> = misses
            .map(|miss| recomp::translate(backend, miss))
            .collect();
        code.add(&pieces).unwrap();
    }

    /// Near the beginning of one of three pages.
    fn some_registers(random: &mut u32, round: u8) -> Spc {
        Spc {
            pc: u16::from_be_bytes([4 + round % 3, noise(random) & 0x07]),
            a: noise(random),
            x: noise(random),
            y: noise(random),
            s: noise(random),
            p: noise(random),
            halted: false,
        }
    }

    /// Gives how many instructions the interpreter ran in the plain unit, and in the fast one.
    fn compare(backend: &Backend, seed: u32) -> [u64; 2] {
        let mut random = seed;
        let (mut plain, mut fast) = (Unit::new(false), Unit::new(false));
        plain.memory.plain = true;
        // Nobody listens while the core explores a game.
        let silent = seed.is_multiple_of(4);
        (plain.memory.silent, fast.memory.silent) = (silent, silent);
        fast.code = Some(Recompiler::new(backend).unwrap());
        let mut program = vec![0; 0x1_0000];
        program.fill_with(|| noise(&mut random));
        for apu in [&mut plain, &mut fast] {
            apu.memory.shared.ram.copy_from_slice(&program);
            // The boot program goes away.
            apu.memory.write(0xf1, 0);
        }
        for round in 0..=250 {
            let registers = some_registers(&mut random, round);
            let end = plain.memory.cycle + 50 + u64::from(noise(&mut random));
            let port = noise(&mut random);
            let mut at = plain.memory.cycle;
            let arrivals = [(); 6].map(|()| {
                at += u64::from(noise(&mut random) % 64);
                Entry {
                    cycle: at,
                    port: noise(&mut random) & 3,
                    value: noise(&mut random),
                }
            });
            for apu in [&mut plain, &mut fast] {
                repair(apu, &program);
                *apu.spc() = registers;
                apu.arrive();
                apu.memory.shared.to_spc[usize::from(port & 3)] = port;
                apu.memory.log.clear();
                apu.memory.log.extend(arrivals);
                apu.run_to(end, false);
                apu.memory.receive(end);
            }
            let place = format!("seed {seed}, round {round}, from {registers:x?}");
            assert_eq!(plain.spc(), fast.spc(), "{place}");
            assert!(state(&mut plain) == state(&mut fast), "{place}");
            assert_eq!(plain.memory.samples, fast.memory.samples, "{place}");
            learn(&mut fast, backend);
        }
        [plain.interpreted, fast.interpreted]
    }

    #[test]
    fn compiled_code_does_the_same_as_the_interpreter_whatever_the_program() {
        let backend = Backend::new().unwrap();
        let seeds: Vec<u32> = (1..=40).collect();
        let counts = parallel::map(&seeds, |&seed| compare(&backend, seed));
        let [all, left] = [0, 1].map(|which| counts.iter().map(|count| count[which]).sum::<u64>());
        assert!(left < all / 2, "{left} of {all} ran in the interpreter");
    }

    /// Bytes of which many are ports, or upper halves of addresses in the first pages.
    fn bytes_with_ports(random: &mut u32) -> Vec<u8> {
        let byte = |_| match noise(random) {
            byte @ 0..48 => 0xf0 | byte & 7,
            byte @ 48..64 => byte & 1,
            _ => noise(random),
        };
        (0..0x1_0000).map(byte).collect()
    }

    /// The same with a program at `$0400` that uses pointers, and changes them and the addresses in its instructions.
    /// Some of these lead to the ports.
    fn pointers_to_ports(random: &mut u32) -> Vec<u8> {
        let mut bytes = bytes_with_ports(random);
        let mut at = 0x400;
        while at < 0x4e0 {
            let pointer = 0x20 | noise(random) & 2;
            let page = [0, 0, 0xff, 0xff, 1, 9][usize::from(noise(random)) % 6];
            let near = 0xe8 | noise(random);
            let [low, high] = u16::try_from(at).unwrap().to_le_bytes();
            let instrs: &[u8] = match noise(random) % 18 {
                0 | 1 => &[0xf7, pointer],
                2 | 3 => &[0xd7, pointer],
                4 | 5 => &[0x8f, page, pointer + 1, 0x8f, near, pointer],
                6 => &[0x8d, near],
                7 => &[0x8d, near & 0x0f],
                8 => &[0xab, pointer + 1],
                // These write the upper half of the address in the next one.
                9 => &[0xac, low + 5, high, 0xd6, near, page],
                10 => &[0xe8, page, 0xc5, low + 7, high, 0xf6, near, 9],
                // It does so through the pointer, and puts the first one back.
                11 => &[
                    0x8f,
                    4,
                    pointer + 1,
                    0x8f,
                    low + 14,
                    pointer,
                    0x8d,
                    0,
                    0xe8,
                    page,
                    0xd7,
                    pointer,
                    0xd6,
                    near,
                    9,
                    0xe8,
                    9,
                    0xc5,
                    low + 14,
                    high,
                ],
                12 => &[0xe4, 0xf4],
                13 => &[0x8f, near & 0x30, 0xf1],
                14 => &[0xcd, pointer + 1, 0xc6],
                // Jumps to the next one, where the interpreter looks for compiled code.
                15 | 16 => &[0x5f, low + 3, high],
                _ => &[0xfc],
            };
            bytes[at..at + instrs.len()].copy_from_slice(instrs);
            at += instrs.len();
        }
        bytes[at..at + 3].copy_from_slice(&[0x5f, 0x00, 0x04]);
        bytes
    }

    /// Random programs that use the ports often, and bytes that come when nobody has said so before.
    fn compare_late(backend: &Backend, seed: u32) -> u32 {
        let mut random = seed;
        let (mut plain, mut fast) = (Unit::new(false), Unit::new(false));
        plain.memory.plain = true;
        fast.code = Some(Recompiler::new(backend).unwrap());
        let has_pointers = !seed.is_multiple_of(3);
        let program = if has_pointers {
            pointers_to_ports(&mut random)
        } else {
            bytes_with_ports(&mut random)
        };
        for apu in [&mut plain, &mut fast] {
            apu.memory.shared.ram.copy_from_slice(&program);
            apu.memory.write(0xf1, 0);
        }
        let mut late = 0;
        for round in 0..=250 {
            let mut registers = some_registers(&mut random, round);
            if has_pointers {
                registers.pc = 0x400;
            }
            let start = plain.memory.cycle;
            for apu in [&mut plain, &mut fast] {
                repair(apu, &program);
                // Compiled code waits while the boot program is there.
                apu.memory.write(0xf1, 0);
                *apu.spc() = registers;
                apu.arrive();
                apu.memory.log.clear();
                apu.late_until = start + 700;
            }
            let place = format!("seed {seed}, round {round}, from {registers:x?}");
            for step in 1..=10 {
                let end = start + 100 * step - u64::from(noise(&mut random) % 90);
                let end = if step == 10 { start + 1000 } else { end };
                let entry = Entry {
                    cycle: end + 1,
                    port: noise(&mut random) & 3,
                    value: noise(&mut random),
                };
                for apu in [&mut plain, &mut fast] {
                    apu.run_to(end, false);
                    apu.memory.receive(end);
                    apu.memory.log.push_back(entry);
                }
                late += u32::from(fast.memory.cycle > plain.memory.cycle);
                assert_eq!(plain.memory.to_cpu, fast.memory.to_cpu, "{place}");
                assert_eq!(plain.memory.answered, fast.memory.answered, "{place}");
            }
            assert_eq!(plain.spc(), fast.spc(), "{place}");
            assert!(state(&mut plain) == state(&mut fast), "{place}");
            assert_eq!(plain.memory.samples, fast.memory.samples, "{place}");
            learn(&mut fast, backend);
        }
        late
    }

    #[test]
    fn what_ends_late_uses_no_port() {
        let backend = Backend::new().unwrap();
        let seeds: Vec<u32> = (1..=90).collect();
        let late = parallel::map(&seeds, |&seed| compare_late(&backend, seed));
        let late: u32 = late.into_iter().sum();
        assert!(late > 1000, "only {late}");
    }

    /// The program notes what it reads from two ports, clears them and starts again.
    #[test]
    fn a_byte_arrives_at_the_same_instruction_in_compiled_code() {
        const PROGRAM: [u8; 17] = [
            0xe4, 0xf4, 0xd5, 0x00, 0x03, 0x3d, 0xe4, 0xf5, 0xd5, 0x00, 0x03, 0x3d, 0x8f, 0x10,
            0xf1, 0x2f, 0xef,
        ];
        let backend = Backend::new().unwrap();
        let (mut plain, mut fast) = (Unit::new(false), Unit::new(false));
        plain.memory.plain = true;
        fast.code = Some(Recompiler::new(&backend).unwrap());
        for apu in [&mut plain, &mut fast] {
            apu.memory.write(0xf1, 0);
            for (address, byte) in (0x400..).zip(PROGRAM) {
                apu.memory.write(address, byte);
            }
            apu.spc().pc = 0x400;
        }
        let (mut random, mut clock) = (1, 1000);
        for round in 0..5000 {
            for _ in 0..noise(&mut random) % 8 {
                for _ in 0..8 {
                    clock += u64::from(noise(&mut random));
                    plain.catch_up(clock);
                }
                let (port, value) = (noise(&mut random) & 1, noise(&mut random));
                plain.write_port(clock, port, value);
                fast.write_port(clock, port, value);
            }
            plain.catch_up(clock);
            fast.catch_up(clock);
            assert_eq!(plain.spc(), fast.spc(), "round {round}");
            assert!(state(&mut plain) == state(&mut fast), "round {round}");
            learn(&mut fast, &backend);
        }
        let [left, all] = [&fast, &plain].map(|apu| apu.interpreted);
        assert!(left < all / 4, "{left} of {all} ran in the interpreter");
    }

    /// Sends a program the way games do: to `$FFC0`, where only RAM gets it, and to `$0400`. That one looks at
    /// `$FFC0` with and without the boot program, calls what is in RAM there, and starts the boot program again.
    #[test]
    fn the_boot_program_is_compiled_and_hides_the_ram_below_it() {
        const HIDDEN: [u8; 4] = [0xac, 0x10, 0x03, 0x6f];
        const PROGRAM: [u8; 24] = [
            0xe5, 0xc0, 0xff, 0xc5, 0x00, 0x03, 0x8f, 0x00, 0xf1, 0xe5, 0xc0, 0xff, 0xc5, 0x01,
            0x03, 0x3f, 0xc0, 0xff, 0x8f, 0x80, 0xf1, 0x5f, 0xc0, 0xff,
        ];
        let backend = Backend::new().unwrap();
        let (mut plain, mut fast) = (Unit::new(false), Unit::new(false));
        plain.memory.plain = true;
        fast.code = Some(Recompiler::new(&backend).unwrap());
        let mut clock = 0;
        let mut send = |ports: &[(u8, u8)], answer: u8| {
            for &(port, value) in ports {
                plain.write_port(clock, port, value);
                fast.write_port(clock, port, value);
            }
            while plain.read_port(clock, 0) != answer {
                clock += 997;
                assert_eq!(fast.read_port(clock, 0), plain.read_port(clock, 0));
            }
            assert_eq!(plain.spc(), fast.spc());
            assert!(state(&mut plain) == state(&mut fast), "at {clock}");
            learn(&mut fast, &backend);
        };
        for _ in 0..30 {
            send(&[], 0xaa);
            let mut count = 0xcc;
            for (address, bytes) in [(0xffc0_u16, &HIDDEN[..]), (0x400, &PROGRAM)] {
                let [low, high] = address.to_le_bytes();
                send(&[(1, 1), (2, low), (3, high), (0, count)], count);
                for (index, &byte) in (0..).zip(bytes) {
                    send(&[(1, byte), (0, index)], index);
                    count = index + 2;
                }
            }
            send(&[(1, 0), (2, 0), (3, 4), (0, count)], count);
        }
        send(&[], 0xaa);
        let ram = &fast.memory.shared.ram;
        assert_eq!(ram[0x300..0x302], [boot::PROGRAM[0], HIDDEN[0]]);
        assert_eq!(ram[0x310], 30);
        let [left, all] = [&fast, &plain].map(|apu| apu.interpreted);
        assert!(left < all / 4, "{left} of {all} ran in the interpreter");
    }

    /// It takes an address from a table, writes it into an instruction, and fills four pages from there.
    #[test]
    fn code_that_changes_its_own_addresses_is_compiled_once() {
        const PROGRAM: [u8; 42] = [
            0xf6, 0x00, 0x05, 0xc5, 0x16, 0x04, 0xf6, 0x01, 0x05, 0xc5, 0x17, 0x04, 0x6d, 0x8d,
            0x00, 0xcd, 0x04, 0x84, 0x20, 0x84, 0x21, 0xd6, 0x00, 0x00, 0xfc, 0xd0, 0xf8, 0xac,
            0x17, 0x04, 0xab, 0x20, 0x1d, 0xd0, 0xf0, 0xee, 0xfc, 0xfc, 0xfc, 0x5f, 0x00, 0x04,
        ];
        let backend = Backend::new().unwrap();
        let (mut plain, mut fast) = (Unit::new(false), Unit::new(false));
        plain.memory.plain = true;
        fast.code = Some(Recompiler::new(&backend).unwrap());
        for apu in [&mut plain, &mut fast] {
            for (address, byte) in (0x400..).zip(PROGRAM) {
                apu.memory.write(address, byte);
            }
            let mut random = 1;
            for address in 0x500..0x604 {
                // Not into itself, nor into the table.
                let byte = noise(&mut random) & 0x7f | 8;
                apu.memory.write(address, byte);
            }
            apu.spc().pc = 0x400;
        }
        for round in 1..3000 {
            for apu in [&mut plain, &mut fast] {
                // Compiled code waits until the boot program is gone.
                if round == 10 {
                    apu.memory.write(0xf1, 0);
                }
                apu.catch_up(round * 5000);
            }
            assert_eq!(plain.spc(), fast.spc(), "round {round}");
            assert!(state(&mut plain) == state(&mut fast), "round {round}");
            learn(&mut fast, &backend);
        }
        let [left, all] = [&fast, &plain].map(|apu| apu.interpreted);
        assert!(left < all / 20, "{left} of {all} ran in the interpreter");
    }

    /// It waits for a timer and a port, and calls a routine meanwhile that changes in every 16th pass that does
    /// something.
    #[test]
    fn a_waiting_loop_is_known_again_only_while_it_does_the_same() {
        const LOOP: [u8; 23] = [
            0x3f, 0x20, 0x04, 0xe4, 0xfd, 0xd0, 0x09, 0xe4, 0x20, 0x64, 0xf4, 0xf0, 0xf3, 0xfa,
            0xf4, 0x20, 0xab, 0x21, 0x3f, 0x28, 0x04, 0x2f, 0xe9,
        ];
        // A number, which goes to $25.
        const ROUTINE: [u8; 5] = [0xe8, 0x00, 0xc4, 0x25, 0x6f];
        // Changes that number.
        const CHANGE: [u8; 10] = [0xe4, 0x21, 0x28, 0x0f, 0xd0, 0x03, 0xac, 0x21, 0x04, 0x6f];
        let backend = Backend::new().unwrap();
        let (mut plain, mut fast) = (Unit::new(false), Unit::new(false));
        plain.memory.plain = true;
        fast.code = Some(Recompiler::new(&backend).unwrap());
        for apu in [&mut plain, &mut fast] {
            for (address, value) in [(0xfa, 3), (0xf1, 1)] {
                apu.memory.write(address, value);
            }
            for (start, bytes) in [(0x400, &LOOP[..]), (0x420, &ROUTINE), (0x428, &CHANGE)] {
                for (address, &byte) in (start..).zip(bytes) {
                    apu.memory.write(address, byte);
                }
            }
            apu.spc().pc = 0x400;
        }
        let (mut random, mut clock, mut known) = (1, 1000, 0);
        for round in 0..20_000 {
            clock += u64::from(noise(&mut random)) * 40;
            if noise(&mut random) < 32 {
                let value = noise(&mut random) & 3;
                plain.write_port(clock, 0, value);
                fast.write_port(clock, 0, value);
            }
            plain.catch_up(clock);
            fast.catch_up(clock);
            assert_eq!(plain.spc(), fast.spc(), "round {round}");
            assert!(state(&mut plain) == state(&mut fast), "round {round}");
            let spc = *fast.spc();
            known += u32::from(fast.proofs[slot_of(&spc)].holds(&spc, &fast.memory));
            if round < 100 {
                learn(&mut fast, &backend);
            }
        }
        assert!(known > 1000, "{known}");
    }

    /// Nobody has read the ports when the state is saved.
    #[test]
    fn a_state_has_all_bytes_that_arrived() {
        let (mut first, mut second) = (Unit::new(false), Unit::new(false));
        let clock = 1000 * CYCLE;
        for value in 1..=9 {
            first.write_port(clock - 100 * CYCLE, value, value);
        }
        first.catch_up(clock);
        second.transfer(&mut State::load(&state(&mut first)));
        assert_eq!(second.memory.shared.to_spc, [8, 9, 6, 7]);
    }

    /// An instruction can write two bytes. Here the first ends one program, the second begins another.
    #[test]
    fn a_write_forgets_all_code_that_it_changes_and_no_other() {
        const FIRST: u16 = 0x500;
        const SECOND: u16 = 0x505;
        let backend = Backend::new().unwrap();
        let mut apu = Unit::new(false);
        apu.code = Some(Recompiler::new(&backend).unwrap());
        apu.memory.write(0xf1, 0);
        // Each loads A and jumps to itself.
        let programs = [0xe8, 1, 0x5f, 0x00, 0x05, 0xe8, 2, 0x5f, 0x05, 0x05];
        for (address, byte) in (FIRST..).zip(programs) {
            apu.memory.write(address, byte);
        }
        let key = |pc| Key::of_sound(pc, false);
        let has_code = |apu: &Unit| {
            let code = apu.code.as_ref().unwrap();
            [FIRST, SECOND].map(|pc| code.find(key(pc)).is_some())
        };
        for _ in 0..2 {
            for pc in [FIRST, SECOND] {
                let code = apu.code.as_mut().unwrap();
                code.arrive(key(pc), &mut apu.memory);
                learn(&mut apu, &backend);
            }
        }
        assert_eq!(has_code(&apu), [true, true]);

        // In the same page, but no part of a program.
        apu.memory.write(SECOND + 5, 0x12);
        assert!(apu.memory.changed.is_empty());

        apu.memory.write(SECOND - 1, 0x06);
        apu.memory.write(SECOND, 0xcd);
        apu.check_code();
        assert_eq!(has_code(&apu), [false, false]);
    }
}
