//! Compiled code against the interpreter, with programs that mean nothing.

use super::memory::read;
use super::recomp::{self, Code};
use super::{Gsu, HAS_RAM, HAS_ROM, LINE, status};
use crate::bits::{low_byte, low_word};
use crate::cart::Cart;
use crate::chips::Memories;
use crate::chips::compiled::ChipCode;
use crate::options::SuperFxSpeed;
use crate::parallel;
use crate::recomp::backend::Backend;
use crate::state::{Field, State};

const ROM: usize = 0x8_0000;
const HEADER: usize = 0x7fc0;

struct Noise(u32);

impl Noise {
    fn byte(&mut self) -> u8 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0.to_be_bytes()[0]
    }

    /// A byte of a program, with fewer instructions that the interpreter has to run.
    fn code(&mut self) -> u8 {
        match self.byte() {
            0x00 | 0x3d..=0x3f | 0x98..=0x9d => self.byte(),
            byte => byte,
        }
    }

    fn word(&mut self) -> u16 {
        u16::from_be_bytes([self.byte(), self.byte()])
    }
}

/// A cartridge with a program that fills the ROM, and 32 KB of RAM or two banks.
fn cartridge(seed: u32) -> Cart {
    let mut noise = Noise(seed);
    let mut rom = vec![0; ROM];
    rom.fill_with(|| noise.code());
    // Now and then `ROMB` or `RAMB`, with the prefix that makes them.
    for place in rom.as_chunks_mut::<32>().0 {
        let at = usize::from(noise.byte() % 31);
        place[at..][..2].copy_from_slice(&[0x3e | noise.byte() & 1, 0xdf]);
    }
    // Nothing that looks like the header of another board.
    rom[0xff00..0x1_0000].fill(0);
    rom[HEADER - 3] = if seed.is_multiple_of(4) { 7 } else { 5 };
    rom[HEADER..HEADER + 0x15].fill(b' ');
    rom[HEADER + 0x15..HEADER + 0x20]
        .copy_from_slice(&[0x20, 0x15, 9, 0, 1, 0x33, 0, 0xff, 0xff, 0, 0]);
    Cart::new(&rom).unwrap()
}

fn chip(cart: &mut Cart) -> &mut Gsu {
    cart.chip.gsu().unwrap()
}

/// Starts the chip somewhere.
fn start(cart: &mut Cart, mut noise: Noise) {
    let chip = chip(cart);
    chip.r.fill_with(|| noise.word());
    // A loop that begins shortly before its end, as they do.
    chip.r[15] |= 0x8000;
    chip.program_bank = noise.byte() & 0x0f;
    chip.rom_bank = noise.byte() & 0x5f;
    chip.status = status::GO | noise.word() & 0x801e;
    (chip.next_op, chip.jumped, chip.since_boundary) = (1, true, 0);
    chip.screen_mode = noise.byte() & 0x27 | HAS_ROM | HAS_RAM;
    chip.screen_base = noise.byte() & 0x1f;
    chip.plot_options = noise.byte() & 0x1f;
    chip.config = noise.byte();
    chip.is_fast = noise.byte() & 1 != 0;
    chip.cache_base = noise.word() & 0xfff0;
    chip.empty_cache();
}

fn state(cart: &mut Cart) -> Vec<u8> {
    let mut measure = State::measure();
    cart.chip.transfer(&mut measure);
    let mut bytes = vec![0; measure.size()];
    cart.chip.transfer(&mut State::save(&mut bytes));
    bytes
}

/// The two chips and their RAM are the same.
fn assert_same(plain: &mut Cart, fast: &mut Cart, place: &str) {
    let states = [&mut *plain, &mut *fast].map(state);
    let differ: Vec<usize> = (0..states[0].len())
        .filter(|&at| states[0][at] != states[1][at])
        .collect();
    let shown = states.map(|state| format!("{:02x?}", &state[..72]));
    assert!(
        differ.is_empty(),
        "{place}: {differ:?}\n{}",
        shown.join("\n")
    );
    assert!(plain.sram.bytes() == fast.sram.bytes(), "{place}: the RAM");
}

/// Compiles what the fast chip had no code for.
fn add_code(backend: &Backend, plain: &Cart, fast: &mut Cart) {
    let code = chip(fast).code.as_mut().unwrap();
    let misses = code.take_misses().into_iter();
    let pieces: Vec<_> = misses
        .map(|miss| recomp::translate(backend, plain, miss))
        .collect();
    code.add(&pieces).unwrap();
}

