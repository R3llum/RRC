//! The picture. Writes wait in a log until a line that they change is drawn, or the CPU reads.

mod background;
mod board;
mod fast;
pub mod held;
mod line;
mod log;
pub mod memory;
mod mode;
mod mode7;
pub mod painter;
mod repeat;
mod sprites;
mod window;

use crate::MAX_WIDTH;
use crate::lend::{Lent, Log as _};
use crate::state::{Field, State};
use held::{Held, Next, Pattern, Transfer};
use log::{Log, Order};
use painter::Painter;

/// Pixels from one line of the picture to the next.
pub const PITCH: usize = MAX_WIDTH as usize;

/// How painters share the lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    /// One draws all.
    Whole,
    /// Two, and each has every second line.
    Halves,
    /// Whoever comes to a block of lines first draws it: two on threads, and one here while the game would wait.
    Blocks,
}

/// Bit 7 of `$2100` turns the picture off.
const BLANK: u8 = 0x80;

/// The PPU as the bus sees it. Its painters may be on other threads.
pub struct Ppu {
    /// The orders that no painter has yet.
    log: Log,
    /// What needs no order.
    held: Held,
    painter: Lent<Painter>,
    /// They draw a part of the lines. They get the same orders, so their memory is always the same. Those without a
    /// thread work here, when the picture is needed.
    helpers: Vec<Lent<Painter>>,
    hidden: bool,
    shows_all_sprites: bool,
}

impl Default for Ppu {
    fn default() -> Self {
        Self {
            log: Log::default(),
            held: Held::default(),
            painter: Lent::new(Painter::default()),
            helpers: Vec::new(),
            hidden: false,
            shows_all_sprites: false,
        }
    }
}

impl Ppu {
    /// From now on other threads draw, while the game goes on.
    pub fn start_threads(&mut self, split: Split) {
        let painter = self.painter();
        let helpers = match split {
            Split::Whole => Vec::new(),
            Split::Halves => vec![painter.split()],
            Split::Blocks => painter.split_freely().into(),
        };
        self.helpers = helpers.into_iter().map(Lent::new).collect();
        if let Some(second) = self.helpers.first_mut() {
            second.start_thread("picture 2");
        }
        self.painter.start_thread("picture");
    }

    fn hand_out(&mut self) {
        if self.held.has_latches() {
            self.note_latches();
        }
        for helper in &mut self.helpers {
            helper.log().copy(&self.log);
        }
        self.painter.log().append(&mut self.log);
    }

    fn send(&mut self) {
        self.hand_out();
        self.painter.send();
        for helper in self.helpers.iter_mut().filter(|helper| helper.has_thread()) {
            helper.send();
        }
    }

    /// Draws here what no thread has come to yet.
    fn help(&mut self) {
        for helper in self
            .helpers
            .iter_mut()
            .filter(|helper| !helper.has_thread())
        {
            helper.get();
        }
    }

    /// The painter that knows everything but the lines and the limits of the others, after
    /// everything so far is done.
    pub fn painter(&mut self) -> &mut Painter {
        self.hand_out();
        self.painter.get()
    }

    /// The painter with the finished picture.
    pub fn finished(&mut self) -> &mut Painter {
        self.hand_out();
        self.help();
        let painter = self.painter.get();
        for helper in &mut self.helpers {
            painter.take_lines(helper.get());
        }
        painter.make_lines_equal();
        painter
    }

    /// The painter with the sprite limits of all lines.
    fn with_limits(&mut self) -> &mut Painter {
        self.hand_out();
        let painter = self.painter.get();
        for helper in &mut self.helpers {
            painter.memory.overflow |= helper.get().memory.overflow;
        }
        painter
    }

    /// Notes a write to `$2100` + `register`.
    #[allow(clippy::inline_always, reason = "as `Log::write`, which is most of it")]
    #[inline(always)]
    pub fn write(&mut self, line: u16, register: u8, value: u8) {
        if self.held.write(register) {
            self.note_latches();
        }
        self.log.write(line, register, value);
    }

    /// Rare, and `write` is only short without it.
    #[cold]
    fn note_latches(&mut self) {
        self.log.orders.extend(self.held.take_latches());
    }

    /// Notes writes of bytes to VRAM, to these registers in turn.
    #[inline]
    pub fn fill_vram(&mut self, line: u16, registers: [u8; 2], bytes: &[u8]) {
        self.log.write_run(line, registers, bytes);
    }

