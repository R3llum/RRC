//! Lines in which HDMA sends the same bytes to the same registers as in the line before, on all channels. Some games
//! have nearly nothing else. It is then enough to compare the bytes, and nobody has to hear of them.

use super::SnesBus;
use super::dma::{BYTE, LONGEST};
use crate::bits::long;

/// What one channel sends.
#[derive(Clone, Copy, Default)]
struct Sent {
    /// The bytes, without those that do not count, which this shifts out.
    values: u32,
    shift: u8,
    length: u16,
    bank: u8,
    channel: u8,
    is_indirect: bool,
}

/// The line before, if its HDMA changed nothing.
#[derive(Default)]
pub struct Line {
    /// The channels that sent something, one bit for each. 0 when nothing is known.
    channels: u8,
    /// The byte that stays on the bus.
    open_bus: u8,
    count: usize,
    sent: [Sent; 8],
    /// How long all of it takes.
    time: u64,
}

impl Line {
    pub const fn forget(&mut self) {
        self.channels = 0;
    }

    #[cfg(test)]
    pub const fn is_known(&self) -> bool {
        self.channels != 0
    }
}

impl SnesBus {
    /// Sends what these channels have for this line, if that is the same as in the line before. False, with nothing
    /// done, if it may not be.
    #[inline]
    pub(super) fn send_again(&mut self, channels: u8) -> bool {
        let line = &self.dma.line_before;
        if line.channels != channels || !self.ppu.holds(channels) {
            return false;
        }
        let all = &line.sent[..line.count.min(8)];
        for (at, sent) in all.iter().enumerate() {
            let channel = &mut self.dma.channels[usize::from(sent.channel & 7)];
            let position = &mut channel.positions[usize::from(sent.is_indirect)];
            let rest = self.space.rest_of_page(long(sent.bank, *position));
            let bytes = rest.and_then(|bytes| bytes.first_chunk::<LONGEST>());
            if bytes.map(|&bytes| u32::from_le_bytes(bytes) << sent.shift) != Some(sent.values) {
                // The latches must get the bytes of all channels in their order, so it begins anew.
                for sent in &all[..at] {
                    let channel = &mut self.dma.channels[usize::from(sent.channel & 7)];
                    let position = &mut channel.positions[usize::from(sent.is_indirect)];
                    *position = position.wrapping_sub(sent.length);
                }
                return false;
            }
            *position = position.wrapping_add(sent.length);
        }
        self.open_bus = line.open_bus;
        self.clock.now += line.time;
        true
    }

    /// These channels have just sent something that changed nothing, and moved on.
    #[inline(never)]
    pub(super) fn note_line(&mut self, channels: u8) {
        let mut line = Line {
            channels,
            open_bus: self.open_bus,
            ..Line::default()
        };
        for (index, place) in (0..8)
            .filter(|index| channels >> index & 1 != 0)
            .zip(&mut line.sent)
        {
            let channel = &self.dma.channels[usize::from(index)];
            let (pattern, (bank, is_indirect)) = (channel.pattern(), channel.data);
            let length = u16::from(pattern.length());
            let from = channel.positions[usize::from(is_indirect)].wrapping_sub(length);
            let rest = self.space.rest_of_page(long(bank, from));
            let Some(&bytes) = rest.and_then(|bytes| bytes.first_chunk::<LONGEST>()) else {
                self.dma.line_before.forget();
                return;
            };
            *place = Sent {
                values: pattern.at_the_top(u32::from_le_bytes(bytes)),
                shift: pattern.shift(),
                length,
                bank,
                channel: index,
                is_indirect,
            };
            line.count += 1;
            line.time += BYTE * u64::from(length);
        }
        self.dma.line_before = line;
        self.ppu.start_holding();
    }
}