/// Gives how many instructions the interpreter ran in the plain chip, and in the fast one.
fn compare(backend: &Backend, seed: u32) -> [u64; 2] {
    let (mut plain, mut fast) = (cartridge(seed), cartridge(seed));
    chip(&mut fast).code = Some(Box::new(Code::new().unwrap()));
    let mut noise = Noise(seed);
    let mut time = 0;
    for round in 0..240 {
        // The same start again and again, so that there is code for it.
        let first = seed ^ (round / 4) << 8;
        time += 100 + 16 * u64::from(noise.byte());
        for cart in [&mut plain, &mut fast] {
            start(cart, Noise(first));
            cart.catch_up_chip(time);
        }
        assert_same(
            &mut plain,
            &mut fast,
            &format!("seed {seed}, round {round}"),
        );
        add_code(backend, &plain, &mut fast);
    }
    [&mut plain, &mut fast].map(|cart| chip(cart).interpreted)
}

#[test]
fn compiled_code_does_the_same_as_the_interpreter_whatever_the_program() {
    let backend = Backend::new().unwrap();
    let seeds: Vec<u32> = (1..=16).collect();
    let counts = parallel::map(&seeds, |&seed| compare(&backend, seed));
    let [all, left] = [0, 1].map(|which| counts.iter().map(|count| count[which]).sum::<u64>());
    assert!(left < all / 2, "{left} of {all} ran in the interpreter");
}

/// Two places for a program with a loop. In the second, a line of the cache ends in it.
const PLACES: [u16; 2] = [0x9230, 0x927c];

/// A cartridge with this loop in the first banks.
fn cartridge_that_repeats(seed: u32, body: &[u8]) -> Cart {
    let mut rom = cartridge(seed).rom.bytes().to_vec();
    for (bank, start) in (0..16).flat_map(|bank| PLACES.map(|start| (bank, start))) {
        // IWT R13 with the place of the loop, the loop, STOP, NOP
        let [low, high] = (start + 3).to_le_bytes();
        let program = [&[0xfd, low, high], body, &[0, 1]].concat();
        rom[bank << 15 | usize::from(start & 0x7fff)..][..program.len()].copy_from_slice(&program);
    }
    Cart::new(&rom).unwrap()
}

/// Runs a loop that compiled code does many passes of at a time. `choose` gives registers and what is in them, and
/// may look at those from the last time.
fn repeat<const N: usize>(
    backend: &Backend,
    seed: u32,
    body: &[u8],
    choose: impl Fn(&mut Noise, [u16; N]) -> [(usize, u16); N],
) {
    let mut noise = Noise(seed.wrapping_mul(0x9e37_79b9));
    let [mut plain, mut fast] = [(); 2].map(|()| cartridge_that_repeats(seed, body));
    chip(&mut fast).code = Some(Box::new(Code::new().unwrap()));
    let (mut time, mut last) = (0, [0; N]);
    // What decides how the code is made stays the same.
    let (options, mode, is_fast) = (noise.byte(), noise.byte(), noise.byte() & 1 != 0);
    for round in 0..200 {
        let first = seed ^ round << 8;
        let color = [0x10, noise.byte(), noise.byte()][usize::from(noise.byte() % 3)];
        let registers = choose(&mut noise, last);
        last = registers.map(|(_, value)| value);
        // Often a short loop, sometimes one that does not end in this time.
        let count = [noise.word() & 0x3f, noise.word() & 7, 0][usize::from(noise.byte() % 3)];
        let program = PLACES[usize::from(noise.byte() & 1)];
        // Some begin in the loop, with any R13.
        let skip = if noise.byte() & 1 == 0 { 3 } else { 0 };
        let back = program + [3, 3, 0, 4][usize::from(noise.byte() & 3)];
        let base = if noise.byte() & 7 == 0 {
            0x9040
        } else {
            0x9230
        };
        for cart in [&mut plain, &mut fast] {
            start(cart, Noise(first));
            let chip = chip(cart);
            for (n, value) in registers {
                chip.r[n] = value;
            }
            (chip.r[12], chip.r[13], chip.r[15]) = (count, back, program + skip);
            (chip.color, chip.plot_options) = (color, options & 0x1f);
            chip.screen_mode = mode & 0x27 | HAS_ROM | HAS_RAM;
            (chip.is_fast, chip.cache_base) = (is_fast, base);
        }
        for part in 0..6 {
            time += u64::from(noise.byte() & 0x7f);
            for cart in [&mut plain, &mut fast] {
                cart.catch_up_chip(time);
            }
            let place = format!("seed {seed}, round {round}, part {part}");
            assert_same(&mut plain, &mut fast, &place);
        }
        add_code(backend, &plain, &mut fast);
    }
}

