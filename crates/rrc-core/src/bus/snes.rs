//! The bus of the SNES's main CPU: plain memory by the page table, everything else by address.

use super::chip::Look;
use super::clock::Clock;
use super::dma::Dma;
use super::events::{Event, Events, NEVER};
use super::joypad::Joypads;
use super::map::{Area, FAST, area, cost};
use super::memory::{PAGE, PAGES, Space};
use super::registers::Registers;
use super::words::Words;
use super::{Bus, calls};
use crate::apu::Apu;
use crate::bits::{bank_byte, low_byte, low_word};
use crate::cart::{Cart, Place};
use crate::ppu::Ppu;
use crate::recomp::wait::MOST_USES;
use crate::state::{Field, State};

/// After how many lines the picture and the sound may follow, if they have their own threads.
const SHARED_LINES: u16 = 16;
/// A write after this position in a line changes the next one. From ares, `ppu-performance/ppu.cpp`.
const LAST_CHANGE: u64 = 512;
/// The bus takes a byte this many clocks before the end of a read.
pub(super) const READ_ENDS: u64 = 4;

pub struct SnesBus {
    pub clock: Clock,
    pub cart: Cart,
    pub ppu: Ppu,
    pub apu: Apu,
    pub joypads: Joypads,
    /// Work RAM and the page tables.
    pub space: Space,
    pub(super) events: Events,
    pub(super) dma: Dma,
    pub(super) registers: Registers,
    /// DMA sends each byte alone, as a reference.
    pub plain: bool,
    /// The last byte on the bus. Reading an address where nothing is gives it back.
    pub open_bus: u8,
    /// When HDMA must run next, when a chip must, and the first of the two and of `share_at`.
    pub(super) hdma_at: u64,
    pub(super) chip_at: u64,
    pub last_look: Look,
    pub(super) late: u64,
    /// When the picture and the sound may follow next, or the time of `hold_at` if that is earlier.
    pub(super) share_at: u64,
    /// Frames get more time, section 2.4 of DESIGN.md.
    pub(super) may_hold: bool,
    /// When a hold may begin, or the running one ends.
    pub(super) hold_at: u64,
    /// The first line that a PPU write now changes, and until when that is so.
    pub(super) picture_line: u16,
    pub(super) picture_line_until: u64,
    /// The ROM is not where it was after power on, which compiled code takes for granted.
    pub rom_moved: bool,
    /// The last instruction used something other than plain memory.
    special: bool,
    pub(super) frame_done: bool,
    /// When compiled code must stop, and what that was worked out from. See `calls`.
    pub(super) stop: u64,
    pub(super) masked: bool,
    pub(super) single_blocks: bool,
    /// When compiled code last read from the picture or the sound unit, or the CPU sent a byte to the sound unit, and
    /// the two times before that, the later first. Not known after a save state was loaded.
    pub(super) port_used_at: u64,
    pub(super) port_used_before: [u64; MOST_USES - 1],
    pub(super) words: Words,
}

impl SnesBus {
    #[must_use]
    pub fn new(cart: Cart) -> Self {
        let clock = Clock::new(cart.pal);
        let mut bus = Self {
            events: Events::new(&clock),
            apu: Apu::new(clock.is_pal()),
            clock,
            cart,
            ppu: Ppu::default(),
            joypads: Joypads::default(),
            space: Space::default(),
            dma: Dma::default(),
            registers: Registers::default(),
            open_bus: 0,
            hdma_at: NEVER,
            chip_at: NEVER,
            last_look: Look::default(),
            plain: false,
            late: NEVER,
            share_at: NEVER,
            may_hold: false,
            hold_at: NEVER,
            picture_line: 0,
            picture_line_until: 0,
            rom_moved: false,
            special: false,
            frame_done: false,
            stop: 0,
            masked: false,
            single_blocks: false,
            port_used_at: 0,
            port_used_before: [0; MOST_USES - 1],
            words: Words::default(),
        };
        calls::connect(bus.space.frame());
        bus.map_pages();
        bus.plan_hdma();
        bus.plan_share();
        bus
    }

    /// Fills the page table from the board and the speed of the ROM.
    pub(super) fn map_pages(&mut self) {
        for page in 0..PAGES {
            let address = u32::try_from(page * PAGE).unwrap_or_default();
            let cost = cost(address, self.registers.fast_rom);
            let (read, write) = match area(&self.cart, address) {
                Area::Wram(offset) => {
                    let entry = self.space.wram_entry(offset as usize, cost);
                    (entry, entry)
                }
                Area::Rom(offset) => (self.cart.rom.entry(offset, PAGE, cost), 0),
                Area::Sram(offset) => {
                    let entry = self.cart.sram.entry(offset, PAGE, cost);
                    (entry, entry)
                }
                Area::Special => (0, 0),
            };
            self.space.set(page, read, write);
        }
    }

