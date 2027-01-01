//! The whole console. Owns every part and runs one frame at a time.

#[cfg(test)]
mod copying;
mod holding;
mod waiting;

use crate::bus::{Bus, SnesBus};
use crate::cart::{Cart, without_copier_header};
use crate::chips::sdd1::{Packed, Sdd1};
use crate::decode::flag;
use crate::interp::{Cpu, interrupt, step};
use crate::options::Options;
use crate::ppu::Split;
use crate::recomp::graph::LONGEST_BLOCK;
use crate::recomp::key::Key;
use crate::recomp::misses::{Miss, Misses};
use crate::recomp::program::{Program, Ram};
use crate::recomp::stubs::main_places;
use crate::recomp::view::View;
use crate::recomp::wait::{Known, Wait};
use crate::recomp::{Piece, Recompiler};
use crate::state::{Field, State};
use std::num::NonZero;
use waiting::Stop;

const RESET_VECTOR: u32 = 0xfffc;
/// A save state begins with this, the game it belongs to, and a checksum of the rest.
/// States keep the mark that they had when this core was called SAOT, so that old ones load.
const STATE_MARK: [u8; 8] = *b"SAOT 001";
const STATE_HEADER: usize = 16;
/// The game, the sound and two halves of the picture need a core each.
const CORES_TO_SPLIT: usize = 4;
/// Clocks of one step of a waiting CPU.
const WAIT_STEP: u64 = 6;

pub struct Machine {
    pub cpu: Cpu,
    pub bus: SnesBus,
    /// Instructions since the last boundary.
    since_boundary: u32,
    /// CRC32 of the ROM.
    game: u32,
    /// The pass of a waiting loop that is looked at.
    pass: Vec<Stop>,
    known_waits: Known,
    /// `None`: everything runs in the interpreter.
    recompiler: Option<Recompiler>,
    /// Boundaries where no compiled code was found.
    pub misses: Misses,
    /// Instructions that the interpreter ran.
    pub interpreted: u64,
    /// Stops compiled code after every block, to find the one that is wrong.
    pub single_blocks: bool,
    /// Other threads do a part of the work, and this is how they share the picture, also after a reset.
    threads: Option<Split>,
    options: Options,
}