#[test]
fn memory_filled_at_once_is_the_same_as_word_by_word() {
    let backend = Backend::new().unwrap();
    let seeds: Vec<u32> = (1..=24).collect();
    parallel::map(&seeds, |&seed| {
        let n = low_byte(low_word(seed % 11)) + 1;
        // STW, INC, LOOP, INC
        let body = [0x30 | n, 0xd0 | n, 0x3c, 0xd0 | n];
        repeat(&backend, seed, &body, |noise, _| {
            // Often near the end of the RAM or of the bank, sometimes at an odd address.
            let end = [0x8000, 0, noise.word()][usize::from(noise.byte() % 3)];
            let mut address = end.wrapping_sub(noise.word() & 0x3f);
            if noise.byte() & 3 != 0 {
                address &= !1;
            }
            [(n.into(), address), (0, noise.word())]
        });
    });
}

#[test]
fn lines_of_one_color_are_the_same_as_pixel_by_pixel() {
    let backend = Backend::new().unwrap();
    let seeds: Vec<u32> = (1..=24).collect();
    parallel::map(&seeds, |&seed| {
        // LOOP, PLOT
        repeat(&backend, seed, &[0x3c, 0x4c], |noise, [x, y]| {
            // Often in the same row of eight again.
            let (x, y) = if noise.byte() & 1 == 0 {
                (noise.word(), noise.word() & 0xff03)
            } else {
                (x & !7 | noise.word() & 7, y)
            };
            [(1, x), (2, y)]
        });
    });
}

#[test]
fn at_any_speed_a_state_goes_on_as_if_nobody_had_saved_it() {
    for speed in [
        SuperFxSpeed::Usual,
        SuperFxSpeed::Faster,
        SuperFxSpeed::Double,
    ] {
        let (mut simple, mut saved) = (cartridge(3), cartridge(3));
        let mut noise = Noise(5);
        let mut time = 1001;
        for cart in [&mut simple, &mut saved] {
            cart.catch_up_chip(time);
            chip(cart).set_speed(time, speed);
        }
        for round in 0..400 {
            if round % 8 == 0 {
                for cart in [&mut simple, &mut saved] {
                    start(cart, Noise(round));
                }
            }
            time += u64::from(noise.byte());
            for cart in [&mut simple, &mut saved] {
                cart.catch_up_chip(time);
            }
            chip(&mut saved).settle(time);
            let bytes = state(&mut saved);
            saved.chip.transfer(&mut State::load(&bytes));
            chip(&mut saved).has_loaded(time);
            let seen = [&mut simple, &mut saved].map(|cart| {
                let chip = chip(cart);
                let ahead = chip.now - chip.pace.to_chip(time);
                (chip.r, chip.status, ahead)
            });
            assert_eq!(seen[0], seen[1], "{speed:?}, round {round}");
        }
        assert!(simple.sram.bytes() == saved.sram.bytes(), "{speed:?}");
    }
}

#[test]
fn a_line_of_the_cache_holds_what_is_at_its_address() {
    let mut cart = cartridge(1);
    let mut noise = Noise(2);
    for bank in 0..0x80 {
        let memories = Memories {
            rom: &cart.rom,
            battery: &mut cart.sram,
        };
        let chip = cart.chip.gsu().unwrap();
        chip.program_bank = bank;
        chip.cache_base = noise.word() & 0xfff0;
        let line = u16::from(noise.byte() & 0x1f);
        chip.copy_line(&memories, line);
        for at in line * LINE..(line + 1) * LINE {
            let expected = read(&memories, bank, chip.cache_base.wrapping_add(at));
            assert_eq!(chip.cache[usize::from(at)], expected, "{bank:02x} {at:x}");
        }
    }
}
