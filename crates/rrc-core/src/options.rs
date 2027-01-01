//! What the player can choose.

/// The core options that change how a game runs or looks. All are off at first, so that it is as on the console.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Gives a frame more time when its work does not fit. Section 2.4 of DESIGN.md.
    pub reduce_slowdown: bool,
    /// Draws all sprites of a line. Section 7.1.
    pub reduce_flicker: bool,
    /// Section 7.3.
    pub super_fx_speed: SuperFxSpeed,
}

/// How many clocks the Super FX gets in the time of the console.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SuperFxSpeed {
    #[default]
    Usual,
    /// Half as many again.
    Faster,
    /// Twice as many.
    Double,
}
