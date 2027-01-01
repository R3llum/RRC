//! What each of the eight video modes shows, and in which order.
//!
//! Priorities follow ares, `ares/sfc/ppu-performance/io.cpp` (`updateVideoMode`) at e4500a5.
//! Copyright (c) 2004-2025 ares team, Near et al (ISC).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Off,
    /// Tiles with this many bits for each pixel.
    Tiles(u8),
    Mode7,
    /// The second background of Mode 7: bit 7 of a pixel is its priority.
    Mode7Extra,
}

pub struct Mode {
    pub layers: [Layer; 4],
    /// The priority of each background, for tiles with the priority bit off and on.
    pub backgrounds: [[u8; 2]; 4],
    pub sprites: [u8; 4],
    /// Two pixels where the others have one.
    pub hires: bool,
    /// The third background moves the columns of the others.
    pub offset_per_tile: bool,
}

const fn mode(layers: [Layer; 4], backgrounds: [[u8; 2]; 4], sprites: [u8; 4]) -> Mode {
    Mode {
        layers,
        backgrounds,
        sprites,
        hires: false,
        offset_per_tile: false,
    }
}

use Layer::{Mode7, Mode7Extra, Off, Tiles};

const PAIR: [[u8; 2]; 4] = [[3, 7], [1, 5], [0, 0], [0, 0]];
const BETWEEN: [u8; 4] = [2, 4, 6, 8];

static MODES: [Mode; 8] = [
    mode(
        [Tiles(2); 4],
        [[8, 11], [7, 10], [2, 5], [1, 4]],
        [3, 6, 9, 12],
    ),
    mode(
        [Tiles(4), Tiles(4), Tiles(2), Off],
        [[6, 9], [5, 8], [1, 3], [0, 0]],
        [2, 4, 7, 10],
    ),
    Mode {
        offset_per_tile: true,
        ..mode([Tiles(4), Tiles(4), Off, Off], PAIR, BETWEEN)
    },
    mode([Tiles(8), Tiles(4), Off, Off], PAIR, BETWEEN),
    Mode {
        offset_per_tile: true,
        ..mode([Tiles(8), Tiles(2), Off, Off], PAIR, BETWEEN)
    },
    Mode {
        hires: true,
        ..mode([Tiles(4), Tiles(2), Off, Off], PAIR, BETWEEN)
    },
    Mode {
        hires: true,
        offset_per_tile: true,
        ..mode(
            [Tiles(4), Off, Off, Off],
            [[2, 5], [0, 0], [0, 0], [0, 0]],
            [1, 3, 4, 6],
        )
    },
    mode(
        [Mode7, Off, Off, Off],
        [[2, 2], [0, 0], [0, 0], [0, 0]],
        [1, 3, 4, 5],
    ),
];

/// Mode 1 with the third background in front.
static MODE_1_FRONT: Mode = mode(
    [Tiles(4), Tiles(4), Tiles(2), Off],
    [[5, 8], [4, 7], [1, 10], [0, 0]],
    [2, 3, 6, 9],
);

/// Mode 7 with its second background.
static MODE_7_EXTRA: Mode = mode(
    [Mode7, Mode7Extra, Off, Off],
    [[3, 3], [1, 5], [0, 0], [0, 0]],
    [2, 4, 6, 7],
);

/// The mode that `$2105` and `$2133` ask for.
pub fn current(bgmode: u8, setini: u8) -> &'static Mode {
    match bgmode & 0x0f {
        0x09 => &MODE_1_FRONT,
        0x07 | 0x0f if setini & 0x40 != 0 => &MODE_7_EXTRA,
        _ => &MODES[usize::from(bgmode & 7)],
    }
}