impl Machine {
    /// Turns the console on with this game in it.
    ///
    /// # Errors
    /// When the file is not a SNES game.
    pub fn new(file: &[u8]) -> Result<Self, &'static str> {
        let rom = without_copier_header(file);
        let game = crc32fast::hash(rom);
        let cart = Cart::new(rom)?;
        let mut bus = SnesBus::new(cart);
        let vector = [bus.read(RESET_VECTOR), bus.read(RESET_VECTOR + 1)];
        let cpu = Cpu {
            pc: u16::from_le_bytes(vector),
            ..Cpu::default()
        };
        Ok(Self {
            cpu,
            bus,
            since_boundary: 0,
            game,
            pass: Vec::with_capacity(LONGEST_BLOCK as usize),
            known_waits: Known::default(),
            recompiler: None,
            misses: Misses::default(),
            interpreted: 0,
            single_blocks: false,
            threads: None,
            options: Options::default(),
        })
    }

    /// What the player chose, from now on. A reset keeps it.
    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        self.bus.reduce_slowdown(options.reduce_slowdown);
        self.bus.ppu.show_all_sprites(options.reduce_flicker);
        self.bus.set_super_fx_speed(options.super_fx_speed);
    }

    /// Presses the reset button: everything but the battery memory, the clock of a cartridge and the
    /// compiled code starts again. `file` is the game.
    ///
    /// # Errors
    /// When the file is not a SNES game.
    pub fn restart(&mut self, file: &[u8]) -> Result<(), &'static str> {
        let mut new = Self::new(file)?;
        let sram = self.bus.cart.sram.bytes();
        new.bus.cart.sram.bytes_mut().copy_from_slice(sram);
        new.bus.space.frame().table = self.bus.space.frame().table;
        new.recompiler = self.recompiler.take();
        new.bus.apu.unit().code = self.bus.apu.unit().code.take();
        new.bus.apu.unit().reset_code();
        new.bus.cart.chip.take_code(&mut self.bus.cart.chip);
        if let (Some(old), Some(new)) =
            (self.bus.cart.chip.calendar(), new.bus.cart.chip.calendar())
        {
            new.restore(old.save(), 0);
        }
        new.misses = std::mem::take(&mut self.misses);
        new.set_options(self.options);
        if let Some(split) = self.threads {
            new.share_with_threads(split);
        }
        *self = new;
        Ok(())
    }

    /// The size of a save state. It never changes for a game.
    pub fn state_size(&mut self) -> usize {
        let mut state = State::measure();
        self.transfer(&mut state);
        STATE_HEADER + state.size()
    }

    /// Writes a save state. False when `bytes` is too small.
    pub fn save_state(&mut self, bytes: &mut [u8]) -> bool {
        if bytes.len() < self.state_size() {
            return false;
        }
        let (header, body) = bytes.split_at_mut(STATE_HEADER);
        self.transfer(&mut State::save(body));
        header[..8].copy_from_slice(&STATE_MARK);
        header[8..12].copy_from_slice(&self.game.to_le_bytes());
        header[12..].copy_from_slice(&crc32fast::hash(body).to_le_bytes());
        true
    }

    /// Goes back to a save state. False, with nothing changed, when it is not one of this game.
    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < self.state_size() {
            return false;
        }
        let (header, body) = bytes.split_at(STATE_HEADER);
        let fits = header[..8] == STATE_MARK
            && header[8..12] == self.game.to_le_bytes()
            && header[12..] == crc32fast::hash(body).to_le_bytes();
        if fits {
            self.transfer(&mut State::load(body));
        }
        fits
    }

    /// Uses compiled code from now on, as far as there is any.
    ///
    /// # Errors
    /// When this system cannot run compiled code.
    pub fn start_recompiler(&mut self) -> Result<(), String> {
        let recompiler = Recompiler::new(main_places())?;
        self.bus.apu.unit().code = Some(recompiler.for_sound()?);
        if let Some(code) = self.bus.cart.chip.code() {
            code.start()?;
        }
        self.bus.space.frame().table = recompiler.table();
        self.recompiler = Some(recompiler);
        Ok(())
    }

    /// The entry points without compiled code that nobody has taken yet.
    pub fn take_misses(&mut self) -> Vec<Miss> {
        let mut misses = self.misses.take();
        if let Some(code) = &mut self.bus.apu.unit().code {
            misses.extend(code.take_misses());
        }
        if let Some(code) = self.bus.cart.chip.code() {
            misses.extend(code.take_misses());
        }
        misses
    }

    /// The graphics that were unpacked while the game waited, if nobody has taken them yet.
    pub fn take_packed(&mut self) -> Vec<Packed> {
        let chip = self.bus.cart.chip.sdd1();
        chip.map_or_else(Vec::new, Sdd1::take_new)
    }

    /// Compiles everything that was missing until now, and tells how much that was.
    ///
    /// # Errors
    /// When the system stops allowing compiled code. The interpreter then runs everything.
    pub fn compile_misses(&mut self) -> Result<usize, &'static str> {
        if self.bus.rom_moved {
            // The recompiler would see the wrong bytes.
            return Ok(0);
        }
        let misses = self.take_misses();
        let count = misses.len();
        self.compile(misses).map(|()| count)
    }

    /// Compiles these entry points.
    ///
    /// # Errors
    /// When the system stops allowing compiled code. The interpreter then runs everything.
    pub fn compile(&mut self, entries: Vec<Miss>) -> Result<(), &'static str> {
        let Some(recompiler) = &self.recompiler else {
            return Ok(());
        };
        let pieces = recompiler.translate(&self.bus.cart, entries);
        self.add(&pieces)
    }

    /// Uses this compiled code too.
    ///
    /// # Errors
    /// When the system stops allowing compiled code. The interpreter then runs everything.
    pub fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str> {
        let Some(recompiler) = &mut self.recompiler else {
            return Ok(());
        };
        let of = |is_wanted: fn(&Piece) -> bool| -> Vec<Piece> {
            let pieces = pieces.iter().filter(|piece| is_wanted(piece));
            pieces.cloned().collect()
        };
        let main = of(|piece| !piece.entry.key.is_sound() && !piece.entry.key.is_chip());
        for piece in &main {
            self.misses.know(&piece.entry);
        }
        let mut result = recompiler.add(&main);
        if let Some(code) = &mut self.bus.apu.unit().code {
            result = result.and(code.add(&of(|piece| piece.entry.key.is_sound())));
        }
        if let Some(code) = self.bus.cart.chip.code() {
            result = result.and(code.add(&of(|piece| piece.entry.key.is_chip())));
        }
        if result.is_err() {
            self.recompiler = None;
            self.bus.apu.unit().code = None;
            if let Some(code) = self.bus.cart.chip.code() {
                code.stop();
            }
        }
        result
    }

    /// Makes no more pictures and sound, for a game that nobody watches.
    pub fn hide(&mut self) {
        self.bus.ppu.hide(true);
        self.bus.apu.unit().memory.silent = true;
    }

    /// From now on other threads do a part of the work. The results stay the same. `is_free`: the option `Picture on
    /// all cores`, section 7.4 of DESIGN.md.
    pub fn start_threads(&mut self, is_free: bool) {
        let cores = std::thread::available_parallelism().map_or(1, NonZero::get);
        self.share_with_threads(match is_free {
            _ if cores < CORES_TO_SPLIT => Split::Whole,
            true => Split::Blocks,
            false => Split::Halves,
        });
    }

    fn share_with_threads(&mut self, split: Split) {
        self.threads = Some(split);
        self.bus.ppu.start_threads(split);
        self.bus.apu.start_thread();
    }

    /// Runs to the next vertical blank, with these buttons held on the two joypads.
    pub fn run_frame(&mut self, buttons: [u16; 2]) {
        self.bus.joypads.held = buttons;
        self.bus.apu.start_frame();
        while !self.bus.take_frame_done() {
            self.advance();
        }
    }

    /// Runs a piece of compiled code, or one instruction.
    pub fn advance(&mut self) {
        if self.cpu.stopped || self.cpu.waiting {
            self.wait();
        } else if !self.run_compiled() {
            self.interpret();
        }
    }

    /// Runs compiled code until the interpreter has to go on. False when that is so already.
    fn run_compiled(&mut self) -> bool {
        let Some(recompiler) = &self.recompiler else {
            return false;
        };
        if self.since_boundary != 0 || self.cpu.e || self.bus.rom_moved {
            return false;
        }
        let key = Key::of(&self.cpu, self.bus.fast_rom());
        let Some(code) = recompiler.find(key) else {
            return self.run_uncompiled(key);
        };
        let masked = self.cpu.has(flag::I);
        let Some(left) = self.bus.plan_stop(masked, self.single_blocks) else {
            return false;
        };
        let now = self.bus.clock.now;
        self.cpu.enter(self.bus.space.frame(), key, left);
        recompiler.run(&mut self.bus, code);
        self.bus.close_words();
        let (left, count) = self.cpu.leave(self.bus.space.frame());
        self.since_boundary = count;
        self.bus.go_to(left);
        if left > 0 || count > 0 {
            // Compiled code cannot go on here.
            self.go_on();
        } else {
            self.at_boundary();
            self.check_exact(masked);
        }
        // When an event is too near for even one block, nothing has happened yet.
        self.bus.clock.now != now
    }

    /// Runs the instruction that compiled code could not.
    fn go_on(&mut self) {
        if self.bus.clock.is_held() && Cpu::waits_again(self.bus.space.frame()) {
            self.bus.end_hold();
        }
        let key = Key::of(&self.cpu, self.bus.fast_rom());
        let is_boundary = self.since_boundary == 0;
        let waits = is_boundary && (self.skip_asking_port(key) || self.run_uncompiled(key));
        if !waits {
            self.interpret();
        }
    }

    /// At a boundary without compiled code: runs the loop there if it only waits. Otherwise notes
    /// the place and gives false.
    fn run_uncompiled(&mut self, key: Key) -> bool {
        let wram = self.bus.space.wram();
        let program = Program {
            view: View::Main(&self.bus.cart),
            ram: Ram::Whole(wram),
        };
        let wait = if program.is_in_ram(key) {
            self.known_waits.find(&program, wram, key)
        } else {
            let recompiler = self.recompiler.as_ref();
            recompiler.and_then(|recompiler| recompiler.wait(key))
        };
        // In a hold the first pass must run as in compiled code.
        let may_skip = |wait: &Wait| !wait.sends() && !self.bus.clock.is_held();
        if let Some(wait) = wait.filter(may_skip) {
            self.run_wait(wait);
            return true;
        }
        self.misses.note(&program, wram, key);
        false
    }

    /// Runs the late events that are due.
    fn at_boundary(&mut self) {
        if self.bus.clock.now >= self.bus.late() && self.bus.sync() {
            self.begin_hold();
        }
    }

    /// Runs one instruction, and what is due after it. True when it used a register.
    fn interpret(&mut self) -> bool {
        let masked_before = self.cpu.has(flag::I);
        let from = self.cpu.pc;
        let instr = step(&mut self.cpu, &mut self.bus);
        self.since_boundary += 1;
        self.interpreted += 1;
        let special = self.bus.take_special();
        if special || instr.is_boundary() || self.since_boundary == LONGEST_BLOCK {
            self.since_boundary = 0;
            if self.bus.clock.is_held() {
                self.end_hold_after(from);
            }
            self.at_boundary();
        }
        let masked = if instr.changes_mask() {
            masked_before
        } else {
            self.cpu.has(flag::I)
        };
        self.check_exact(masked);
        special
    }

    /// Runs the exact events that are due. `masked` is the I flag that the CPU sees.
    fn check_exact(&mut self, masked: bool) {
        if self.bus.clock.now < self.bus.exact(masked) {
            return;
        }
        self.bus.sync();
        if let Some(vector) = self.bus.take_interrupt(masked, self.cpu.e) {
            interrupt(&mut self.cpu, &mut self.bus, vector);
            if let Some(program) = self.bus.chip_vector(vector) {
                self.cpu.pc = program;
            }
            self.since_boundary = 0;
        }
    }

    /// Lets time pass until something can wake the CPU.
    fn wait(&mut self) {
        self.bus.end_hold();
        let clock = self.bus.clock.now;
        let next = self.bus.exact(false).min(self.bus.late());
        let steps = next.saturating_sub(clock).div_ceil(WAIT_STEP).max(1);
        self.bus.clock.now += steps * WAIT_STEP;
        self.sync_waiting();
        if self.cpu.waiting && self.bus.interrupt_is_waiting() {
            self.cpu.waiting = false;
            self.check_exact(self.cpu.has(flag::I));
        }
    }
}

