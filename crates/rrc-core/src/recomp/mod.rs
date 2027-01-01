//! Turns 65816 code into machine code, and runs it. Section 5 of DESIGN.md.

pub mod backend;
pub mod bridge;
pub mod cpu;
pub mod graph;
pub mod key;
pub mod misses;
pub mod ops;
pub mod program;
pub mod repeat;
pub mod stubs;
pub mod track;
pub mod view;
pub mod wait;

use crate::analyze;
use crate::apu;
use crate::bus::SnesBus;
use crate::cache::exec::Arena;
use crate::cache::table::Table;
use crate::cart::Cart;
use crate::chips::gsu;
use backend::{Backend, Code, Link, Target};
use graph::Region;
use key::{BySpread, Key};
use misses::{MOST_VERSIONS, Miss};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use stubs::Places;
use wait::Wait;

/// What became of one entry point.
#[derive(Clone)]
pub struct Piece {
    pub entry: Miss,
    /// `None` when the interpreter has to run the first instruction.
    pub code: Option<Arc<Code>>,
    /// Other places in the ROM where the program can begin in this code, and the numbers of their nodes.
    pub doors: Vec<(Key, u16)>,
    /// Loops in the ROM that only wait. The machine runs them itself.
    pub waits: Vec<(Key, Wait)>,
    /// Other places in the ROM that the game may reach from here.
    pub leads: Vec<Key>,
}

/// Leaves out the entry points that will be inside the code for another one before them.
#[must_use]
pub fn without_inside(cart: &Cart, entries: Vec<Miss>) -> Vec<Miss> {
    let mut inside = HashSet::new();
    let mut is_new = |entry: &Miss| {
        let is_new = !entry.runs.is_empty() || !inside.contains(&entry.key);
        if is_new {
            inside.extend(doors(cart, entry).into_iter().map(|(key, _)| key));
        }
        is_new
    };
    entries.into_iter().filter(|entry| is_new(entry)).collect()
}

/// Where else the program can begin in the code for an entry point, without compiling it.
fn doors(cart: &Cart, entry: &Miss) -> Vec<(Key, u16)> {
    if entry.key.is_sound() || !entry.runs.is_empty() {
        return Vec::new();
    }
    if entry.key.is_chip() && !entry.key.is_sa1() {
        return gsu::recomp::doors(cart, entry);
    }
    let region = Region::find(&entry.program(cart), entry.key.inside_sa1());
    doors_of(entry, &region)
}

/// Not in work RAM, where it is only checked at the start of a region that its code is there.
fn doors_of(entry: &Miss, region: &Region) -> Vec<(Key, u16)> {
    if !entry.runs.is_empty() {
        return Vec::new();
    }
    let mut doors = region.doors();
    if entry.key.is_sa1() {
        for (key, _) in &mut doors {
            *key = key.for_sa1();
        }
    }
    doors
}

/// Code to be added, by the name that others use for it.
type Parts = Vec<(Target, Arc<Code>)>;

/// Room for the way out at a place that is not compiled, or for a door. Neither is larger.
const STUB: usize = 128;

/// All compiled code of one game.
pub struct Recompiler {
    backend: Backend,
    arena: Arena,
    table: Table,
    /// Where each piece is in the arena.
    places: HashMap<Target, usize>,
    /// The direct branches to each piece: the start of the piece they are in, and the link.
    links: HashMap<Target, Vec<(usize, Link)>>,
    /// The regions that have a place inside, and the number of the node there.
    doors: HashMap<Target, (Target, u16)>,
    /// Places that code branches to, and that have only a way out until now.
    missing: HashSet<Target>,
    /// How many versions of the code at a place there are. In the ROM there is only one.
    versions: HashMap<Key, u8>,
    waits: HashMap<Key, Wait, BySpread>,
    /// Where the way in is.
    enter: usize,
    /// Where the shared code finds things.
    shared: Places,
}

impl Backend {
    /// Compiles the region that begins at an entry point.
    #[must_use]
    pub fn translate(&self, cart: &Cart, entry: Miss) -> Piece {
        if entry.key.is_sound() {
            return apu::recomp::translate(self, entry);
        }
        if entry.key.is_chip() && !entry.key.is_sa1() {
            return gsu::recomp::translate(self, cart, entry);
        }
        let program = entry.program(cart);
        let region = Region::find(&program, entry.key.inside_sa1());
        let waits = if entry.runs.is_empty() {
            region.waits.clone()
        } else {
            Vec::new()
        };
        let mut leads = analyze::leads(&program, &region);
        if entry.key.is_sa1() {
            leads = leads.into_iter().map(Key::for_sa1).collect();
        }
        let code = if region.is_empty() {
            None
        } else {
            self.compile(cpu::build(
                program.view,
                &region,
                &entry.runs,
                self.config(),
            ))
        };
        let doors = code.as_ref().map(|_| doors_of(&entry, &region));
        Piece {
            code: code.map(Arc::new),
            doors: doors.unwrap_or_default(),
            entry,
            waits,
            leads,
        }
    }
}