    /// The registers that bytes go to next if they make the last run longer.
    pub fn next_registers(&self, line: u16) -> Option<[u8; 2]> {
        self.log.next_registers(line)
    }

    /// The last orders that no painter has yet, and how many there are.
    #[cfg(test)]
    pub fn last_noted(&self) -> String {
        let orders = &self.log.orders;
        let last = &orders[orders.len().saturating_sub(3)..];
        format!("{} {} {last:?}", orders.len(), self.log.bytes.len())
    }

    /// Notes a line of HDMA. False if it changes nothing, and the latch of Mode 7 has what it says.
    #[inline]
    pub fn write_together(&mut self, line: u16, transfer: &Transfer) -> bool {
        if self.held.has(transfer) {
            return false;
        }
        self.note(line, transfer.target, transfer.pattern, transfer.values);
        true
    }

    /// The same for a channel that goes on with its last transfer, with other bytes perhaps. None, with nothing done,
    /// if this needs `write_together`.
    #[inline]
    pub fn go_on(&mut self, line: u16, channel: usize, bytes: u32, is_late: bool) -> Option<Next> {
        let next = self.held.go_on(channel, bytes, is_late)?;
        if next.is_new {
            self.note(line, next.target, next.pattern, bytes);
        }
        Some(next)
    }

    #[inline]
    fn note(&mut self, line: u16, target: u8, pattern: Pattern, bytes: u32) {
        if self.held.has_latches() {
            self.note_latches();
        }
        // To add always four and take the rest away again is faster than a loop.
        let (offsets, values) = (pattern.four(), bytes.to_le_bytes());
        let end = self.log.orders.len() + usize::from(pattern.length());
        let four: [Order; 4] = std::array::from_fn(|at| Order::Write {
            line,
            register: target + offsets[at],
            value: values[at],
        });
        self.log.orders.extend_from_slice(&four);
        self.log.orders.truncate(end);
    }

    /// From now on, `holds` tells whether anybody else has written a register.
    pub const fn start_holding(&mut self) {
        self.held.is_the_same = true;
    }

    /// Nothing but HDMA has written a register since `start_holding`, and these channels have the settings of their
    /// last transfers.
    pub const fn holds(&self, channels: u8) -> bool {
        channels & !self.held.holding == 0 && self.held.is_the_same
    }

    /// The settings of a channel of HDMA have changed. That is rare enough to let go of all of them.
    pub const fn let_go(&mut self) {
        self.held.holding = 0;
    }

    /// What the latch of Mode 7 has after HDMA that was not noted.
    pub const fn mode7_latch(&self) -> Option<u8> {
        self.held.mode7_latch()
    }

    /// Notes `length` writes to two registers in turn, which may be the same.
    pub fn write_run(
        &mut self,
        line: u16,
        registers: [u8; 2],
        length: u16,
        bytes: impl Iterator<Item = u8>,
    ) {
        self.log.orders.push(Order::Run {
            line,
            registers,
            length,
        });
        self.log.bytes.extend(bytes.take(length.into()));
    }

    /// Reads a register that only the PPU knows.
    pub fn read(&mut self, register: u8) -> u8 {
        let value = if register == 0x3e {
            self.with_limits().memory.read(register)
        } else {
            self.painter().memory.read(register)
        };
        for helper in &mut self.helpers {
            helper.log().orders.push(Order::Read {
                registers: [register; 2],
                length: 1,
            });
        }
        value
    }

    /// Reads two registers in turn, which may be the same: those that give what is in the memory of the PPU.
    pub fn read_run(&mut self, registers: [u8; 2], values: &mut [u8]) {
        self.painter().memory.read_run(registers, values);
        let length = u16::try_from(values.len()).unwrap_or(0);
        for helper in &mut self.helpers {
            helper.log().orders.push(Order::Read { registers, length });
        }
    }

    /// The game has come to `line`, so those before it can be drawn.
    pub fn draw_before(&mut self, line: u16) {
        self.log.orders.push(Order::DrawBefore(line));
        self.send();
    }

    /// Vertical blank begins: the picture is complete.
    pub fn finish_frame(&mut self) {
        self.log.orders.push(Order::EndPicture);
        self.send();
    }