impl Field for Machine {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [&mut self.cpu, &mut self.bus, &mut self.since_boundary]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apu::spc::Bus;

    /// A game with this program at `$00:8000`.
    pub fn game(program: &[u8]) -> Vec<u8> {
        let mut rom = vec![0; 0x8000];
        rom[..program.len()].copy_from_slice(program);
        rom[0x7fc0..0x7fd5].fill(b' ');
        rom[0x7fd5..0x7fd8].copy_from_slice(&[0x20, 0, 5]);
        rom[0x7fdc..0x7fe0].copy_from_slice(&[0xff, 0xff, 0, 0]);
        rom[0x7ffc..0x7ffe].copy_from_slice(&[0, 0x80]);
        rom
    }

    /// The name lets it run in `./check.sh` for ARM64 too, where an entry of a page table is used as an
    /// address without taking the clocks out.
    #[test]
    fn neon_code_that_changes_itself_runs_as_it_is_then() {
        let [all, left] = run_changing_code(usize::MAX);
        assert!(left < all * 3 / 4);
    }

    #[test]
    fn code_without_room_is_left_to_the_interpreter() {
        let left = [0, 1000, 2500, 5000, 10_000].map(|room| run_changing_code(room)[1]);
        assert!(left.is_sorted_by(|less, more| less >= more), "{left:?}");
        assert!(left[4] < left[0], "{left:?}");
    }

