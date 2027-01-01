//! What HDMA has written that the painters still hold. In most lines a channel sends the same bytes to the same
//! registers as in the line before, and then no painter needs to hear of it.

use super::log::Order;
use crate::bits::{low_byte, low_word};

/// What a transfer adds to its register for each byte.
#[derive(Clone, Copy, Default)]
pub struct Pattern {
    offsets: [u8; 4],
    length: u8,
    /// The largest one.
    last: u8,
    /// This shifts the bytes of a transfer to the top.
    shift: u8,
}

impl Pattern {
    const fn new(offsets: [u8; 4], length: u8) -> Self {
        Self {
            offsets,
            length,
            last: offsets[length as usize - 1],
            shift: 32 - 8 * length,
        }
    }

    pub const fn shift(self) -> u8 {
        self.shift
    }

    pub const fn length(self) -> u8 {
        self.length
    }

    pub const fn last(self) -> u8 {
        self.last
    }

    /// The last byte of a transfer.
    pub const fn last_of(self, values: u32) -> u8 {
        let [.., last] = self.at_the_top(values).to_le_bytes();
        last
    }

    /// The bytes of a transfer without those that do not count.
    pub const fn at_the_top(self, values: u32) -> u32 {
        values << (self.shift & 31)
    }

    /// What it adds for the byte at this position of a longer transfer.
    pub fn offset(self, position: usize) -> u8 {
        // Each pattern fills all four when it is repeated.
        self.offsets[position % 4]
    }

    pub fn all(&self) -> &[u8] {
        &self.offsets[..usize::from(self.length)]
    }

    /// What it adds for each byte, and something after those.
    pub const fn four(self) -> [u8; 4] {
        self.offsets
    }

    pub fn offsets(self) -> impl Iterator<Item = u8> {
        self.offsets.into_iter().take(self.length.into())
    }
}

/// For each transfer mode.
pub static PATTERNS: [Pattern; 8] = [
    Pattern::new([0, 0, 0, 0], 1),
    Pattern::new([0, 1, 0, 1], 2),
    Pattern::new([0, 0, 0, 0], 2),
    Pattern::new([0, 0, 1, 1], 4),
    Pattern::new([0, 1, 2, 3], 4),
    Pattern::new([0, 1, 0, 1], 4),
    Pattern::new([0, 0, 0, 0], 2),
    Pattern::new([0, 0, 1, 1], 4),
];

/// What fills the latches of the scroll registers, of the horizontal ones among them, and that of Mode 7.
type Latches = [Option<u8>; 3];

/// One line of HDMA.
#[derive(Clone, Copy)]
pub struct Transfer {
    pub channel: usize,
    /// `$2100` + this is the first register.
    pub target: u8,
    pub mode: u8,
    /// That of the mode.
    pub pattern: Pattern,
    /// The bytes, the first one lowest. Those after the pattern do not count.
    pub values: u32,
}

/// What `Held::go_on` finds out.
#[derive(Clone, Copy)]
pub struct Next {
    pub target: u8,
    pub pattern: Pattern,
    /// It must be noted.
    pub is_new: bool,
    /// If it is not new, there is nothing at all to do for it.
    pub is_simple: bool,
}

#[derive(Default)]
pub struct Held {
    /// The last transfer of each channel.
    sent: [Sent; 8],
    /// The bit of the channel that wrote each register last. No bit for anything else. The three parts of the
    /// fixed color have places of their own, from that of its register on: those after it are never settled.
    writers: Writers,
    /// What the transfers that were left out would have put into the latches.
    latches: Latches,
    has_latches: bool,
    /// The channels whose settings are still those of their last transfer. They can go on with `go_on`.
    pub holding: u8,
    /// Nobody has written a register since somebody set this, apart from HDMA.
    pub is_the_same: bool,
}

/// The upper three bits of a byte tell which parts of the color get the rest. Games often use a channel for
/// each part.
const FIXED_COLOR: u8 = 0x32;
const PARTS: usize = 3;

struct Writers([u8; 0x40]);

impl Default for Writers {
    fn default() -> Self {
        Self([0; 0x40])
    }
}

/// The last transfer of a channel. Most of it stays the same as long as the target and the mode do.
#[derive(Clone, Copy, Default)]
struct Sent {
    /// Both of these.
    place: u32,
    values: u32,
    /// The same bytes again change nothing, if nobody else wrote these registers.
    is_settled: bool,
    /// The places of the writers that it changes, a byte for each. The first one is that of the target.
    registers: u64,
    /// What they are after it.
    writers: u64,
    /// The fixed color is among them.
    has_color: bool,
    /// The same bytes again need nothing at all.
    is_simple: bool,
    /// The byte that each latch gets last.
    latches: Latches,
    has_latches: bool,
    target: u8,
    pattern: Pattern,
}

/// The byte at a position, from the lowest one on.
const fn byte_of(values: u32, position: u8) -> u8 {
    low_byte(low_word(values >> (8 * position)))
}

/// A register joins its byte with the one before it, which a latch has kept.
const fn has_latch(register: u8) -> bool {
    matches!(register, 0x0d..=0x14 | 0x1b..=0x20)
}

/// Whether the same transfer again changes nothing in a register. `twice`: it gets two bytes each time.
const fn is_settled(register: u8, twice: bool) -> bool {
    match register {
        // The mosaic begins anew when its size was 0.
        0x06 => !twice,
        // These move an address on.
        0x02..=0x04 | 0x16..=0x19 | 0x21 | 0x22 => false,
        _ => register < 0x33 && (twice || !has_latch(register)),
    }
}

