//! Finds and compiles the code of a game before it starts. Section 6 of DESIGN.md.

use crate::cache::{file, hash_of, log};
use crate::cart::{Cart, without_copier_header};
use crate::chips::sdd1::Packed;
use crate::machine::Machine;
use crate::parallel;
use crate::player::Player;
use crate::recomp::backend::Backend;
use crate::recomp::key::Key;
use crate::recomp::misses::Miss;
use crate::recomp::{Piece, without_inside};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Guesses end at this many regions. No game needs more, and the table has room for some more.
const MOST_GUESSED: usize = 12_000;
/// The share of the progress bar for exploring, of 1000.
const EXPLORING: usize = 700;

/// How long the work before the first start may take.
#[derive(Clone, Copy)]
pub struct Effort {
    /// Exploring ends after this time, and after this many frames.
    pub explore: Duration,
    pub frames: u32,
    /// Compiling what the game may reach from known code ends after this time.
    pub guess: Duration,
}

impl Default for Effort {
    fn default() -> Self {
        Self {
            explore: Duration::from_secs(20),
            frames: u32::MAX,
            guess: Duration::from_secs(10),
        }
    }
}

/// How far the work is. Another thread can look at it, and end the work.
#[derive(Default)]
pub struct Progress {
    /// Of 1000.
    done: AtomicUsize,
    cancelled: AtomicBool,
}

impl Progress {
    /// Of 1000. It never gets smaller.
    #[must_use]
    pub fn done(&self) -> usize {
        self.done.load(Ordering::Relaxed)
    }