    pub fn start_frame(&mut self, field: bool) {
        self.log.orders.push(Order::StartFrame { field });
        // The painter that works here must be done with the last picture before a thread begins the next one: the
        // thread would wait for its block, and everything here for the thread.
        self.hand_out();
        self.help();
    }

    /// Whether nobody sees the pictures from now on. Then only what the game can read is kept.
    pub fn hide(&mut self, hidden: bool) {
        if self.hidden != hidden {
            self.hidden = hidden;
            self.log.orders.push(Order::Hide(hidden));
        }
    }

    /// The option `Reduce flicker`, section 7.1 of DESIGN.md: whether all sprites of a line are drawn.
    pub fn show_all_sprites(&mut self, all: bool) {
        if self.shows_all_sprites != all {
            self.shows_all_sprites = all;
            self.log.orders.push(Order::ShowAllSprites(all));
        }
    }
}

impl Field for Ppu {
    fn transfer(&mut self, state: &mut State) {
        let painter = self.with_limits();
        painter.transfer(state);
        if state.is_loading() {
            self.held = Held::default();
            for helper in &mut self.helpers {
                helper.get().follow(self.painter.get());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::held::PATTERNS;
    use super::*;
    use crate::parallel;

    /// xorshift32, by George Marsaglia.
    struct Random(u32);

    impl Random {
        fn below(&mut self, end: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 % end
        }

        fn byte(&mut self) -> u8 {
            self.below(256).to_le_bytes()[0]
        }
    }

    const COUNT: usize = 5;

    /// The plain version, the fast one, one that nobody sees, one whose painters share a board, and the console: its
    /// option `Reduce flicker` stays off.
    struct All([Ppu; COUNT]);

    impl All {
        fn new() -> Self {
            let mut all: [Ppu; COUNT] = std::array::from_fn(|_| Ppu::default());
            all[0].painter().plain = true;
            all[2].hide(true);
            all[1].start_threads(Split::Halves);
            all[3].start_threads(Split::Blocks);
            Self(all)
        }

        fn write(&mut self, line: u16, register: u8, value: u8) {
            for ppu in &mut self.0 {
                ppu.write(line, register, value);
            }
        }

        /// Fills VRAM, the palette and the sprites, and turns everything on.
        fn fill(&mut self, random: &mut Random) {
            self.write(0, 0x00, BLANK);
            self.write(0, 0x15, 0x80);
            // Some with few tiles and one background, where most of VRAM is in no line.
            let (tiles, layers) = if random.below(2) == 0 {
                (0xff, 0x1f)
            } else {
                (0xfc, 0x10 | 1 << random.below(4))
            };
            // With some, whole lines of a background are empty.
            let bare = [0, 0, 4, 7][random.below(4) as usize];
            for _ in 0..0x100 {
                let is_bare = random.below(8) < bare;
                for _ in 0..0x80 {
                    // Mostly empty, so that what is behind can be seen.
                    let is_empty = random.below(2) == 0 || is_bare;
                    let mask = if is_empty { 0 } else { 0xff };
                    self.write(0, 0x18, random.byte() & mask);
                    self.write(0, 0x19, random.byte() & mask & tiles);
                }
            }
            for _ in 0..512 {
                self.write(0, 0x22, random.byte());
            }
            for _ in 0..544 {
                self.write(0, 0x04, random.byte());
            }
            // Any mode, scroll, window and color math.
            for register in (0x05..0x15).chain(0x1a..0x34) {
                self.write(0, register, random.byte());
            }
            // Games write more bits than count, and sums with them must not overflow.
            for register in 0x0d..0x15 {
                if random.below(4) == 0 {
                    self.write(0, register, 0xff);
                    self.write(0, register, 0xff);
                }
            }
            self.write(0, 0x2c, layers);
            self.write(0, 0x00, 0x0f);
        }

        /// A few writes at random lines. Half of them are taken back further down.
        fn disturb(&mut self, random: &mut Random) {
            let mut line = 0;
            for _ in 0..random.below(6) {
                line += random.below(60);
                let window = 0x23 + random.below(9);
                let any = random.below(0x34);
                let scroll = 0x0d + random.below(8);
                let some = [any, any, window, scroll, 0x32, 0x18, 0x22, 0x04];
                let register = some[random.below(8) as usize];
                let [register, ..] = register.to_le_bytes();
                let old = self.0[0].painter().memory.registers[usize::from(register)];
                let at = |line: u32| line.min(224) as u16;
                self.write(at(line), register, random.byte());
                if random.below(2) == 0 {
                    line += random.below(40);
                    self.write(at(line), register, old);
                }
            }
        }

        /// Changes a few words of VRAM anywhere, and nothing else.
        fn disturb_vram(&mut self, random: &mut Random) {
            let screen = self.0[0].painter().memory.registers[0];
            self.write(0, 0x00, BLANK);
            for _ in 0..=random.below(8) {
                // Half of them in a map, because few of all words are.
                let map = 0x07 + random.below(4) as usize;
                let map = self.0[0].painter().memory.registers[map] & 0xfc;
                let page = if random.below(2) == 0 {
                    map | random.byte() & 3
                } else {
                    random.byte()
                };
                self.write(0, 0x16, random.byte());
                self.write(0, 0x17, page);
                // This moves the address on.
                let mut read = [[0; 9]; COUNT];
                let count = random.below(9) as usize;
                for (ppu, read) in self.0.iter_mut().zip(&mut read) {
                    ppu.read_run([0x39, 0x3a], &mut read[..count]);
                }
                assert_eq!(read, [read[0]; COUNT]);
                self.write(0, 0x18, random.byte());
                self.write(0, 0x19, random.byte());
            }
            self.write(0, 0x00, screen);
        }

        fn show_all_sprites(&mut self, all: bool) {
            for ppu in &mut self.0[..COUNT - 1] {
                ppu.show_all_sprites(all);
            }
        }

        /// Gives `$213E` of all.
        fn end_frame(&mut self, field: bool) -> [u8; COUNT] {
            self.0.each_mut().map(|ppu| {
                ppu.finish_frame();
                let limits = ppu.read(0x3e);
                ppu.start_frame(field);
                limits
            })
        }

        fn load_state(&mut self) {
            for ppu in &mut self.0 {
                let bytes = state_of(ppu);
                ppu.transfer(&mut State::load(&bytes));
            }
        }

        /// What was shown, by the first two. The painters that share a board must show the same.
        fn pictures(&mut self) -> [((u32, u32), Vec<u16>); 2] {
            let [plain, fast, free] = [0, 1, 3].map(|index: usize| {
                let (width, height, pixels) = self.0[index].finished().picture();
                let lines = pixels.as_chunks::<PITCH>().0[..height as usize].iter();
                let seen = lines.flat_map(|line| &line[..width as usize]);
                ((width, height), seen.copied().collect())
            });
            assert!(free == plain, "the painters that share a board");
            [plain, fast]
        }
    }

    fn state_of(ppu: &mut Ppu) -> Vec<u8> {
        let mut size = State::measure();
        ppu.transfer(&mut size);
        let mut bytes = vec![0; size.size()];
        ppu.transfer(&mut State::save(&mut bytes));
        bytes
    }

    /// Transfers of three channels to registers near each other, with bytes that come up often. Each second one
    /// differs from the one before only in its bytes.
    fn transfers_from(random: &mut Random, first: u32) -> Vec<Transfer> {
        let transfers = (0..3).flat_map(|_| {
            let mode = random.byte() & 7;
            let pattern = PATTERNS[usize::from(mode)];
            let most = 0x32 - u32::from(pattern.last());
            let [target, ..] = (first + random.below(4)).min(most).to_le_bytes();
            let channel = random.below(3) as usize;
            [(); 2].map(|()| Transfer {
                channel,
                target,
                mode,
                pattern,
                values: (random.below(1 << 16) * 0x1_0001) & 0x6363_6363,
            })
        });
        transfers.collect()
    }

    /// Some channels send what they have sent before, while the CPU and other channels write too. Gives how much
    /// was left out.
    fn send_again_and_again(seed: u32) -> u32 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9));
        let [mut some, mut all] = [Ppu::default(), Ppu::default()];
        // A quarter of them are near the fixed color.
        let first = random.below(0x44).min(0x32);
        let transfers = transfers_from(&mut random, first);
        let mut left_out = 0;
        let mut latch = None;
        let mut before = state_of(&mut all);
        for line in 1..200 {
            if random.below(6) == 0 {
                let (register, value) = (
                    (first + random.below(8)).min(0x32) as u8,
                    random.byte() & 0x63,
                );
                some.write(line, register, value);
                all.write(line, register, value);
                if matches!(register, 0x0d | 0x0e | 0x1b..=0x20) {
                    latch = Some(value);
                }
            }
            let transfer = &transfers[random.below(6) as usize];
            let is_new = some.write_together(line, transfer);
            left_out += u32::from(!is_new);
            for (offset, value) in transfer
                .pattern
                .offsets()
                .zip(transfer.values.to_le_bytes())
            {
                let register = transfer.target + offset;
                all.write(line, register, value);
                if matches!(register, 0x0d | 0x0e | 0x1b..=0x20) {
                    latch = Some(value);
                    assert!(
                        is_new || some.mode7_latch().is_some(),
                        "seed {seed}, line {line}"
                    );
                }
            }
            if !is_new && let Some(value) = some.mode7_latch() {
                assert_eq!(Some(value), latch, "seed {seed}, line {line}");
            }
            if random.below(8) == 0 {
                let states = [&mut some, &mut all].map(|ppu| {
                    // Each write draws the lines before it.
                    ppu.draw_before(line);
                    state_of(ppu)
                });
                assert!(states[0] == states[1], "seed {seed}, line {line}");
                if random.below(4) == 0 {
                    some.transfer(&mut State::load(&before));
                    all.transfer(&mut State::load(&before));
                }
                [before, _] = states;
            }
        }
        left_out
    }

