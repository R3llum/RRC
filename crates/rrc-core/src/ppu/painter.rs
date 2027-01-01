//! Draws the picture, line by line, as the orders from the bus come in.

use super::board::{self, Board};
use super::fast::Fast;
use super::line::Line;
use super::log::{Log, Order};
use super::memory::Memory;
use super::mode::Layer;
use super::repeat::{Drawn, Known, Read, Registers, Settings};
use super::sprites::{self, Overflow};
use super::{BLANK, PITCH, background, mode7};
use crate::MAX_HEIGHT;
use crate::lend::Worker;
use crate::state::{Field, State};
use std::sync::Arc;

/// No line is left to draw in this frame.
const DONE: u16 = u16::MAX;

/// The lines that a painter draws.
enum Share {
    All,
    /// Those with even numbers (0) or odd ones (1).
    Half(u16),
    /// The blocks that it takes from a board before the others that have the same one.
    Blocks(Arc<Board>),
}

/// Has the memory of the PPU and draws the lines.
pub struct Painter {
    pub memory: Memory,
    /// Nobody sees the picture. Only what the game can read is kept.
    hidden: bool,
    /// Everything is drawn by the plain version, the reference for the fast one.
    pub plain: bool,
    fast: Box<Fast>,
    /// The option `Reduce flicker`: also those sprites and tiles that are too many for a line of the console.
    shows_all_sprites: bool,
    share: Share,
    /// The block of the board that it came to last in this picture, and whether it has taken it.
    block: Option<(usize, bool)>,
    /// Counts the pictures, from 1.
    picture: u64,
    /// The next line to draw. The first one is 1.
    next_line: u16,
    field: bool,
    /// The picture has two fields, as `$2133` said when the frame started.
    interlace: bool,
    /// RGB565, `PITCH` pixels for each line.
    pixels: Vec<u16>,
    /// The width with which each line was drawn.
    widths: [u16; MAX_HEIGHT as usize],
    /// The width that it has now: `make_lines_equal` changes it.
    shown_widths: [u16; MAX_HEIGHT as usize],
    size: (u32, u32),
    /// The lines of the last picture, twice as many if it had two fields.
    height: u16,
    /// For which picture each line was drawn, or 0 after another painter took it.
    fresh: [u64; MAX_HEIGHT as usize],
    drawn: Drawn,
    /// Bits 6 and 7 of `$213E` that each line gave.
    overflows: [u8; MAX_HEIGHT as usize],
}

impl Default for Painter {
    fn default() -> Self {
        Self {
            memory: Memory::default(),
            hidden: false,
            plain: false,
            fast: Box::default(),
            shows_all_sprites: false,
            share: Share::All,
            block: None,
            picture: 1,
            next_line: 1,
            field: false,
            interlace: false,
            pixels: vec![0; PITCH * MAX_HEIGHT as usize],
            widths: [256; MAX_HEIGHT as usize],
            shown_widths: [256; MAX_HEIGHT as usize],
            size: (256, 224),
            height: 224,
            fresh: [0; MAX_HEIGHT as usize],
            drawn: Drawn::default(),
            overflows: [0; MAX_HEIGHT as usize],
        }
    }
}

impl Worker for Painter {
    type Log = Log;

    fn work(&mut self, log: &mut Log) {
        let mut bytes = log.bytes.as_slice();
        for order in log.orders.drain(..) {
            // By far the most orders are these.
            if let Order::Write {
                line,
                register,
                value,
            } = order
            {
                self.draw_before(line);
                self.memory.write(line, register, value);
            } else {
                self.obey(order, &mut bytes);
            }
        }
        log.bytes.clear();
    }
}