    #[test]
    fn a_call_through_a_table_pushes_before_it_reads_the_table() {
        // SEI, CLC, XCE, REP #$10, SEP #$20. Then again and again: LDX #$01FF, TXS, LDX #0, STZ $01FE,
        // STZ $01FF, JSR ($01FE,X), which finds the address it has just pushed, that of its own last
        // byte: ORA ($40,X), INC $30, BRA.
        let program = [
            0x78, 0x18, 0xfb, 0xc2, 0x10, 0xe2, 0x20, 0xa2, 0xff, 0x01, 0x9a, 0xa2, 0x00, 0x00,
            0x9c, 0xfe, 0x01, 0x9c, 0xff, 0x01, 0xfc, 0xfe, 0x01, 0x40, 0xe6, 0x30, 0x80, 0xeb,
        ];
        let [all, left] = compare(&game(&program), usize::MAX);
        assert!(left < all * 3 / 4);
    }

    #[test]
    fn a_program_can_go_on_anywhere_in_a_region() {
        // SEI, then again and again: seven times INC and a branch over nothing, with 8 and 16 bits.
        let mut program = vec![0x78, 0x18, 0xfb];
        for place in 0_u8..7 {
            // REP or SEP #$20, INC and ADC, which take the accumulator apart or not
            program.extend([
                [0xc2, 0xe2][usize::from(place % 2)],
                0x20,
                0xe6,
                0x10 + place,
            ]);
            program.extend([0x1a, 0x65, 0x10, 0xd0, 0x00]);
        }
        program.extend([0x80, 0xbf]);
        let mut machine = Machine::new(&game(&program)).unwrap();
        machine.start_recompiler().unwrap();
        // It stops at another place each time, and all of them are in the code from the first frame.
        for frame in 0..20 {
            machine.run_frame([0; 2]);
            let count = machine.compile_misses().unwrap();
            assert!(frame == 0 || count == 0, "{count} in frame {frame}");
        }
        compare(&game(&program), usize::MAX);
    }