impl Sent {
    /// The first transfer to a place. This takes no `Transfer`, which would have to be in memory then.
    #[cold]
    fn new(channel: usize, place: u32, pattern: Pattern, values: u32) -> Self {
        let [target, ..] = place.to_le_bytes();
        let last = pattern.last;
        let twice = last + 1 < pattern.length;
        let mut latches = Latches::default();
        let mut registers = 0;
        let values_in_order = values >> (32 - 8 * u32::from(pattern.length));
        for (offset, byte) in pattern.offsets().zip(0..) {
            let register = target + offset;
            let places = if register == FIXED_COLOR {
                let parts = byte_of(values_in_order, byte) >> 5;
                let all = (0..PARTS).filter(|part| parts >> part & 1 != 0);
                all.fold(0, |all, part| all | 0xff << (8 * part))
            } else {
                0xff
            };
            registers |= places << (8 * offset);
            let is_scroll = matches!(register, 0x0d..=0x14);
            let gets_it = [
                is_scroll,
                is_scroll && register & 1 != 0,
                matches!(register, 0x0d | 0x0e | 0x1b..=0x20),
            ];
            for (latch, _) in latches
                .iter_mut()
                .zip(gets_it)
                .filter(|(_, gets_it)| *gets_it)
            {
                *latch = Some(byte);
            }
        }
        let is_settled = (0..=last).all(|offset| is_settled(target + offset, twice));
        let has_latches = latches != Latches::default();
        Self {
            place,
            values,
            is_settled,
            is_simple: is_settled && !has_latches,
            registers,
            writers: (0x0101_0101_0101_0101 << channel) & registers,
            has_color: (target..=target + last).contains(&FIXED_COLOR),
            latches,
            has_latches,
            target,
            pattern,
        }
    }
}

impl Held {
    /// Whether the painters hold what a transfer writes. If not, it must be noted, and they hold it from then on.
    #[inline]
    pub fn has(&mut self, transfer: &Transfer) -> bool {
        // Never 0, which stands for no transfer.
        let place = u32::from_le_bytes([transfer.target, transfer.mode, 1, 0]);
        let values = transfer.pattern.at_the_top(transfer.values);
        let sent = &mut self.sent[transfer.channel];
        let is_new = sent.place != place;
        let is_other = is_new || sent.values != values;
        // Other bytes may go to other parts of the fixed color.
        if is_new || is_other && sent.has_color {
            *sent = Sent::new(transfer.channel, place, transfer.pattern, values);
        }
        let writers = self.writers.0[usize::from(transfer.target)..].first_chunk_mut();
        let Some(writers) = writers else {
            return false;
        };
        let before = u64::from_le_bytes(*writers);
        let is_same = !is_other && sent.is_settled && before & sent.registers == sent.writers;
        self.holding |= 1 << transfer.channel;
        if is_same {
            self.keep_latches(transfer.channel, transfer.values);
        } else {
            sent.values = values;
            *writers = (before & !sent.registers | sent.writers).to_le_bytes();
        }
        is_same
    }

    /// The transfer that a channel sent last was left out this time.
    #[inline]
    fn keep_latches(&mut self, channel: usize, bytes: u32) {
        let sent = &self.sent[channel];
        if sent.has_latches {
            for (latch, byte) in self.latches.iter_mut().zip(sent.latches) {
                if let Some(byte) = byte {
                    *latch = Some(byte_of(bytes, byte));
                }
            }
            self.has_latches = true;
        }
    }

    /// The last transfer of a channel, if it wrote its registers last and has the same settings.
    #[inline]
    fn last(&self, channel: usize) -> Option<&Sent> {
        let sent = &self.sent[channel];
        let writers = self.writers.0[usize::from(sent.target & 0x3f)..].first_chunk()?;
        let is_last = u64::from_le_bytes(*writers) & sent.registers == sent.writers;
        (is_last && self.holding >> channel & 1 != 0).then_some(sent)
    }

    /// The same as `has` when only the bytes can differ from the last transfer of this channel. None, with nothing
    /// done, if there is more to find out.
    #[inline]
    pub fn go_on(&mut self, channel: usize, bytes: u32, is_late: bool) -> Option<Next> {
        let sent = self.last(channel)?;
        let (target, pattern, values) = (sent.target, sent.pattern, sent.pattern.at_the_top(bytes));
        let next = Next {
            target,
            pattern,
            is_new: sent.values != values || !sent.is_settled,
            is_simple: sent.is_simple,
        };
        if next.is_new {
            // Other bytes may go to other parts of the fixed color.
            if is_late || sent.has_color {
                return None;
            }
            self.sent[channel].values = values;
        } else if !next.is_simple {
            self.keep_latches(channel, bytes);
        }
        Some(next)
    }

    /// Somebody else writes a register. True when the latches must come first.
    #[inline]
    pub fn write(&mut self, register: u8) -> bool {
        self.is_the_same = false;
        if register == FIXED_COLOR {
            self.writers.0[usize::from(FIXED_COLOR)..][..PARTS].fill(0);
        }
        self.writers.0[usize::from(register & 0x3f)] = 0;
        self.has_latches && has_latch(register)
    }

    /// The byte in the latch of Mode 7, if a transfer that was left out would have put it there.
    pub const fn mode7_latch(&self) -> Option<u8> {
        self.latches[2]
    }

    pub const fn has_latches(&self) -> bool {
        self.has_latches
    }

    /// The orders that fill the latches.
    pub fn take_latches(&mut self) -> impl Iterator<Item = Order> {
        self.has_latches = false;
        let all = (0..).zip(std::mem::take(&mut self.latches));
        all.filter_map(|(latch, value)| value.map(|value| Order::Latch { latch, value }))
    }
}
