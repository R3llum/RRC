# Status

**Current step:** none. Steps 0 to 9 and 11 to 13 of section 12 of the design are done, step 9 without four chips (see "Blocked"). Step 10, speed, is on
hold since 1 January 2027, by the owner's order. An idea that was not finished then is in `refs/old/speed-on-hold`: loops that only count run in one
step. Its commit says what is missing. `refs/old/picture-pool` is not needed any more.

**Kept builds** (12.1 of the design), each with a tag and a `RELEASE.txt`. The first three still have the old name, SAOT:

| Folder | Tag | New in it |
|---|---|---|
| `releases/0.1/` | `refs/old/kept-0.1` | where step 10 stopped |
| `releases/0.2/` | `refs/old/kept-0.2` | `Reduce slowdown` |
| `releases/0.3/` | `refs/old/kept-0.3` | `Reduce flicker`, `Super FX speed`, `Picture on all cores (experimental)` |
| `releases/final/` | `final` | version 0.4: the name RRC, which takes over the saves of SAOT on NextUI |

**History.** The public history begins with version 0.4, by the owner's order. What was before is only on the owner's computer, under `refs/old/`: the tags of the
builds 0.1 to 0.3 and the two branches. Never push it. The `RELEASE.txt` of each kept build names a commit from before that.

## What works

| What | Command |
|---|---|
| Everything below that is a test: lints, tests, the ARM64 core under QEMU, packages | `./check.sh` |
| 65816 and SPC700 instruction tests, CPU test ROMs, pictures of 141 test ROMs, sound of 8, save states of every ROM | part of `./check.sh` |
| Recorded answers of bsnes for DSP-1, DSP-2, SA-1, Super FX, S-DD1, CX4, OBC1, S-RTC, SPC7110 with its clock, ST010 | `cargo test -p rrc-tools --test chips` |
| Fast against plain: state, picture and sound after every frame, on all 25 games | `cargo run --release -p rrc-tools --bin rrc-lockstep 1700 30 roms/*.s?c` |
| The same with the options `Reduce slowdown`, `Reduce flicker`, `Super FX speed` and `Picture on all cores` | as above, with `--reduce-slowdown`, `--reduce-flicker`, `--super-fx=150` or `200` and `--picture-on-all-cores` before the ROMs |
| How many late frames `Reduce slowdown` makes fit: 146 of 151 in Aladdin, 96 of 100 in Mega Man X | `cargo run --release -p rrc-tools --bin rrc-slowdown aladdin roms/Aladdin.sfc`, and `mega-man-x "roms/Mega Man X.sfc"` |
| Pictures a second of Star Fox at each speed of the Super FX: 13.2, 16.4, 19.1 | `cargo run --release -p rrc-tools --bin rrc-star-fox "roms/Star Fox.sfc"` |
| How much runs as compiled code from the first to the third launch | `cargo run --release -p rrc-tools --bin rrc-launches 1500 1800 roms/*.s?c` |
| Where the time of a frame goes | `./profile.py build`, then `./profile.py ROM FRAME` |
| The launch script takes over the files of SAOT, and never changes them | `./test-launch.sh` |
| Compare a game with bsnes, picture by picture | `target/release/rrc-versus ref/bsnes-libretro/bsnes/out/bsnes_libretro.so 1000 60 GAME [SEED]` |

## ROMs in `roms/`

All 25 run: ActRaiser, Aladdin, Battletoads in Battlemaniacs, Breath of Fire II, Castlevania Dracula X, Chrono Trigger,
Donkey Kong Country 1, 2 and 3, Earthworm Jim 1 and 2, Final Fantasy III, F-Zero, Gradius III, Harvest Moon, Zelda A Link to the Past,
Mega Man X, Super Ghouls'n Ghosts, Terranigma, Trials of Mana, Super Mario Kart (DSP-1), Super Mario RPG (SA-1), Star Fox and
Yoshi's Island (Super FX), Street Fighter Alpha 2 (S-DD1).

No game is there for the CX4, DSP-2, OBC1, S-RTC, SPC7110 and ST010. They were only compared with bsnes, command by command. The program in the
CX4 is interpreted, and what that costs was not measured. Star Ocean (S-DD1, 6 MB) and the SPC7110 games run part of their code interpreted.

## Speed

**No number from a device exists.** Estimated Cortex-A53 cycles for a frame, in thousands, by `profile.py` (QEMU and llvm-mca, which know nothing
about cache and branch misses), at the last speed commit, without the training that `package.sh` adds. The mean of 125 scenes: all 25 games, at frames
100, 300, 645, 1,000 and 2,400. `SPEED.md` has what was tried.

| All | Picture | Bus, DMA, main loop | Compiled code | DSP | SPC700 | The rest |
|---|---|---|---|---|---|---|
| 833 | 270 | 171 | 132 | 127 | 112 | 20 |

Half of the scenes take less than 710. The most are 2,673 in Yoshi's Island and 2,553 in Terranigma while it sends its music.

## Blocked

- DSP-3 (SD Gundam GX), ST011 and ST018 (two shogi games): no documentation that may be read, and bsnes does not answer for them without firmware.
  The games start with a message that names the chip.
- DSP-4 (Top Gear 3000): tried again on 1 January 2027. There is a description now, of what the real chip answers
  ([snes-dsp4](https://github.com/StackBlender/snes-dsp4), `docs/commands.md`; its code is GPL and was not read). But bsnes answers otherwise: for command 11 it has the four
  numbers in the opposite order, for 0A other numbers, and for the road (01) other places in each line. Without the game or the chip, nothing tells which
  of them is right. With the game in `roms/`, this can go on.
- `DEVICE_SSH` is empty and `bench/` has no file, so speed on the device is not known.

## What to try on the device

- NextUI and NX Redux: `releases/final/RRC-NextUI-0.4.zip`, unpacked to the top of the card. Games go in `Roms/Super Nintendo (RRC)`. The first start copies
  the saves, states and settings of SAOT, and its log is `.userdata/tg5040/logs/RRC.txt`.
  "RRC Bench" under Tools writes `rrc-bench.txt` to the top of the card. That file in `bench/` helps the most now.
- ZyperOS: `releases/final/RRC-ZyperOS-0.4.zip`. It replaces `ZyperOS/cores/snes9x_libretro.so`.
- Worth trying: `Picture on all cores (experimental)` in the core options. It helped on a PC with four cores, and nobody knows yet whether it does on a device.