    /// An interrupt in every line comes in between.
    #[test]
    fn a_program_goes_to_the_sound_unit_byte_by_byte() {
        // SEI, CLC, XCE, SEP #$30, then LDA $2140, CMP #$AA, BNE until the boot program is there. LDX #0,
        // STX $2142, STX $4208, LDX #2, STX $2143: the bytes go to $0200. LDX #$10, STX $4207, STX $4200,
        // LDX #$CC, CLI.
        let mut program = vec![
            0x78, 0x18, 0xfb, 0xe2, 0x30, 0xad, 0x40, 0x21, 0xc9, 0xaa, 0xd0,
        ];
        program.extend([
            0xf9, 0xa2, 0, 0x8e, 0x42, 0x21, 0x8e, 0x08, 0x42, 0xa2, 2, 0x8e, 0x43,
        ]);
        program.extend([
            0x21, 0xa2, 0x10, 0x8e, 0x07, 0x42, 0x8e, 0x00, 0x42, 0xa2, 0xcc, 0x58,
        ]);
        // A block: LDA #1, STA $2141, STX $2140, CPX $2140, BNE until it is answered, LDY #0.
        program.extend([
            0xa9, 1, 0x8d, 0x41, 0x21, 0x8e, 0x40, 0x21, 0xec, 0x40, 0x21, 0xd0,
        ]);
        program.extend([0xfb, 0xa0, 0]);
        // Its bytes: TYA, STA $2141, STY $2140, CPY $2140, BNE until it is answered, INC $30, INY, CPY #$F0, BNE
        // to the next one. LDX #$F5, BRA to the next block.
        program.extend([
            0x98, 0x8d, 0x41, 0x21, 0x8c, 0x40, 0x21, 0xcc, 0x40, 0x21, 0xd0, 0xfb,
        ]);
        program.extend([
            0xe6, 0x30, 0xc8, 0xc0, 0xf0, 0xd0, 0xed, 0xa2, 0xf5, 0x80, 0xda,
        ]);
        let mut rom = game(&program);
        // The interrupt: PHA, LDA $4211, PLA, INC $32, RTI.
        rom[0x100..0x108].copy_from_slice(&[0x48, 0xad, 0x11, 0x42, 0x68, 0xe6, 0x32, 0x40]);
        rom[0x7fee..0x7ff0].copy_from_slice(&[0, 0x81]);
        let [all, left] = compare(&rom, usize::MAX);
        assert!(left < all / 4, "{left} of {all}");
    }