impl Painter {
    /// Does what an order says. `bytes` are those that no order has used yet.
    #[inline(never)]
    fn obey(&mut self, order: Order, bytes: &mut &[u8]) {
        match order {
            Order::Write {
                line,
                register,
                value,
            } => {
                self.draw_before(line);
                self.memory.write(line, register, value);
            }
            Order::Run {
                line,
                registers,
                length,
            } => self.write_run(line, registers, bytes.split_off(..length.into())),
            Order::Latch { latch, value } => self.memory.set_latch(latch, value),
            Order::Read { registers, length } => {
                for register in registers.into_iter().cycle().take(length.into()) {
                    self.memory.read(register);
                }
            }
            Order::DrawBefore(line) => self.draw_before(line),
            Order::EndPicture => self.end_picture(),
            Order::StartFrame { field } => {
                self.next_line = 1;
                self.give_block_back();
                self.picture += 1;
                self.field = field;
                self.interlace = self.memory.registers[0x33] & 1 != 0;
                self.memory.overflow = 0;
            }
            Order::Hide(hidden) => self.hidden = hidden,
            Order::ShowAllSprites(all) => self.show_all_sprites(all),
        }
    }

    fn write_run(&mut self, line: u16, registers: [u8; 2], run: Option<&[u8]>) {
        self.draw_before(line);
        self.memory
            .write_run(line, registers, run.unwrap_or_default());
    }

    /// Gives half of the lines to a new painter, which must get the same orders from now on.
    pub fn split(&mut self) -> Self {
        self.share = Share::Half(0);
        self.helper(Share::Half(1))
    }

    /// Gives two new painters that take blocks of lines from the same board. They must get the same orders from now on.
    pub fn split_freely(&mut self) -> [Self; 2] {
        let board: Arc<Board> = Arc::default();
        self.share = Share::Blocks(Arc::clone(&board));
        [Arc::clone(&board), board].map(|board| self.helper(Share::Blocks(board)))
    }

    fn helper(&self, share: Share) -> Self {
        let mut other = Self {
            share,
            hidden: self.hidden,
            plain: self.plain,
            ..Self::default()
        };
        other.show_all_sprites(self.shows_all_sprites);
        other.follow(self);
        other
    }

    /// Draws all sprites from now on, or only those that the console can. What the game reads stays the same.
    fn show_all_sprites(&mut self, all: bool) {
        self.shows_all_sprites = all;
        self.fast.show_all_sprites(all);
    }

    /// Goes to the same moment as the other painter, whose state was replaced.
    pub fn follow(&mut self, other: &Self) {
        self.give_block_back();
        self.memory.clone_from(&other.memory);
        self.next_line = other.next_line;
        self.picture = other.picture;
        self.field = other.field;
        self.interlace = other.interlace;
    }

    /// Takes the lines that the other painter has drawn.
    pub fn take_lines(&mut self, other: &mut Self) {
        self.drawn.changed |= other.take_changed();
        let to = self.pixels.as_chunks_mut::<PITCH>().0;
        let from = other.pixels.as_chunks::<PITCH>().0;
        for (place, fresh) in other.fresh.iter_mut().enumerate() {
            let fresh = std::mem::take(fresh);
            // Painters that share a board may both have drawn it, for different pictures.
            if fresh > self.fresh[place] {
                self.fresh[place] = fresh;
                let width = other.widths[place];
                to[place][..usize::from(width)].copy_from_slice(&from[place][..usize::from(width)]);
                self.widths[place] = width;
                self.shown_widths[place] = width;
            }
        }
    }

    /// Most writes come while there is nothing to draw, and then this must cost nothing.
    #[inline]
    fn draw_before(&mut self, line: u16) {
        if self.next_line < line {
            self.draw_lines_before(line);
        }
    }

    #[inline(never)]
    fn draw_lines_before(&mut self, line: u16) {
        while self.next_line < line {
            let is_same = self.draw_line();
            self.next_line += 1;
            // After a line that has changed, the next one mostly has too.
            if is_same && self.next_line < line {
                self.skip_lines(line);
            }
        }
    }

    /// Whether this painter has to draw the next line, which is at `place`.
    #[inline]
    fn is_own_line(&mut self, place: usize) -> bool {
        match self.share {
            Share::All => true,
            Share::Half(half) => self.next_line % 2 == half,
            Share::Blocks(_) => match self.block {
                Some((number, is_own)) if number == place / board::LINES => is_own,
                _ => self.take_block(place / board::LINES),
            },
        }
    }