    /// The ROM is fast in the upper banks.
    #[must_use]
    pub const fn fast_rom(&self) -> bool {
        self.registers.fast_rom
    }

    const fn cost(&self, address: u32) -> u8 {
        cost(address, self.registers.fast_rom)
    }

    /// Whether the last instruction used something other than plain memory. Asking resets it.
    pub fn take_special(&mut self) -> bool {
        std::mem::take(&mut self.special)
    }

    pub fn take_frame_done(&mut self) -> bool {
        std::mem::take(&mut self.frame_done)
    }

    /// When the CPU must stop for an exact event. `masked` is its I flag.
    #[must_use]
    pub fn exact(&self, masked: bool) -> u64 {
        self.events.stop(masked)
    }

    /// When the CPU must stop at a boundary.
    #[must_use]
    pub const fn late(&self) -> u64 {
        self.late
    }

    /// The vector of an interrupt that the CPU must take now.
    pub fn take_interrupt(&mut self, masked: bool, emulation: bool) -> Option<u16> {
        if self.events.nmi_is_ready(self.clock.now) {
            self.events.accept_nmi();
            return Some(if emulation { 0xfffa } else { 0xffea });
        }
        let taken = !masked && self.events.irq_is_ready(self.clock.now);
        taken.then_some(if emulation { 0xfffe } else { 0xffee })
    }

    /// An interrupt is waiting, even one that the I flag holds back. `WAI` ends then.
    #[must_use]
    pub const fn interrupt_is_waiting(&self) -> bool {
        self.events.nmi_is_ready(self.clock.now) || self.events.irq_is_ready(self.clock.now)
    }

    /// Runs what is due. True at the place where a hold may begin.
    #[inline]
    pub fn sync(&mut self) -> bool {
        self.clock.now >= self.late.min(self.events.next_event()) && self.sync_now()
    }

    fn sync_now(&mut self) -> bool {
        while let Some(event) = self.events.take_due(&self.clock) {
            match event {
                Event::VBlank => {
                    self.ppu.finish_frame();
                    self.apu.finish_frame(self.clock.real_time());
                    self.catch_up_chip();
                    self.registers.start_joypad(&self.events, &mut self.joypads);
                    self.frame_done = true;
                }
                Event::Timer => {}
                Event::FrameEnd => {
                    self.clock.next_frame(self.registers.interlace);
                    self.events.start_frame(&self.clock);
                    self.dma.start_frame();
                    self.plan_hdma();
                    self.ppu.start_frame(self.clock.field);
                    self.plan_hold();
                }
            }
            // Both, so that a state does not hold when the line was last asked for.
            self.picture_line = 0;
            self.picture_line_until = 0;
        }
        if self.clock.now >= self.hdma_at {
            self.run_hdma();
        }
        if self.clock.now >= self.chip_at {
            self.catch_up_chip();
        }
        let mut may_begin_hold = false;
        if self.clock.now >= self.share_at {
            if self.clock.now >= self.hold_at {
                may_begin_hold = !self.clock.is_held();
                self.end_hold();
            }
            let line = self.picture_line();
            self.ppu.draw_before(line);
            self.apu.follow(self.clock.real_time());
            self.plan_share();
        }
        may_begin_hold
    }

    /// Finds the next moment at which the picture and the sound may follow, so that they need not wait
    /// for the end of the frame.
    pub(super) fn plan_share(&mut self) {
        let line = self.clock.position().line;
        let next = (line / SHARED_LINES + 1) * SHARED_LINES;
        let time = self.clock.time_of(next, 0);
        let is_in_frame = time < self.clock.frame_end();
        self.share_at = self.hold_at.min(if is_in_frame { time } else { NEVER });
        self.plan_late();
    }

    /// The first line that a write to the PPU changes. 0 during vertical blank.
    pub(super) fn picture_line(&mut self) -> u16 {
        if self.clock.now >= self.picture_line_until {
            let position = self.clock.position();
            let late = u64::from(position.clock) >= LAST_CHANGE;
            let line = position.line + u16::from(late);
            self.picture_line = if position.line >= self.events.last_line {
                0
            } else {
                line.max(1)
            };
            let limit = if late {
                LAST_CHANGE + 1364
            } else {
                LAST_CHANGE
            };
            self.picture_line_until = self.clock.time_of(position.line, limit);
            if late && line >= self.events.last_line {
                self.picture_line_until = self.clock.time_of(line, 0);
            }
            if self.picture_line == 0 {
                self.picture_line_until = self.clock.frame_end();
            }
        }
        self.picture_line
    }