impl Recompiler {
    /// # Errors
    /// When this system cannot run compiled code.
    pub fn new(places: Places) -> Result<Self, String> {
        let backend = Backend::new()?;
        let config = backend.config();
        let shared = |function| backend.compile(function).ok_or("the shared code is wrong");
        let enter = shared(stubs::enter(config, places.fields, true))?;
        let leave = shared(stubs::leave(config, &places))?;
        let dispatch = shared(stubs::dispatch(config, &places))?;
        let mut recompiler = Self {
            arena: Arena::new()?,
            table: Table::default(),
            places: HashMap::new(),
            links: HashMap::new(),
            doors: HashMap::new(),
            missing: HashSet::new(),
            versions: HashMap::new(),
            waits: HashMap::default(),
            enter: 0,
            shared: places,
            backend,
        };
        recompiler.arena.change(|writer| {
            recompiler.enter = writer.add(&enter.bytes).unwrap_or_default();
            for (name, code) in [(stubs::LEAVE, leave), (stubs::DISPATCH, dispatch)] {
                let place = writer.add(&code.bytes).unwrap_or_default();
                recompiler.places.insert(name, place);
            }
        })?;
        Ok(recompiler)
    }

    /// For the frame: the table that `dispatch` searches.
    #[must_use]
    pub fn table(&self) -> u64 {
        self.table.address()
    }

    /// The code for a key, for `start`.
    #[must_use]
    pub fn find(&self, key: Key) -> Option<u64> {
        self.table.find(key)
    }

    /// The loop at this place in the ROM, if it only waits.
    #[must_use]
    pub fn wait(&self, key: Key) -> Option<Wait> {
        self.waits.get(&key).copied()
    }

    /// Compiles these entry points.
    #[must_use]
    pub fn translate(&self, cart: &Cart, entries: Vec<Miss>) -> Vec<Piece> {
        let entries = without_inside(cart, entries).into_iter();
        entries
            .map(|entry| self.backend.translate(cart, entry))
            .collect()
    }

    /// The same for the SPC700, without any code yet.
    ///
    /// # Errors
    /// When this system cannot run compiled code.
    pub fn for_sound(&self) -> Result<apu::recomp::Recompiler, String> {
        apu::recomp::Recompiler::new(&self.backend)
    }