    /// Goes on to this block. False if another painter has it.
    #[inline(never)]
    fn take_block(&mut self, number: usize) -> bool {
        self.give_block_back();
        let Share::Blocks(board) = &self.share else {
            return true;
        };
        let board = Arc::clone(board);
        let block = board.take(number, self.picture);
        self.block = Some((number, block.is_some()));
        let Some(mut block) = block else {
            return false;
        };
        self.swap_lines(number, &mut block);
        true
    }

    fn give_block_back(&mut self) {
        if let Some((number, true)) = self.block.take()
            && let Share::Blocks(board) = &self.share
        {
            let board = Arc::clone(board);
            self.swap_lines(number, &mut board.give_back(number, self.picture));
        }
    }

    /// Changes what this painter knows of the lines of a block for what is on the board, or back.
    fn swap_lines(&mut self, number: usize, block: &mut board::Block) {
        let first = number * board::LINES;
        self.drawn.swap(first, &mut block.noted);
        let overflows = self.overflows[first..].iter_mut();
        for (own, other) in overflows.zip(&mut block.overflows) {
            std::mem::swap(own, other);
        }
    }

    /// Goes past the lines before `end` that show the same as in the picture before, when that is easy to see. In
    /// most pictures nothing is written between most of the lines. The line before was looked at just now, so
    /// what is known of the registers and the sprites is right.
    fn skip_lines(&mut self, end: u16) {
        let Some(registers) = self.memory.settings.as_ref().map(Registers::whole) else {
            return;
        };
        if self.interlace || self.memory.has_mosaic() {
            return;
        }
        while self.next_line < end {
            let place = usize::from(self.next_line - 1);
            if self.is_own_line(place) {
                let sprites = self.fast.known_sprites(&self.memory, self.next_line);
                if !self.drawn.is_same(place, registers, sprites, &self.memory) {
                    return;
                }
                self.memory.overflow |= self.overflows[place];
            }
            self.next_line += 1;
        }
    }

    /// Vertical blank begins: the picture is complete.
    fn end_picture(&mut self) {
        let height = if self.memory.registers[0x33] & 4 != 0 {
            239
        } else {
            224
        };
        self.draw_before(height + 1);
        self.give_block_back();
        self.next_line = DONE;
        self.memory.end_picture();
        self.drawn.end_picture(&self.memory);
        self.height = if self.interlace { 2 * height } else { height };
    }

    /// The finished picture: its size, and its pixels with `PITCH` for each line.
    #[must_use]
    pub fn picture(&self) -> (u32, u32, &[u16]) {
        (self.size.0, self.size.1, &self.pixels)
    }

    /// Whether the picture differs from the one at the last call.
    pub const fn take_changed(&mut self) -> bool {
        std::mem::replace(&mut self.drawn.changed, false)
    }

    /// Draws the next line, unless it is known to show the same as in the picture before. Then it gives true.
    fn draw_line(&mut self) -> bool {
        let y = usize::from(self.next_line - 1);
        let place = if self.interlace {
            2 * y + usize::from(self.field)
        } else {
            y
        };
        if place >= self.widths.len() {
            return false;
        }
        self.memory.start_line(self.next_line);
        if !self.is_own_line(place) {
            return false;
        }
        let blank = self.memory.registers[0] & BLANK != 0;
        let sprites = self.fast.find_sprites(&mut self.memory, self.next_line);
        if self.hidden {
            if !blank {
                self.find_limits();
            }
            return false;
        }
        let settings = if blank {
            Settings::BLACK
        } else {
            Settings::new(&mut self.memory, self.next_line, sprites, self.field)
        };
        let is_same = match self.drawn.look(place, &settings, &self.memory) {
            _ if self.plain => false,
            Known::Same => true,
            Known::Moved(layers) => self.are_empty(place, &settings, layers),
            Known::Changed => false,
        };
        if is_same {
            self.memory.overflow |= self.overflows[place];
        } else {
            self.show_line(place, &settings);
        }
        is_same
    }

