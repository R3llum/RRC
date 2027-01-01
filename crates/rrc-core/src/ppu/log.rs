//! What the painters shall do, in order.

use crate::lend;

#[derive(Clone, Copy, Debug)]
pub enum Order {
    Write {
        /// The first line that it changes. 0 during vertical blank.
        line: u16,
        register: u8,
        value: u8,
    },
    /// Writes the next `length` of `Log::bytes` to these registers in turn.
    Run {
        line: u16,
        registers: [u8; 2],
        length: u16,
    },
    /// As `Memory::set_latch`.
    Latch {
        latch: u8,
        value: u8,
    },
    /// The game read these registers in turn, which moves addresses on.
    Read {
        registers: [u8; 2],
        length: u16,
    },
    /// No write changes the lines before this one any more.
    DrawBefore(u16),
    /// Vertical blank begins.
    EndPicture,
    StartFrame {
        field: bool,
    },
    /// Whether nobody sees the pictures from now on.
    Hide(bool),
    ShowAllSprites(bool),
}

#[derive(Default)]
pub struct Log {
    pub orders: Vec<Order>,
    /// What the runs write.
    pub bytes: Vec<u8>,
}

impl Log {
    /// Notes a write. One that goes on where the last one ended makes a run of them, which is much less
    /// work for a painter.
    #[allow(
        clippy::inline_always,
        reason = "two parts of the bus use it, and most writes need only the short way"
    )]
    #[inline(always)]
    pub fn write(&mut self, line: u16, register: u8, value: u8) {
        // The registers through which much is written: VRAM, the palette and the sprites.
        if matches!(register, 0x04 | 0x18 | 0x19 | 0x22) && self.goes_on(line, register) {
            self.bytes.push(value);
        } else {
            self.orders.push(Order::Write {
                line,
                register,
                value,
            });
        }
    }

    /// Notes writes to two registers in turn, which may be the same: at most `u16::MAX` bytes.
    #[inline]
    pub fn write_run(&mut self, line: u16, registers: [u8; 2], bytes: &[u8]) {
        let more = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
        let goes_on = self.next_registers(line) == Some(registers);
        if let Some(Order::Run { length, .. }) = self.orders.last_mut()
            && goes_on
            && let Some(both) = length.checked_add(more)
        {
            *length = both;
        } else {
            self.orders.push(Order::Run {
                line,
                registers,
                length: more,
            });
        }
        self.bytes.extend_from_slice(bytes);
    }

    /// Where the next two bytes go if they make the last run longer. `None` if that is no run in this line.
    pub fn next_registers(&self, line: u16) -> Option<[u8; 2]> {
        match self.orders.last() {
            Some(&Order::Run {
                line: same,
                registers: [first, second],
                length,
            }) if same == line => Some(if length & 1 == 0 {
                [first, second]
            } else {
                [second, first]
            }),
            _ => None,
        }
    }

    /// Whether the last order is a run now that has one byte more.
    fn goes_on(&mut self, line: u16, register: u8) -> bool {
        match self.orders.last_mut() {
            Some(Order::Run {
                line: same,
                registers,
                length,
            }) => {
                let fits = *same == line
                    && registers[usize::from(*length & 1)] == register
                    && *length < u16::MAX;
                *length += u16::from(fits);
                fits
            }
            Some(last) => {
                let Order::Write {
                    line: same,
                    register: first,
                    value,
                } = *last
                else {
                    return false;
                };
                // A word goes to VRAM through both registers, and some games write only one half of each.
                let is_other_half = first ^ register == 1 && register >> 1 == 0x18 >> 1;
                if same != line || first != register && !is_other_half {
                    return false;
                }
                self.bytes.push(value);
                *last = Order::Run {
                    line,
                    registers: [first, register],
                    length: 2,
                };
                true
            }
            None => false,
        }
    }

    pub fn copy(&mut self, newer: &Self) {
        self.orders.extend_from_slice(&newer.orders);
        self.bytes.extend_from_slice(&newer.bytes);
    }
}

impl lend::Log for Log {
    fn with_room() -> Self {
        Self {
            orders: lend::Log::with_room(),
            bytes: lend::Log::with_room(),
        }
    }

    fn is_empty(&self) -> bool {
        self.orders.is_empty()
    }

