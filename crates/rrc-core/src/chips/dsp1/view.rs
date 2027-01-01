//! The commands of the DSP-1 for a flat ground that is seen from above at an angle, and for objects
//! that stand on it.
//!
//! The game sets the camera once a frame (`View::new`). Then it asks for the matrix of mode 7 in each
//! line (`raster`), for the ground under a point of the screen (`target`), and for the place of an
//! object on the screen (`project`).

use super::number::{ONE, Scaled, cos, dot, sin, times, wrap};
use crate::state::{Field, State};

/// How far the camera can turn towards the horizon, for each exponent of its height. Beyond that
/// numbers would become too large, so the picture is moved instead.
const LIMITS: [i32; 16] = [
    0x38b4, 0x38b7, 0x38ba, 0x38be, 0x38c0, 0x38c4, 0x38c7, 0x38ca, 0x38ce, 0x38d0, 0x38d4, 0x38d7,
    0x38da, 0x38dd, 0x38e0, 0x38e4,
];

/// A camera, and what is worked out for it in advance.
#[derive(Clone, Debug, Default)]
pub struct View {
    eye: [i32; 3],
    /// Unit vectors to the right, down on the screen, and from the screen to the eye.
    right: [i32; 3],
    down: [i32; 3],
    out: [i32; 3],
    /// From the eye to the screen.
    distance: i32,
    height: Scaled,
    azimuth_sin: i32,
    azimuth_cos: i32,
    zenith_sin: i32,
    /// The line on the screen that the ground never reaches, times the sine.
    horizon: i32,
    /// `1 / cos` of the zenith angle, and the same after the correction near the horizon.
    secant: Scaled,
    raster_secant: Scaled,
    /// The point of the ground in the middle of the screen.
    center: [i32; 2],
}

impl View {
    /// Command 02: the camera looks at `focus` from `focus_distance`. The answers are the line of the
    /// middle, the line of the horizon, and the ground in the middle of the screen.
    #[must_use]
    pub fn new(input: &[i32; 7]) -> (Self, [i32; 4]) {
        let &[x, y, z, focus_distance, distance, azimuth, zenith] = input;
        let (azimuth_sin, azimuth_cos) = (sin(azimuth), cos(azimuth));
        let (zenith_sin, zenith_cos) = (sin(zenith), cos(zenith));
        let out = [
            times(zenith_sin, -azimuth_sin),
            times(zenith_sin, azimuth_cos),
            times(zenith_cos, ONE),
        ];
        let focus = [x, y, z];
        let middle: [i32; 3] =
            std::array::from_fn(|axis| wrap(focus[axis] + times(focus_distance, out[axis])));
        let mut view = Self {
            eye: std::array::from_fn(|axis| wrap(middle[axis] - times(distance, out[axis]))),
            right: [times(azimuth_cos, ONE), times(azimuth_sin, ONE), 0],
            down: [
                times(-azimuth_sin, zenith_cos),
                times(azimuth_cos, zenith_cos),
                times(-zenith_sin, ONE),
            ],
            out,
            distance,
            height: Scaled::new(middle[2], 0),
            azimuth_sin,
            azimuth_cos,
            zenith_sin,
            ..Self::default()
        };
        let [middle_line, horizon_line] = view.aim(zenith, [middle[0], middle[1]]);
        let [ground_x, ground_y] = view.center;
        (view, [middle_line, horizon_line, ground_x, ground_y])
    }

    /// Works out what depends on the angle to the ground. `middle` is the middle of the screen.
    fn aim(&mut self, zenith: i32, middle: [i32; 2]) -> [i32; 2] {
        let limit = LIMITS[(-self.height.exponent).unsigned_abs() as usize & 15];
        let angle = zenith.min(limit).max(1 - limit);
        let (sine, mut cosine) = (sin(angle), cos(angle));
        self.secant = Scaled::new(cosine, 0).inverse();
        let along = times(self.height.times(self.secant).limited(), sine);
        self.center = [
            wrap(middle[0] + times(along, self.azimuth_sin)),
            wrap(middle[1] - times(along, self.azimuth_cos)),
        ];
        let mut middle_line = 0;
        if angle != zenith || angle == limit {
            let (line, change) = self.pass_limit(zenith, limit, cosine);
            middle_line = line;
            cosine += change;
        }
        self.horizon = times(self.distance, cosine);
        self.raster_secant = Scaled::new(cosine, 0).inverse();
        let cosecant = Scaled::new(sine, 0).inverse();
        let mut line = Scaled::new(self.horizon, 0).times(cosecant);
        if line.value == -0x8000 {
            line.value >>= 1;
            line.exponent += 1;
        }
        line.value = -line.value;
        [middle_line, line.limited()]
    }