    /// Whether these backgrounds are still empty after they have moved.
    #[inline(never)]
    fn are_empty(&mut self, place: usize, settings: &Settings, layers: u8) -> bool {
        let parts = self
            .fast
            .parts_if_empty(&self.memory, self.next_line, layers);
        if let Some(parts) = parts {
            self.drawn.follow(place, settings, &self.memory, parts);
        }
        parts.is_some()
    }

    /// Draws a line that is not the same as before. Of its own, because most lines are the same, and
    /// those should not have to save the registers that drawing needs.
    #[inline(never)]
    fn show_line(&mut self, place: usize, settings: &Settings) {
        let is_worth_it = self.drawn.is_worth_it(place);
        let mut read = Read::ANYTHING;
        if settings.is_black() {
            self.pixels.as_chunks_mut::<PITCH>().0[place].fill(0);
            self.set_line(place, 256, Overflow::default());
        } else {
            let (width, overflow);
            (width, overflow, read) = self.draw_visible_line(place, is_worth_it);
            self.set_line(place, width, overflow);
            self.memory.overflow |= overflow.bits();
        }
        self.drawn.note(place, settings, &self.memory, read);
    }

    const fn set_line(&mut self, place: usize, width: u16, overflow: Overflow) {
        self.widths[place] = width;
        self.shown_widths[place] = width;
        self.fresh[place] = self.picture;
        self.overflows[place] = overflow.bits();
    }

    /// Draws a line that is not blank. Gives its width, and what is known of what it read.
    fn draw_visible_line(&mut self, place: usize, is_wanted: bool) -> (u16, Overflow, Read) {
        let output = &mut self.pixels.as_chunks_mut::<PITCH>().0[place];
        if !self.plain
            && let Some(drawn) = self
                .fast
                .draw(&mut self.memory, self.next_line, output, is_wanted)
        {
            return drawn;
        }
        let mut line = Line::new(&self.memory, self.next_line, self.field);
        for (index, layer) in line.mode.layers.iter().enumerate() {
            match layer {
                Layer::Off => {}
                Layer::Tiles(depth) => background::draw(&mut line, index, *depth),
                Layer::Mode7 | Layer::Mode7Extra => mode7::draw(&mut line, index),
            }
        }
        let overflow = sprites::draw(&mut line, self.shows_all_sprites);
        let width = if line.finish(output) == 512 { 512 } else { 256 };
        (width, overflow, Read::ANYTHING)
    }

    /// Of a line that nobody sees, the game can still read whether it had too many sprites.
    fn find_limits(&mut self) {
        let overflow = self
            .fast
            .limits(&self.memory, self.next_line)
            .unwrap_or_else(|| {
                sprites::draw(
                    &mut Line::new(&self.memory, self.next_line, self.field),
                    false,
                )
            });
        self.memory.overflow |= overflow.bits();
    }

    /// If any line is hi-res, all get its width.
    pub fn make_lines_equal(&mut self) {
        let lines = usize::from(self.height);
        let width = *self.widths[..lines].iter().max().unwrap_or(&256);
        let size = (u32::from(width), u32::from(self.height));
        self.drawn.changed |= size != self.size;
        self.size = size;
        for (line, shown) in self
            .pixels
            .as_chunks_mut::<PITCH>()
            .0
            .iter_mut()
            .zip(&mut self.shown_widths[..lines])
        {
            if *shown < width {
                for x in (0..PITCH).rev() {
                    line[x] = line[x / 2];
                }
            } else if *shown > width {
                for x in 0..PITCH / 2 {
                    line[x] = line[2 * x];
                }
            }
            *shown = width;
        }
    }
}

/// The picture is not in it: it is drawn again in the next frame.
impl Field for Painter {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.memory,
            &mut self.next_line,
            &mut self.field,
            &mut self.interlace,
        ]);
        if state.is_loading() {
            self.give_block_back();
            // Lines that were taken may have to be drawn again.
            self.picture += 1;
        }
    }
}
