//! Places where the game was and no compiled code. They are compiled before the next start.

use super::graph::Region;
use super::key::{BySpread, Key};
use super::program::{Program, Ram, Run};
use super::view::View;
use crate::cart::Cart;
use std::collections::{HashMap, HashSet};

/// A place in work RAM is given up when it had this many versions of its code.
pub const MOST_VERSIONS: usize = 4;

/// One entry point.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Miss {
    pub key: Key,
    /// The code, if it is in work RAM.
    pub runs: Vec<Run>,
}

/// The entry points found so far, each once.
#[derive(Default)]
pub struct Misses {
    /// Those that nobody has taken yet, in the order first seen.
    new: Vec<Miss>,
    in_rom: HashSet<Key, BySpread>,
    in_ram: HashMap<Key, Vec<Vec<Run>>, BySpread>,
}

impl Misses {
    /// Notes that the CPU is at `key`. `wram` is all of work RAM.
    pub fn note(&mut self, program: &Program, wram: &[u8], key: Key) {
        if !program.is_in_ram(key) {
            if self.in_rom.insert(key) {
                self.new.push(Miss {
                    key,
                    runs: Vec::new(),
                });
            }
            return;
        }
        let versions = self.in_ram.entry(key).or_default();
        let is_known = |runs: &Vec<Run>| runs.iter().all(|run| run.is_in(wram));
        if versions.len() >= MOST_VERSIONS || versions.iter().any(is_known) {
            return;
        }
        let region = Region::find(program, key);
        let runs = region.runs(program);
        // With no bytes it counts as known from now on.
        versions.push(runs.clone());
        if !runs.is_empty() {
            self.new.push(Miss { key, runs });
        }
    }

    /// Adds one that is known from before, without giving it out as new.
    pub fn know(&mut self, miss: &Miss) {
        if miss.runs.is_empty() {
            self.in_rom.insert(miss.key);
        } else {
            let versions = self.in_ram.entry(miss.key).or_default();
            if !versions.contains(&miss.runs) {
                versions.push(miss.runs.clone());
            }
        }
    }

    /// Takes the new ones.
    pub fn take(&mut self) -> Vec<Miss> {
        std::mem::take(&mut self.new)
    }
}

impl Miss {
    /// The region that begins here.
    #[must_use]
    pub fn program<'a>(&'a self, cart: &'a Cart) -> Program<'a> {
        let view = if self.key.is_sa1() {
            View::Sa1 {
                rom: cart.rom.bytes(),
                battery: cart.sram.len(),
            }
        } else {
            View::Main(cart)
        };
        Program {
            view,
            ram: Ram::Runs(&self.runs),
        }
    }
}