    fn reach(&self, done: usize) {
        self.done.fetch_max(done.min(1000), Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// What the files of a game hold. Both are `None` at its first launch.
#[derive(Default)]
pub struct Saved {
    pub code: Option<Vec<u8>>,
    pub log: Option<String>,
}

/// What a game starts with.
pub struct Prepared {
    pub pieces: Vec<Piece>,
    /// Everything that belongs in the miss log.
    pub misses: Vec<Miss>,
    /// The graphics to unpack before the game starts. They belong there too.
    pub packed: Vec<Packed>,
    /// The new file with the code, if anything is new.
    pub code: Option<Vec<u8>>,
}

/// Does everything between loading a game and playing it. `sram` is its battery memory.
///
/// # Errors
/// When the file is not a game, or this system cannot run compiled code.
pub fn prepare(
    game: &[u8],
    sram: &[u8],
    saved: &Saved,
    effort: Effort,
    progress: &Progress,
) -> Result<Prepared, String> {
    let work = Launch::new(game, progress)?;
    let hash = hash_of(without_copier_header(game));
    let old = saved.code.as_ref().and_then(|code| file::read(&hash, code));
    let old = old.unwrap_or_default();
    let count = old.len();
    work.found().extend(old);
    let (misses, packed) = if let Some(log) = &saved.log {
        (log::read(log), log::read_packed(log))
    } else {
        work.explore(sram, effort)?;
        let found = work.found();
        (found.entries(), found.packed.iter().copied().collect())
    };
    work.compile(&misses);
    work.guess(effort.guess);
    let pieces = work.finish();
    let is_new = pieces.len() > count && !progress.is_cancelled();
    Ok(Prepared {
        code: is_new.then(|| file::write(&hash, &pieces)),
        misses,
        packed,
        pieces,
    })
}

/// All compiled code of a game, shared by everyone who looks for more.
struct Launch<'a> {
    game: &'a [u8],
    cart: Cart,
    backend: Backend,
    found: Mutex<Found>,
    progress: &'a Progress,
}

/// Each entry point once, in the order first needed.
#[derive(Default)]
struct Found {
    pieces: Vec<Piece>,
    places: HashMap<Miss, usize>,
    /// Places inside a piece where the program can begin too.
    inside: HashMap<Key, usize>,
    packed: BTreeSet<Packed>,
}

impl Found {
    fn extend(&mut self, pieces: impl IntoIterator<Item = Piece>) {
        for piece in pieces {
            if !self.places.contains_key(&piece.entry) {
                let number = self.pieces.len();
                self.places.insert(piece.entry.clone(), number);
                for &(key, _) in &piece.doors {
                    self.inside.entry(key).or_insert(number);
                }
                self.pieces.push(piece);
            }
        }
    }

    /// The piece with the code for an entry point. The code in work RAM has to be the same.
    fn find(&self, miss: &Miss) -> Option<usize> {
        let inside = self.inside.get(&miss.key);
        let inside = inside.filter(|_| miss.runs.is_empty());
        self.places.get(miss).or(inside).copied()
    }

    fn entries(&self) -> Vec<Miss> {
        self.pieces
            .iter()
            .map(|piece| piece.entry.clone())
            .collect()
    }

    /// Those that nobody has compiled yet.
    fn unknown(&self, misses: &[Miss]) -> Vec<Miss> {
        let new = misses.iter().filter(|miss| self.find(miss).is_none());
        new.cloned().collect()
    }

    /// Places that nobody has compiled yet, and that known code may lead to.
    fn leads(&self) -> Vec<Miss> {
        let keys = self.pieces.iter().flat_map(|piece| &piece.leads);
        let mut seen = HashSet::new();
        keys.filter(|key| seen.insert(**key))
            .map(|&key| Miss {
                key,
                runs: Vec::new(),
            })
            .filter(|miss| self.find(miss).is_none())
            .take(MOST_GUESSED.saturating_sub(self.pieces.len()))
            .collect()
    }
}

impl<'a> Launch<'a> {
    fn new(game: &'a [u8], progress: &'a Progress) -> Result<Self, String> {
        Ok(Self {
            game,
            cart: Cart::new(without_copier_header(game))?,
            backend: Backend::new()?,
            found: Mutex::default(),
            progress,
        })
    }

    fn found(&self) -> MutexGuard<'_, Found> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish(self) -> Vec<Piece> {
        let found = self.found.into_inner();
        found.unwrap_or_else(PoisonError::into_inner).pieces
    }

    /// The code for an entry point. It is compiled if nobody has done that yet.
    fn piece(&self, miss: &Miss) -> Piece {
        let found = self.found();
        if let Some(place) = found.find(miss) {
            return found.pieces[place].clone();
        }
        drop(found);
        let piece = self.backend.translate(&self.cart, miss.clone());
        self.found().extend([piece.clone()]);
        piece
    }

    /// Lets several players try the game, with nobody watching. What they reach is compiled.
    fn explore(&self, sram: &[u8], effort: Effort) -> Result<(), String> {
        let seeds: Vec<u64> = (1..=parallel::workers() as u64).collect();
        let results = parallel::map(&seeds, |&seed| self.play(sram, effort, seed));
        results.into_iter().collect()
    }

    fn play(&self, sram: &[u8], effort: Effort, seed: u64) -> Result<(), String> {
        let start = Instant::now();
        let mut machine = Machine::new(self.game)?;
        machine.start_recompiler()?;
        machine.hide();
        machine.bus.cart.sram.bytes_mut().copy_from_slice(sram);
        let mut player = Player::new(seed);
        for _ in 0..effort.frames {
            let time = start.elapsed();
            if time >= effort.explore || self.progress.is_cancelled() {
                break;
            }
            let share = time.as_millis() * EXPLORING as u128 / effort.explore.as_millis();
            self.progress
                .reach(usize::try_from(share).unwrap_or_default());
            machine.run_frame(player.next_frame());
            let misses = machine.take_misses();
            let pieces: Vec<Piece> = misses.iter().map(|miss| self.piece(miss)).collect();
            machine.add(&pieces)?;
        }
        self.found().packed.extend(machine.take_packed());
        Ok(())
    }

    /// Compiles these entry points.
    fn compile(&self, misses: &[Miss]) {
        self.compile_until(misses, None);
    }

    /// Compiles what the known code leads to, and what that leads to, for this long.
    fn guess(&self, time: Duration) {
        let end = Instant::now() + time;
        loop {
            let leads = self.found().leads();
            if leads.is_empty() || Instant::now() >= end || self.progress.is_cancelled() {
                return;
            }
            self.compile_until(&leads, Some(end));
        }
    }

    fn compile_until(&self, misses: &[Miss], end: Option<Instant>) {
        let new = self.found().unknown(misses);
        let new = without_inside(&self.cart, new);
        let done = AtomicUsize::new(0);
        let pieces = parallel::map(&new, |miss| {
            if self.progress.is_cancelled() || end.is_some_and(|end| Instant::now() >= end) {
                return None;
            }
            let done = done.fetch_add(1, Ordering::Relaxed);
            let share = done * (1000 - EXPLORING) / new.len();
            self.progress.reach(EXPLORING + share);
            Some(self.backend.translate(&self.cart, miss.clone()))
        });
        self.found().extend(pieces.into_iter().flatten());
    }
}