    fn append(&mut self, newer: &mut Self) {
        if self.orders.is_empty() {
            std::mem::swap(self, newer);
        } else {
            self.orders.append(&mut newer.orders);
            self.bytes.append(&mut newer.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes these values, and gives what a painter would write, and the number of orders.
    fn write(writes: &[(u16, u8, u8)]) -> (Vec<(u16, u8, u8)>, usize) {
        let mut log = Log::default();
        for &(line, register, value) in writes {
            log.write(line, register, value);
        }
        (written(&log), log.orders.len())
    }

    /// What a painter would write.
    fn written(log: &Log) -> Vec<(u16, u8, u8)> {
        let mut bytes = log.bytes.iter();
        let mut result = Vec::new();
        for order in &log.orders {
            match *order {
                Order::Write {
                    line,
                    register,
                    value,
                } => result.push((line, register, value)),
                Order::Run {
                    line,
                    registers,
                    length,
                } => {
                    let run = bytes.by_ref().take(length.into());
                    let both = registers.into_iter().cycle().zip(run);
                    result.extend(both.map(|(register, &value)| (line, register, value)));
                }
                Order::Latch { .. }
                | Order::Read { .. }
                | Order::DrawBefore(_)
                | Order::EndPicture
                | Order::StartFrame { .. }
                | Order::Hide(_)
                | Order::ShowAllSprites(_) => panic!("nobody asked for {order:?}"),
            }
        }
        assert!(bytes.next().is_none(), "a byte belongs to no order");
        result
    }

    #[test]
    fn writes_that_go_on_become_a_run() {
        let count = |registers: &[u8]| {
            let writes: Vec<_> = (0..)
                .zip(registers)
                .map(|(value, &at)| (0, at, value))
                .collect();
            let (result, count) = write(&writes);
            assert_eq!(result, writes);
            count
        };
        assert_eq!(count(&[0x18, 0x19, 0x18, 0x19, 0x18]), 1);
        assert_eq!(count(&[0x19, 0x18, 0x19]), 1);
        assert_eq!(count(&[0x22, 0x22, 0x22, 0x04, 0x04]), 2);
        // Only the low halves of words, then only the high ones.
        assert_eq!(count(&[0x18, 0x18, 0x19, 0x19]), 2);
        assert_eq!(count(&[0x19, 0x19, 0x19, 0x18, 0x19]), 2);
        assert_eq!(count(&[0x18, 0x19, 0x16, 0x18, 0x19]), 3);
        assert_eq!(count(&[0x0d, 0x0d]), 2);
    }

    #[test]
    fn a_word_is_two_writes() {
        let mut logs = [Log::default(), Log::default()];
        let lines = std::iter::repeat_n(0, 0x1_0001).chain([1, 1, 2]);
        for (line, value) in lines.zip((0..=u16::MAX).cycle()) {
            let [low, high] = u16::to_le_bytes(value);
            logs[0].write(line, 0x18, low);
            logs[0].write(line, 0x19, high);
            logs[1].write_run(line, [0x18, 0x19], &value.to_le_bytes());
        }
        // After a single byte another order begins.
        let [bytes, words] = &mut logs;
        for (register, value) in [(0x18, 5), (0x18, 0x34), (0x19, 0x12)] {
            bytes.write(2, register, value);
        }
        words.write(2, 0x18, 5);
        words.write_run(2, [0x18, 0x19], &[0x34, 0x12]);
        // Halves go on where the last run ended.
        for (line, registers, values) in [
            (2, [0x18, 0x19], [1].as_slice()),
            (2, [0x19, 0x18], &[2, 3]),
            (2, [0x18, 0x19], &[4]),
            (2, [0x19, 0x19], &[5, 6, 7]),
            (2, [0x19, 0x19], &[8]),
            (3, [0x19, 0x19], &[9]),
        ] {
            for (&value, register) in values.iter().zip(registers.into_iter().cycle()) {
                bytes.write(line, register, value);
            }
            words.write_run(line, registers, values);
        }
        assert!(logs[1].orders.len() < 12);
        let [bytes, words] = logs.map(|log| written(&log));
        assert_eq!(bytes, words);
    }

    #[test]
    fn a_run_ends_with_its_line_and_its_length() {
        let writes = [
            (3, 0x22, 1),
            (3, 0x22, 2),
            (4, 0x22, 3),
            (4, 0x22, 4),
            (5, 0x22, 5),
        ];
        assert_eq!(write(&writes), (writes.to_vec(), 3));
        let many = vec![(0, 0x22, 7); 0x1_0004];
        assert_eq!(write(&many), (many, 2));
    }
}