    /// Runs a program that waits at `start` again and again, for a sound program that answers now and then. That
    /// notes all that it reads. More or less often it does `other` too. An interrupt comes once in a frame: compiled
    /// code only skips passes when none is near. Without that, the interpreter runs many of them.
    fn wait_for_answers(program: &[u8], other: [u8; 3], [often, answers]: [u8; 2]) {
        let mut rom = game(program);
        // The interrupt: PHA, LDA $4211, PLA, INC $32, RTI.
        rom[0x100..0x108].copy_from_slice(&[0x48, 0xad, 0x11, 0x42, 0x68, 0xe6, 0x32, 0x40]);
        rom[0x7fee..0x7ff0].copy_from_slice(&[0, 0x81]);
        // MOV A,$F5, MOV $0300+X,A, INC X, INC $20, MOV A,$20, AND A,#often, BNE over `other`. The same
        // three to note the port again. MOV A,$20, AND A,#answers, BNE to the start, MOV $F5,$F5, BRA to the start.
        let sound = [
            0xe4, 0xf5, 0xd5, 0x00, 0x03, 0x3d, 0xab, 0x20, 0xe4, 0x20, 0x28, often, 0xd0, 0x03,
            other[0], other[1], other[2], 0xe4, 0xf5, 0xd5, 0x00, 0x03, 0x3d, 0xe4, 0x20, 0x28,
            answers, 0xd0, 0xe3, 0xfa, 0xf5, 0xf5, 0x2f, 0xde,
        ];
        let mut machines = [Machine::new(&rom).unwrap(), Machine::new(&rom).unwrap()];
        for machine in &mut machines {
            let unit = machine.bus.apu.unit();
            for (address, byte) in (0x400..).zip(sound) {
                unit.memory.write(address, byte);
            }
            unit.memory.write(0xf1, 0);
            unit.spc().pc = 0x400;
        }
        machines[1].start_recompiler().unwrap();
        for frame in 0..40 {
            let states = machines.each_mut().map(|machine| {
                while !machine.bus.take_frame_done() {
                    machine.advance();
                }
                let mut state = vec![0; machine.state_size()];
                machine.save_state(&mut state);
                state
            });
            assert!(states[0] == states[1], "frame {frame}, {often}, {answers}");
            machines[1].compile_misses().unwrap();
        }
        let left = machines[1].interpreted;
        assert!(left < 35_000, "{left}, {often}, {answers}");
    }

    /// SEI, CLC, XCE, SEP #$30, LDX #$20, STX $4209, STX $4200, CLI.
    const ONE_INTERRUPT: [u8; 14] = [
        0x78, 0x18, 0xfb, 0xe2, 0x30, 0xa2, 0x20, 0x8e, 0x09, 0x42, 0x8e, 0x00, 0x42, 0x58,
    ];