    #[test]
    fn hdma_that_is_left_out_would_have_changed_nothing() {
        let left_out: u32 = parallel::map(&(1..500).collect::<Vec<u32>>(), |&seed| {
            send_again_and_again(seed)
        })
        .into_iter()
        .sum();
        assert!(left_out > 10_000, "{left_out}");
    }

    /// Plays 120 frames, some of them without a change. Gives how many had none.
    fn play(seed: u32) -> u32 {
        // Neighbours would begin with almost the same numbers.
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9));
        let mut all = All::new();
        all.fill(&mut random);
        // Every mode comes up.
        let [mode, ..] = seed.to_le_bytes();
        all.write(0, 0x05, random.byte() & 0xf0 | mode & 0x07);
        if random.below(4) != 0 {
            // Without what only the plain version draws.
            all.write(0, 0x30, random.byte() & 0xfe);
            all.write(0, 0x33, random.byte() & 0xfd);
        }
        let mut last = Vec::new();
        let mut repeated = 0;
        for frame in 0..120 {
            if random.below(3) == 0 {
                all.disturb(&mut random);
            }
            if random.below(3) == 0 {
                all.disturb_vram(&mut random);
            }
            if random.below(20) == 0 {
                all.load_state();
            }
            if random.below(20) == 0 {
                all.show_all_sprites(random.below(2) == 0);
            }
            let limits = all.end_frame(frame % 2 == 0);
            let [plain, fast] = all.pictures();
            assert!(plain == fast, "seed {seed}, frame {frame}: the picture");
            assert_eq!(
                limits, [limits[0]; COUNT],
                "seed {seed}, frame {frame}: $213E"
            );
            if !all.0[1].finished().take_changed() {
                assert!(fast.1 == last, "seed {seed}, frame {frame}: it did change");
                repeated += 1;
            }
            last = fast.1;
        }
        repeated
    }

    #[test]
    fn a_mosaic_can_grow_in_the_first_lines() {
        for mode in 0..8 {
            let mut all = All::new();
            all.fill(&mut Random(7));
            all.write(0, 0x05, mode);
            all.write(0, 0x06, 0x1f);
            // The last line of a block of two becomes one of 16.
            all.write(2, 0x06, 0xff);
            all.end_frame(false);
            let [plain, fast] = all.pictures();
            assert!(plain == fast, "mode {mode}");
        }
    }

    #[test]
    fn a_mosaic_has_blocks_of_every_size() {
        for (mode, size) in (0..8).flat_map(|mode| (0..16).map(move |size| (mode, size))) {
            let mut all = All::new();
            all.fill(&mut Random(13));
            // All layers, without what only the plain version draws.
            for (register, value) in [(0x2c, 0x1f), (0x30, 0), (0x33, 0)] {
                all.write(0, register, value);
            }
            all.write(0, 0x05, mode);
            all.write(0, 0x06, size << 4 | 0x0f);
            all.end_frame(false);
            let [plain, fast] = all.pictures();
            assert!(plain == fast, "mode {mode}, size {size}");
        }
    }

    /// Offset per tile. Bit 6 makes the tiles of the third background large, which holds the offsets.
    #[test]
    fn columns_move_in_another_way_after_a_change_of_the_mode_alone() {
        let modes = [0x02, 0x42, 0x04, 0x44, 0x06, 0x46];
        for (first, second) in modes.into_iter().flat_map(|a| modes.map(|b| (a, b))) {
            let mut all = All::new();
            all.fill(&mut Random(11));
            // All layers, without a mosaic or what only the plain version draws.
            for (register, value) in [(0x2c, 0x1f), (0x06, 0), (0x30, 0), (0x33, 0)] {
                all.write(0, register, value);
            }
            all.write(0, 0x05, first);
            all.write(100, 0x05, second);
            all.end_frame(false);
            let [plain, fast] = all.pictures();
            assert!(plain == fast, "mode {first:x}, then {second:x}");
        }
    }

    /// It is not drawn then, but what it reads there matters from now on.
    #[test]
    fn an_empty_background_can_move_to_another_empty_place() {
        let mut all = All::new();
        all.write(0, 0x00, BLANK);
        all.write(0, 0x15, 0x80);
        let write_word = |all: &mut All, address: u16, word: u16| {
            for (register, value) in (0x16..).zip([address, word].map(u16::to_le_bytes).concat()) {
                all.write(0, register, value);
            }
        };
        // Tile 1 has color 1, which is white. The map is at 0x400 and has only tile 0.
        for line in 0..8 {
            write_word(&mut all, 0x1010 + line, 0x00ff);
        }
        for (register, value) in [(0x21, 1), (0x22, 0xff), (0x22, 0x7f)] {
            all.write(0, register, value);
        }
        for (register, value) in [(0x05, 1), (0x07, 4), (0x0b, 1), (0x2c, 1), (0x00, 0x0f)] {
            all.write(0, register, value);
        }
        all.end_frame(false);
        assert!(all.0[1].finished().take_changed());
        // The rows from 16 on are in another part of VRAM.
        all.write(0, 0x0e, 128);
        all.write(0, 0x0e, 0);
        all.end_frame(false);
        assert!(!all.0[1].finished().take_changed());
        all.write(0, 0x00, BLANK);
        write_word(&mut all, 0x400 + 20 * 32, 1);
        all.write(0, 0x00, 0x0f);
        all.end_frame(false);
        assert!(all.0[1].finished().take_changed());
        let [plain, fast] = all.pictures();
        assert!(plain == fast);
        assert!(fast.1.contains(&0xffff));
    }

    /// A game that changes VRAM in every frame, but nothing that is seen. One background has its map at 0
    /// and its tiles from 0x1000 to 0x4fff.
    fn one_background() -> All {
        let mut all = All::new();
        all.fill(&mut Random(17));
        let settings = [
            (0x05, 1),
            (0x07, 0),
            (0x0b, 1),
            (0x2c, 1),
            (0x30, 0),
            (0x33, 0),
        ];
        for (register, value) in settings {
            all.write(0, register, value);
        }
        all
    }

    /// Gives whether the picture has changed.
    fn play_frame(all: &mut All, frame: u8, moves: bool) -> bool {
        if moves {
            all.write(0, 0x0d, frame);
        }
        all.write(0, 0x00, BLANK);
        for (register, value) in [(0x16, 0), (0x17, 0x70), (0x18, frame), (0x19, 0)] {
            all.write(0, register, value);
        }
        all.write(0, 0x00, 0x0f);
        all.end_frame(false);
        all.0[1].finished().take_changed()
    }

    /// Turns the sprites on and everything else off, with so many in line 101 and none in most others.
    fn write_sprites(all: &mut All, count: u8) {
        for (register, value) in [(0x2c, 0x10), (0x01, 0), (0x02, 0), (0x03, 0), (0x06, 0)] {
            all.write(0, register, value);
        }
        for sprite in 0..128 {
            let y = if sprite < count { 100 } else { 0xf0 };
            for value in [2 * sprite, y, 0, 0] {
                all.write(0, 0x04, value);
            }
        }
        for _ in 0..32 {
            all.write(0, 0x04, 0);
        }
    }

    #[test]
    fn a_frame_may_begin_before_the_last_one_has_ended() {
        let mut all = one_background();
        for frame in 0..20 {
            for ppu in &mut all.0 {
                ppu.draw_before(100 + frame);
                ppu.start_frame(false);
            }
        }
        all.end_frame(false);
        let [plain, fast] = all.pictures();
        assert!(plain == fast);
    }

    #[test]
    fn too_many_sprites_in_a_few_lines_are_seen_again_in_a_picture_that_stays() {
        let mut all = one_background();
        write_sprites(&mut all, 40);
        for frame in 0..5 {
            let limits = all.end_frame(false);
            assert_eq!(
                limits.map(|bits| bits & 0x40),
                [0x40; COUNT],
                "frame {frame}"
            );
            assert_eq!(limits, [limits[0]; COUNT], "frame {frame}");
        }
    }

    #[test]
    fn all_sprites_of_a_line_are_seen_with_the_option() {
        // 40 sprites of one tile, then 20 of two. Each is two pixels further right.
        for (size, count, [usual, whole]) in [(0, 40, [70, 86]), (0x60, 20, [48, 54])] {
            let mut all = one_background();
            write_sprites(&mut all, count);
            all.write(0, 0x01, size);
            // No windows and no color math.
            for register in (0x23..0x2c).chain(0x2e..0x32) {
                all.write(0, register, 0);
            }
            // The first tiles and all colors are white.
            all.write(0, 0x00, BLANK);
            all.write(0, 0x15, 0x80);
            for register in [0x16, 0x17] {
                all.write(0, register, 0);
            }
            for _ in 0..0x400 {
                all.write(0, 0x18, 0xff);
                all.write(0, 0x19, 0xff);
            }
            all.write(0, 0x21, 1);
            for _ in 2..512 {
                all.write(0, 0x22, 0x7f);
            }
            all.write(0, 0x00, 0x0f);
            for (shows_all, expected) in [(false, usual), (true, whole), (false, usual)] {
                all.show_all_sprites(shows_all);
                let limits = all.end_frame(false);
                assert_eq!(limits, [limits[0]; COUNT]);
                assert_ne!(limits[0] & 0xc0, 0);
                let [plain, fast] = all.pictures();
                assert!(plain == fast);
                let line = &plain.1[100 * 256..][..256];
                let seen = line.iter().filter(|&&color| color != line[255]).count();
                assert_eq!(seen, expected, "size {size:x}, {shows_all}");
            }
        }
    }

    #[test]
    fn a_sprite_goes_away_in_a_picture_with_two_fields() {
        let mut all = one_background();
        all.write(0, 0x33, 1);
        for frame in 0..12 {
            write_sprites(&mut all, if frame < 6 { 5 } else { 0 });
            all.end_frame(frame % 2 == 0);
            let [plain, fast] = all.pictures();
            assert!(plain == fast, "frame {frame}");
        }
    }

    #[test]
    fn a_picture_that_moves_in_each_third_frame_is_drawn_only_then() {
        let mut all = one_background();
        for frame in 0..60 {
            let moves = frame % 3 == 0;
            assert_eq!(play_frame(&mut all, frame, moves), moves, "frame {frame}");
        }
    }

    /// What the lines read is not noted any more after many frames that move. That must not stay so.
    #[test]
    fn a_picture_that_moves_less_often_from_now_on_is_soon_drawn_only_then() {
        for often in 2..=4 {
            let mut all = one_background();
            for frame in 0..100 {
                assert!(play_frame(&mut all, frame, true));
            }
            for frame in 100..160 {
                let moves = frame % often == 0;
                let has_changed = play_frame(&mut all, frame, moves);
                let is_known = frame >= 100 + 4 * often;
                assert!(
                    has_changed == moves || !is_known,
                    "frame {frame}, one of {often} moves"
                );
            }
        }
    }

    #[test]
    fn lines_that_stay_as_they_are_look_as_if_drawn_again() {
        let repeated: u32 = std::thread::scope(|scope| {
            let games: Vec<_> = (1..=80)
                .map(|seed| scope.spawn(move || play(seed)))
                .collect();
            games
                .into_iter()
                .map(|game| game.join().expect("a game failed"))
                .sum()
        });
        assert!(
            repeated > 800,
            "only {repeated} of 9600 frames were the same"
        );
    }
}
