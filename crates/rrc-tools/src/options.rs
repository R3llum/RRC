//! The core options in the arguments of a tool.

use rrc_core::options::{Options, SuperFxSpeed};

pub const USAGE: &str =
    "[--reduce-slowdown] [--reduce-flicker] [--super-fx=150|200] [--picture-on-all-cores]";

#[derive(Clone, Copy, Default)]
pub struct Chosen {
    pub options: Options,
    pub draws_on_all_cores: bool,
}

/// Takes the options off the front of these arguments.
#[must_use]
pub fn take(mut arguments: &[String]) -> (Chosen, &[String]) {
    let mut chosen = Chosen::default();
    let options = &mut chosen.options;
    while let [first, rest @ ..] = arguments {
        match first.as_str() {
            "--reduce-slowdown" => options.reduce_slowdown = true,
            "--reduce-flicker" => options.reduce_flicker = true,
            "--super-fx=150" => options.super_fx_speed = SuperFxSpeed::Faster,
            "--super-fx=200" => options.super_fx_speed = SuperFxSpeed::Double,
            "--picture-on-all-cores" => chosen.draws_on_all_cores = true,
            _ => break,
        }
        arguments = rest;
    }
    (chosen, arguments)
}