    #[test]
    fn a_byte_is_sent_again_until_it_is_answered() {
        // INC, BIT #1, BNE over the next one, STA $2141, CMP $2141, BNE to the STA, INC $30, STA $2142,
        // CMP $2142, BEQ and STZ $2143, BRA to the start.
        let program = [
            0x1a, 0x89, 0x01, 0xd0, 0x03, 0x8d, 0x41, 0x21, 0xcd, 0x41, 0x21, 0xd0, 0xf8, 0xe6,
            0x30, 0x8d, 0x42, 0x21, 0xcd, 0x42, 0x21, 0xf0, 0x03, 0x9c, 0x43, 0x21, 0x80, 0xe4,
        ];
        let program = [&ONE_INTERRUPT[..], &program].concat();
        // MOV $F1,#$30 clears the ports.
        for often in [[7, 31], [3, 15], [1, 7], [15, 7], [31, 127]] {
            wait_for_answers(&program, [0x8f, 0x30, 0xf1], often);
        }
    }

    #[test]
    fn a_port_is_read_until_it_is_twice_the_same_and_right() {
        // INC, STA $2141, STA $31, and sometimes over the LDA and STA of the loop with a wrong byte: BIT #2, BNE.
        // The loop: SEP #$20, LDA $2141, STA $33, LDA $2141, CMP $33, BNE, four times NOP, LDA $31, CMP $2141,
        // BNE. Then INC $30, LDA $31, BRA to the start.
        let program = [
            0x1a, 0x8d, 0x41, 0x21, 0x85, 0x31, 0x89, 0x02, 0xd0, 0x05, 0xe2, 0x20, 0xad, 0x41,
            0x21, 0x85, 0x33, 0xad, 0x41, 0x21, 0xc5, 0x33, 0xd0, 0xf2, 0xea, 0xea, 0xea, 0xea,
            0xa5, 0x31, 0xcd, 0x41, 0x21, 0xd0, 0xe7, 0xe6, 0x30, 0xa5, 0x31, 0x80, 0xd7,
        ];
        let program = [&ONE_INTERRUPT[..], &program].concat();
        // MOV $F5,$20 is a wrong answer.
        for often in [[3, 15], [7, 31], [15, 63]] {
            wait_for_answers(&program, [0xfa, 0x20, 0xf5], often);
        }
    }

    /// Compares when there is only so much room for compiled code.
    fn run_changing_code(room: usize) -> [u64; 2] {
        // In work RAM, at $1000: EOR #1, STA ($20), LDX #0, BEQ over INC $30, BRA to the start. It
        // changes the LDX.
        let changing = [
            0x49, 0x01, 0x92, 0x20, 0xa2, 0x00, 0xf0, 0x02, 0xe6, 0x30, 0x80, 0xf4,
        ];
        let mut program = vec![0x78, 0x18, 0xfb, 0xe2, 0x30]; // SEI, CLC, XCE, SEP #$30
        for (place, byte) in (0x1000u16..)
            .zip(changing)
            .chain([(0x20, 0x05), (0x21, 0x10)])
        {
            let [low, high] = place.to_le_bytes();
            program.extend([0xa9, byte, 0x8d, low, high]); // LDA #byte, STA place
        }
        program.extend([0xa9, 0, 0x4c, 0x00, 0x10]); // LDA #0, JMP $1000
        compare(&game(&program), room)
    }

    /// Runs a game with and without compiled code. Gives how many instructions the interpreter ran.
    pub fn compare(rom: &[u8], room: usize) -> [u64; 2] {
        let mut machines = [Machine::new(rom).unwrap(), Machine::new(rom).unwrap()];
        machines[1].start_recompiler().unwrap();
        if room != usize::MAX {
            machines[1].recompiler.as_mut().unwrap().fill(room);
        }
        for _ in 0..8 {
            for machine in &mut machines {
                machine.run_frame([0; 2]);
            }
            let [plain, fast] = &machines;
            assert_eq!(plain.cpu, fast.cpu);
            assert!(plain.bus.space.wram() == fast.bus.space.wram());
            machines[1].compile_misses().unwrap();
        }
        machines.map(|machine| machine.interpreted)
    }
}