    /// The camera looks over the horizon: how far the picture moves, and a correction of the cosine.
    fn pass_limit(&self, zenith: i32, limit: i32, cosine: i32) -> (i32, i32) {
        let limit = if zenith < 0 { -limit } else { limit };
        let mut over = zenith.max(-ONE) - limit;
        if over >= 0 {
            over -= 1;
        }
        let over = wrap(!(over << 2));
        // Two terms of the tangent, and two of 1 - cos.
        let tangent = times(times(times(over, 5292), over) + 25736, over);
        let square = times(over, over);
        let fall = times(times(square, times(square, 2598) + 10106), cosine);
        (wrap(-times(tangent, self.distance)), fall)
    }

    /// How much of the ground is under one point of line `line`: across, and along the view.
    fn scale(&self, line: i32, exponent: i32, secant: Scaled) -> [Scaled; 2] {
        let slope = wrap(times(line, self.zenith_sin) + self.horizon);
        let depth = Scaled {
            value: slope,
            exponent,
        };
        let depth = depth.inverse();
        // Not `Scaled::times`: the second product needs the first as it is.
        let across = times(depth.value, self.height.value);
        let exponent = wrap(depth.exponent + self.height.exponent);
        let along = times(across, secant.value);
        [
            Scaled::new(across, exponent),
            Scaled::new(along, exponent + secant.exponent),
        ]
    }

    /// Command 0A: the matrix of mode 7 for a line.
    #[must_use]
    pub fn raster(&self, line: i32) -> [i32; 4] {
        let scale = self.scale(line, 7, self.raster_secant);
        let [across, along] = scale.map(Scaled::limited);
        [
            times(across, self.azimuth_cos),
            times(along, -self.azimuth_sin),
            times(across, self.azimuth_sin),
            times(along, self.azimuth_cos),
        ]
    }

    /// Command 0E: the ground under a point of the screen.
    #[must_use]
    pub fn target(&self, x: i32, y: i32) -> [i32; 2] {
        let scale = self.scale(y, 8, self.secant);
        let [across, along] = scale.map(Scaled::limited);
        let across = times(across, wrap(x << 8));
        let along = times(along, wrap(y << 8));
        let [center_x, center_y] = self.center;
        [
            wrap(center_x + times(across, self.azimuth_cos) + times(along, -self.azimuth_sin)),
            wrap(center_y - times(across, self.azimuth_sin) + times(along, self.azimuth_cos)),
        ]
    }

    /// Command 06: where a point in space is on the screen, and how large things are there.
    #[must_use]
    pub fn project(&self, point: [i32; 3]) -> [i32; 3] {
        let place: [Scaled; 3] =
            std::array::from_fn(|axis| Scaled::new(point[axis] - self.eye[axis], 0));
        let largest = place.map(|axis| axis.exponent).into_iter().max();
        let largest = largest.unwrap_or_default();
        let place = place.map(|axis| shift_right(axis.value >> 1, largest - axis.exponent));
        let exponent = largest + 1;
        // The chip forgets the sign of the distance here.
        let depth = (self.distance & 0xffff) + shift(-dot(place, self.out), exponent);
        let mut inverse = Scaled::new(depth, 0).inverse();
        if depth == 0 {
            inverse.exponent = 16;
        }
        let distance = Scaled::new(self.distance, 0);
        let size = Scaled {
            value: times(inverse.value, distance.value),
            exponent: inverse.exponent + distance.exponent,
        };
        let on_screen = |axis| {
            let value = times(dot(place, axis), size.value);
            Scaled::new(value, exponent + size.exponent).limited()
        };
        let shown = if depth == 0 {
            size.value.signum() * ONE
        } else {
            Scaled::new(size.value, size.exponent - 7).limited()
        };
        [on_screen(self.right), on_screen(self.down), shown]
    }
}

/// The chip shifts by multiplying, and has no factor for a shift by 0 but the largest fraction.
const fn shift_right(value: i32, count: i32) -> i32 {
    match count {
        0 => times(value, ONE),
        1..16 => value >> count,
        _ => 0,
    }
}

/// `value` * 2^`exponent`. Up to a half below 0 becomes 0.
const fn shift(value: i32, exponent: i32) -> i32 {
    if exponent >= 0 {
        return value << exponent;
    }
    let count = -exponent - 1;
    let value = value >> if count > 31 { 31 } else { count };
    if value == -1 { 0 } else { value >> 1 }
}

impl Field for View {
    fn transfer(&mut self, state: &mut State) {
        state.all(&mut [
            &mut self.eye,
            &mut self.right,
            &mut self.down,
            &mut self.out,
            &mut self.distance,
            &mut self.height,
            &mut self.azimuth_sin,
            &mut self.azimuth_cos,
            &mut self.zenith_sin,
            &mut self.horizon,
            &mut self.secant,
            &mut self.raster_secant,
            &mut self.center,
        ]);
    }
}
