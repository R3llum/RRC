//! Buttons pressed by nobody: random, but the same for the same seed.

const START: u16 = 0x1000;
/// Every button but Select and Start.
const PLAY: u16 = 0xcff0;
/// How long a set of buttons is held, in frames.
const HOLD: u32 = 12;

/// A player who presses Start now and then, and other buttons all the time.
pub struct Player {
    random: u64,
    frame: u32,
    held: [u16; 2],
}

impl Player {
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            random: seed ^ 0x9e37_79b9_7f4a_7c15,
            frame: 0,
            held: [0; 2],
        }
    }

    /// xorshift64, by George Marsaglia.
    const fn next_random(&mut self) -> u64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random
    }

    /// The buttons of the next frame, in the order of the hardware.
    pub fn next_frame(&mut self) -> [u16; 2] {
        if self.frame.is_multiple_of(HOLD) {
            let start = match self.frame / HOLD % 10 {
                0 => START,
                _ => 0,
            };
            let mut buttons = || {
                let [one, two, three, four, ..] = self.next_random().to_le_bytes();
                // Half of the bits in half of the presses: about three buttons at a time.
                u16::from_le_bytes([one & two, three & four]) & PLAY
            };
            self.held = [buttons() | start, buttons()];
        }
        self.frame += 1;
        self.held
    }
}

/// Random programs for tests.
#[cfg(test)]
impl Player {
    pub fn below(&mut self, end: u32) -> u32 {
        u32::try_from(self.next_random() % u64::from(end)).unwrap_or_default()
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        let end = u32::try_from(from.len()).unwrap_or_default();
        from[self.below(end) as usize]
    }
}