    /// Adds compiled regions and links them. When there is no room for one, the interpreter runs it.
    ///
    /// # Errors
    /// When the system stops allowing executable memory.
    pub fn add(&mut self, pieces: &[Piece]) -> Result<(), &'static str> {
        let mut parts: Parts = Vec::new();
        // Where each entry point is from now on.
        let mut starts: Vec<(Key, Target)> = Vec::new();
        let mut doors: Vec<Key> = Vec::new();
        let mut room = self.arena.room();
        // What needs a stub, perhaps, in the order first seen.
        let mut stubs: Vec<Target> = Vec::new();
        let mut seen: HashSet<Target> = HashSet::new();
        for piece in pieces {
            self.waits.extend(piece.waits.iter().copied());
            let Some((start, new)) = self.parts_of(piece) else {
                continue;
            };
            let key = piece.entry.key.inside_sa1();
            // A branch to something that has no place would lead nowhere, so it is all or nothing.
            let sizes = new.iter().map(|(_, code)| Arena::needs(code.bytes.len()));
            let inside = piece.doors.iter().map(|(key, _)| key.inside_sa1());
            let missing = inside
                .map(|key| key.0)
                .filter(|key| self.missing.contains(key));
            let links = new.iter().flat_map(|(_, code)| &code.links);
            let wanted = links.map(|link| link.target).chain(missing);
            let wanted = wanted.filter(|&target| !self.has_code(target) && seen.insert(target));
            let wanted: Vec<Target> = wanted.collect();
            let size = sizes.sum::<usize>() + wanted.len() * STUB;
            let Some(rest) = room.checked_sub(size) else {
                for target in wanted {
                    seen.remove(&target);
                }
                continue;
            };
            room = rest;
            stubs.extend(wanted);
            parts.extend(new);
            starts.push((key, start));
            *self.versions.entry(key).or_default() += 1;
            for &(inside, node) in &piece.doors {
                let inside = inside.inside_sa1();
                // The first region is as good as any other.
                if self.find(inside).is_none() && !self.doors.contains_key(&inside.0) {
                    self.doors.insert(inside.0, (key.0, node));
                    doors.push(inside);
                }
            }
        }
        self.add_stubs(stubs, &mut parts, &starts);
        self.place(&parts, &starts)?;
        self.open(&doors);
        Ok(())
    }

    /// Lets the table know where to begin for places inside a region.
    fn open(&mut self, doors: &[Key]) {
        for &key in doors {
            let (region, node) = self.doors[&key.0];
            // Code that begins there is better.
            if let (None, Some(&place)) = (self.find(key), self.places.get(&region)) {
                let way_in = stubs::way_in(self.arena.address(place), node);
                self.table.set(key, way_in);
            }
        }
    }

    /// Whether others can branch there without a stub that is yet to be made.
    fn has_code(&self, target: Target) -> bool {
        self.places.contains_key(&target) && !self.missing.contains(&target)
    }

    /// What a piece adds, and where that begins. `None` for one without code, or when there is enough already:
    /// several places can have led to the same piece.
    fn parts_of(&self, piece: &Piece) -> Option<(Target, Parts)> {
        let (entry, code) = (&piece.entry, piece.code.clone()?);
        let key = entry.key.inside_sa1();
        let number = self.versions.get(&key).copied().unwrap_or_default();
        if entry.runs.is_empty() {
            return (number == 0).then(|| (key.0, vec![(key.0, code)]));
        }
        (usize::from(number) < MOST_VERSIONS).then(|| self.version(entry, code, number))
    }

    /// The code for a place in work RAM, with a check that it is there, and where that begins. The newest
    /// version comes first.
    fn version(&self, entry: &Miss, code: Arc<Code>, number: u8) -> (Target, Parts) {
        let key = entry.key.inside_sa1();
        let mut parts = Parts::new();
        let config = self.backend.config();
        let version = stubs::version(key, number);
        let other = if number == 0 {
            let none = self
                .backend
                .compile(stubs::missing(config, &self.shared, key));
            parts.extend(none.map(|code| (stubs::none_of(key), Arc::new(code))));
            stubs::none_of(key)
        } else {
            stubs::check_of(key, number - 1)
        };
        let check = stubs::guard(config, &entry.runs, version, other);
        let check = self.backend.compile(check);
        let start = stubs::check_of(key, number);
        parts.extend(check.map(|code| (start, Arc::new(code))));
        parts.push((version, code));
        (start, parts)
    }

    /// Adds a door or a way out for the places that are linked to and do not begin a region.
    fn add_stubs(&mut self, wanted: Vec<Target>, parts: &mut Parts, starts: &[(Key, Target)]) {
        let mut there: HashSet<Target> = parts.iter().map(|&(target, _)| target).collect();
        there.extend(starts.iter().map(|(key, _)| key.0));
        for target in &there {
            self.missing.remove(target);
        }
        let config = self.backend.config();
        for target in wanted {
            if there.contains(&target) {
                continue;
            }
            let stub = if let Some(&(region, node)) = self.doors.get(&target) {
                self.missing.remove(&target);
                stubs::door(config, region, node)
            } else if self.missing.insert(target) {
                stubs::missing(config, &self.shared, Key(target))
            } else {
                continue;
            };
            let code = self.backend.compile(stub);
            parts.extend(code.map(|code| (target, Arc::new(code))));
        }
    }

    /// Leaves only so much room for code.
    #[cfg(test)]
    pub fn fill(&mut self, room: usize) {
        let size = self.arena.room() - room;
        self.arena
            .change(|writer| {
                writer.add(&vec![0; size]).unwrap();
            })
            .unwrap();
    }

    /// Writes the parts, and fills in the direct branches in them and to them.
    fn place(
        &mut self,
        parts: &[(Target, Arc<Code>)],
        starts: &[(Key, Target)],
    ) -> Result<(), &'static str> {
        let Self {
            arena,
            places,
            links,
            ..
        } = self;
        arena.change(|writer| {
            let mut new = Vec::new();
            for (target, code) in parts {
                let start = writer.add(&code.bytes);
                debug_assert!(start.is_some(), "`add` made sure that there is room");
                let Some(start) = start else {
                    continue;
                };
                places.insert(*target, start);
                new.extend(code.links.iter().map(|&link| (start, link)));
            }
            for (key, target) in starts {
                if let Some(&start) = places.get(target) {
                    places.insert(key.0, start);
                }
            }
            // The older branches to what has just come or moved.
            let moved = parts.iter().map(|&(target, _)| target);
            for target in moved.chain(starts.iter().map(|(key, _)| key.0)) {
                if let (Some(sites), Some(&place)) = (links.get(&target), places.get(&target)) {
                    for &(start, link) in sites {
                        writer.link(start, link, place);
                    }
                }
            }
            for (start, link) in new {
                if let Some(&place) = places.get(&link.target) {
                    writer.link(start, link, place);
                }
                // The shared code never moves.
                if link.target < stubs::DISPATCH {
                    links.entry(link.target).or_default().push((start, link));
                }
            }
        })?;
        for (key, _) in starts {
            if let Some(&start) = self.places.get(&key.0) {
                self.table.set(*key, self.arena.address(start));
            }
        }
        Ok(())
    }

    /// Runs compiled code from `code` on. The registers go in and out through the frame of the bus.
    #[allow(unsafe_code, reason = "a way into compiled code")]
    pub fn run(&self, bus: &mut SnesBus, code: u64) {
        let pointer = &raw mut *bus;
        let base = bus.space.base();
        let frame = bus.space.frame();
        frame.bus = pointer.expose_provenance() as u64;
        // SAFETY: the page tables of a `Space` are always filled, and nothing here uses the bus until
        // the call returns.
        unsafe { self.start(base, code) };
    }

    /// Runs compiled code from `code` on.
    ///
    /// # Safety
    /// `code` comes from `find`, and `base` is what the regions and the places of `new` count from.
    #[allow(unsafe_code, reason = "the only way into compiled code")]
    pub unsafe fn start(&self, base: *mut u8, code: u64) {
        // SAFETY: `enter` was set when `self` was made, and the caller promises the rest.
        unsafe { self.arena.run(self.enter, base, code) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use key::Mode;
    use stubs::main_places;

    /// What compiled code begins with at `$00:8000`: JSR $8101. At `$8100`: NOP, then INC again and again.
    fn cart() -> Cart {
        let mut rom = vec![0; 0x8000];
        rom[..3].copy_from_slice(&[0x20, 0x01, 0x81]);
        rom[0x100..0x104].copy_from_slice(&[0xea, 0x1a, 0x80, 0xfd]);
        rom[0x7fd5] = 0x20;
        rom[0x7fdc..0x7fe0].copy_from_slice(&[0xff, 0xff, 0, 0]);
        Cart::new(&rom).unwrap()
    }

    fn entry(pc: u16) -> Miss {
        Miss {
            key: Key::new(0, pc, Mode(0)),
            runs: Vec::new(),
        }
    }

    #[test]
    fn a_branch_into_a_region_finds_it_whatever_came_first() {
        let cart = cart();
        let [caller, called] = [entry(0x8000), entry(0x8100)];
        let inside = entry(0x8101).key;
        for order in [[&caller, &called], [&called, &caller]] {
            let mut code = Recompiler::new(main_places()).unwrap();
            for entry in order {
                let pieces = code.translate(&cart, vec![entry.clone()]);
                code.add(&pieces).unwrap();
            }
            assert!(!code.missing.contains(&inside.0));
            assert!(code.find(inside).is_some());
            assert_eq!(code.doors[&inside.0].0, called.key.0);
        }
    }

    #[test]
    fn code_that_begins_at_a_place_is_better_than_a_door() {
        let cart = cart();
        let mut code = Recompiler::new(main_places()).unwrap();
        let entries = [entry(0x8101), entry(0x8100)];
        let pieces = entries.map(|entry| code.translate(&cart, vec![entry]).remove(0));
        code.add(&pieces).unwrap();
        let place = code.places[&pieces[0].entry.key.0];
        let found = code.find(pieces[0].entry.key);
        assert_eq!(found, Some(code.arena.address(place)));
    }

    #[test]
    fn a_place_inside_a_region_gets_no_other() {
        let cart = cart();
        let entries = vec![entry(0x8100), entry(0x8101), entry(0x8000)];
        let left = without_inside(&cart, entries);
        assert_eq!(left, [entry(0x8100), entry(0x8000)]);

        let mut code = Recompiler::new(main_places()).unwrap();
        let pieces = code.translate(&cart, left);
        code.add(&pieces).unwrap();
        let room = code.arena.room();
        code.add(&pieces).unwrap();
        assert_eq!(code.arena.room(), room, "the same code came twice");
    }

    #[test]
    fn the_sa1_looks_for_its_own_places() {
        let mut entry = entry(0x8100);
        entry.key = entry.key.for_sa1();
        let keys = doors(&cart(), &entry);
        assert!(!keys.is_empty());
        assert!(keys.iter().all(|(key, _)| key.is_sa1()));
    }
}