    /// Reads a register at `$2100`, for the CPU and for DMA.
    pub(super) fn read_b(&mut self, register: u8) -> u8 {
        match register {
            0x34..=0x3f => self.read_picture(register),
            0x40..=0x7f => {
                let clock = self.clock.real_time();
                self.apu.unit().read_port(clock, register)
            }
            0x80 => self.read_wram_port(),
            _ => self.open_bus,
        }
    }

    pub(super) fn write_b(&mut self, register: u8, value: u8) {
        match register {
            0x00..=0x33 => {
                self.watch_picture(register, value);
                let line = self.picture_line();
                self.ppu.write(line, register, value);
            }
            0x40..=0x7f => {
                self.apu.write_port(self.clock.real_time(), register, value);
                self.note_port_use();
            }
            0x80..=0x83 => self.write_wram_port(register, value),
            _ => {}
        }
    }

    /// Memory of the cartridge that is not in the page table.
    pub(super) fn read_board(&mut self, address: u32) -> u8 {
        match self.cart.place(address) {
            Place::Sram(offset) => self.cart.sram.bytes()[offset],
            Place::Rom(offset) => self.cart.rom.bytes()[offset],
            Place::Chip(register) => self.look(register),
            Place::Nothing => self.open_bus,
        }
    }

    pub(super) fn write_board(&mut self, address: u32, value: u8) {
        match self.cart.place(address) {
            Place::Sram(offset) => self.cart.sram.bytes_mut()[offset] = value,
            Place::Chip(register) => {
                self.cart.catch_up_chip(self.clock.real_time());
                self.cart.write_chip(register, value);
                self.look_at_chip();
            }
            Place::Rom(_) | Place::Nothing => {}
        }
    }

    fn read_special(&mut self, address: u32) -> u8 {
        self.special = true;
        self.clock.now += u64::from(self.cost(address)) - READ_ENDS;
        self.sync();
        let low = low_word(address);
        let value = match low {
            _ if bank_byte(address) & 0x40 != 0 => self.read_board(address),
            0x2100..=0x21ff => self.read_b(low_byte(low)),
            0x4000..=0x43ff => {
                // These are inside the CPU, so the byte never gets on the bus.
                self.clock.now += READ_ENDS;
                return self.read_register(low);
            }
            _ => self.read_board(address),
        };
        self.clock.now += READ_ENDS;
        self.open_bus = value;
        value
    }

    fn write_special(&mut self, address: u32, value: u8) {
        self.special = true;
        self.open_bus = value;
        self.clock.now += u64::from(self.cost(address));
        self.sync();
        let low = low_word(address);
        match low {
            _ if bank_byte(address) & 0x40 != 0 => self.write_board(address, value),
            0x2100..=0x21ff => self.write_b(low_byte(low), value),
            0x4000..=0x43ff => self.write_register(low, value),
            _ => self.write_board(address, value),
        }
    }
}

impl Field for SnesBus {
    fn transfer(&mut self, state: &mut State) {
        let now = self.clock.real_time();
        self.apu.unit().catch_up(now);
        self.catch_up_chip();
        if let Some(chip) = self.cart.chip.gsu() {
            chip.settle(now);
        }
        state.all(&mut [
            &mut self.clock,
            &mut self.ppu,
            &mut self.apu,
            &mut self.joypads,
            &mut self.events,
            &mut self.dma,
            &mut self.registers,
            &mut self.open_bus,
            &mut self.late,
            &mut self.picture_line,
            &mut self.picture_line_until,
            &mut self.cart.chip,
        ]);
        state.bytes(self.space.wram_mut());
        state.bytes(self.cart.sram.bytes_mut());
        if state.is_loading() {
            if let Some(chip) = self.cart.chip.gsu() {
                chip.has_loaded(self.clock.real_time());
            }
            self.port_used_at = 0;
            self.port_used_before = [0; MOST_USES - 1];
            self.plan_hdma();
            self.plan_hold();
            self.look_at_chip();
            // The speed of the ROM may have changed.
            self.map_pages();
        }
    }
}

impl Bus for SnesBus {
    #[inline]
    fn read(&mut self, address: u32) -> u8 {
        let Some((value, cost)) = self.space.read(address) else {
            return self.read_special(address);
        };
        self.clock.now += cost;
        self.open_bus = value;
        value
    }

    #[inline]
    fn write(&mut self, address: u32, value: u8) {
        match self.space.write(address, value) {
            Some(cost) => {
                self.clock.now += cost;
                self.open_bus = value;
            }
            None => self.write_special(address, value),
        }
    }

    #[inline]
    fn idle(&mut self, cycles: u8) {
        self.clock.now += u64::from(cycles) * u64::from(FAST);
    }
}
