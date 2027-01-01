# RRC (Rellum Recomp Core)

A Super Nintendo core for libretro, made for small ARM64 handhelds. Before a game starts, RRC translates its program to ARM64
machine code. So the device runs the game's own instructions directly, and does not have to work them out one by one while you play.

**No games come with it.** You need your own. RRC is not connected with Nintendo, and not made or approved by it.

Until version 0.3 its name was SAOT.

## Where it runs

| System | How |
|---|---|
| NextUI and NX Redux, on devices that use the platform `tg5040` (TrimUI Brick and Smart Pro) | a PAK |
| ZyperOS | it takes the place of an SNES core |
| Other ARM64 Linux systems with a libretro frontend and glibc 2.28 or newer | copy `rrc_libretro.so` to the cores |

RRC is tested on a PC, and the ARM64 version in an emulator of such a CPU (QEMU). An earlier version was played on a handheld and ran smoothly, with
working save states. **The speed on a device was never measured,** and this version has not been played on one yet. The PAK has a tool that measures it.

## Which games run

Games without a special chip, and those with one of these: Super FX, SA-1, DSP-1, DSP-2, S-DD1, CX4, OBC1, S-RTC, SPC7110, ST010.

25 games were tested, among them Chrono Trigger, Star Fox, Super Mario RPG, Yoshi's Island and Street Fighter Alpha 2. `STATUS.md` has the list.

What is still missing:

- The chips DSP-3 (SD Gundam GX), DSP-4 (Top Gear 3000), ST011 and ST018 (two shogi games). The core shows a message when a game needs one.
- Effects that change the picture in the middle of a line. They take effect on the next line.
- The games for CX4, DSP-2, OBC1, S-RTC, SPC7110 and ST010 were never run. Only the chips were compared with another emulator.

## Installing

**NextUI and NX Redux**

1. Unpack `RRC-NextUI.zip` to the top of the card.
2. Put your games in `Roms/Super Nintendo (RRC)`, as `.sfc` or `.smc`.

The first start of a game takes longer, because its code is translated then. A bar shows how far that is. Later starts use what was saved.

"RRC Bench" under Tools plays each game for one to two minutes, with RRC and with the SNES cores on the device, and writes the times to
`rrc-bench.txt` at the top of the card.

*If you used SAOT:* move your games from `Roms/Super Nintendo (SAOT)` to `Roms/Super Nintendo (RRC)`. The first start copies your saves,
save states and settings. The old ones stay where they are. The old PAK may stay too, but the two do not share saves after that.

**ZyperOS**

1. Keep a copy of `ZyperOS/cores/snes9x_libretro.so` from your card.
2. Unpack `RRC-ZyperOS.zip` to the top of the card. It replaces that file.
3. Choose **snes9x** as the core of the game. That is RRC now.

A system update may put the original core back.

## Core options

| Option | Values | What it does |
|---|---|---|
| Recompiler | **on**, off | Translates the game. Off is slow, and only there to find mistakes |
| Threads | **on**, off | Draws the picture and makes the sound on other CPU cores |
| Reduce slowdown | **off**, on | Gives a game more time for a frame when it needs it, so it slows down less than on the console. Such scenes get harder |
| Reduce flicker | **off**, on | Shows all sprites of a line. The console shows at most 32, so sprites blink when there are more |
| Super FX speed | **100%**, 150%, 200% | Makes the chip in Star Fox, Yoshi's Island and others faster, for smoother 3D |
| Picture on all cores (experimental) | **off**, on | Draws the picture on more CPU cores. It makes many games faster, and a few slightly slower |

The first two and the last one count from the next start of a game, the others at once.

## Building

On Ubuntu 24.04, with about 10 GB of free space:

```
./setup.sh     # once: tools, documentation and test ROMs. It asks for your password to install packages
./check.sh     # all tests
./package.sh   # the files for the devices, in dist/
```

`./package.sh` first lets the compiler learn from running games. It uses the games in `roms/`, and the free test ROMs when
there are none. `./package.sh untrained` leaves that out.

To add to the code, read `DESIGN.md` first. `SPEED.md` has all measurements, and `DECISIONS.md` the reasons.

## Credits

RRC stands on the work of many people. Most of them never heard of it, and none of them is responsible for its mistakes. This is everything that made it possible:
code, documentation, tests, tools, and ideas. [`CREDITS.md`](CREDITS.md) has the exact versions, the licenses, and the files in which each was used.

### How the console works

| Who | What RRC owes them |
|---|---|
| [ares](https://github.com/ares-emulator/ares) by Near (also known as byuu) and the ares team | The base of RRC. Its processors, picture, sound and most of its chips follow the behavior of ares, written anew in Rust |
| [bsnes](https://github.com/bsnes-emu/bsnes) by Near and its contributors, and [its libretro version](https://github.com/libretro/bsnes-libretro) | The judge. RRC was compared with it, picture by picture and chip by chip. What the DSP-2 does, how the DSP-1 rounds and one command of the ST010 were learned from its answers. Its code was not read |
| Andreas Naive | The format of the graphics that the S-DD1 unpacks |
| neviksti and talarubi | The format of the graphics that the SPC7110 unpacks |
| [fullsnes](https://problemkaputt.de/fullsnes.htm) by Martin Korth | Cartridge headers, memory maps, and how the sound processor receives its program |
| [Super Famicom Development Wiki](https://wiki.superfamicom.org/) | The [CX4](https://wiki.superfamicom.org/capcom-cx4-hitachi-hg51b169): Overload, Dr. Decapitator, byuu, Jonas Quinn, Segher, qwertymodo, zsknight and anomie. The [ST010](https://wiki.superfamicom.org/st010): The Dumper, Matthew Kendora, Overload, Feather, Dr. Decapitator and byuu |
| [SNESdev Wiki](https://snes.nesdev.org/wiki/) and [SnesLab](https://sneslab.net/wiki/DSP-1), by their contributors | Documentation of the console, and the commands of the DSP-1 |
| [plumemu](https://github.com/cochimbo/plumemu) by cochimbo | The scale and rounding of the tables in the CX4, from the description of a pull request |
| [snes-dsp4](https://github.com/StackBlender/snes-dsp4) by StackBlender, for Super Apollo | A description of the DSP-4. RRC does not have that chip yet |
| Nintendo's [SNES Development Manual](https://archive.org/details/SNESDevManual), and the [W65C816S data sheet](https://www.westerndesigncenter.com/wdc/documentation/w65c816s.pdf) by the Western Design Center | The formulas of the DSP-1, and the main processor. Neither is included here |

The contributors of bsnes, as its own list names them: Andreas Naive, Ange Albertini, anomie, AWJ, BearOso, Bisqwit, blargg, byuu, Łukasz Krawczyk, Danish, DerKoun, DMV27, Dr. Decapitator,
endrift, Fatbag, FitzRoy, gekkio, GIGO, Hendricks266, hex_usr, ikari_01, jchadwick, Jonas Quinn, kode54, krom, Lioncash, Lord Nightmare, lowkey, Matthew Callis, Max833, MerryMage,
mightymo, Nach, ncbncb, neviksti, OV2, Overload, p4plus2, quequotion, qwertymodo, RedDwarf, Richard Bannister, Ryphecha, segher, Sintendo, SuperMikeMan, Talarubi, tetsuo55, TmEE,
TRAC, wareya and zones.

### Ideas

No code came from these projects. Their ideas and measurements did help.

| Who | The idea |
|---|---|
| [Supafaust](https://github.com/libretro/supafaust) by the [Mednafen](https://mednafen.github.io/) team | Drawing the picture on a second thread. It is also the fast core that RRC wants to beat |
| [snes-retro-go-sd](https://github.com/Macs75/snes-retro-go-sd) by Macs75, from [sylverb's](https://github.com/sylverb/snes-retro-go-sd), after jshsakura's port of [LakeSnes](https://github.com/angelo-wf/LakeSnes) by angelo-wf | Measurements of 134 games on a small processor: how much time games spend waiting, and that such loops can be skipped. Also Super FX code that is compiled, and screens that nobody sees and need no drawing |
| [SNESRecomp](https://github.com/RetroPortingToolKit/snesrecomp) by mstan and the RetroPortingToolKit team | How much a compiler gains when it learns from running games |
| [Demon's Crest Recompiled](https://github.com/magnopaz/DemonsCrestSNESRecomp) by magnopaz | That recompiling the main processor is not enough, and that changing between compiled and interpreted code costs time |
| bsnes by Near, explained by Jonathan Bennett in [Hackaday](https://hackaday.com/2019/08/14/overclocking-in-an-snes-emulator) | More time for the processor while picture and sound stand still, which became `Reduce slowdown` |
| [Snes9x](https://github.com/snes9xgit/snes9x) by the Snes9x team, and bsnes | They had options against slowdown and flicker, and for a faster Super FX, long before RRC |
| kandowontu's FastROM patches, the [SA-1 patch for Mega Man X](https://retrorgb.com/sa-1-patch-for-mega-man-x-released.html) by Bosn, [SA-1 Root](https://github.com/VitorVilela7/SA1-Root) by Vitor Vilela, and the page about Aladdin on [Data Crystal](https://datacrystal.tcrf.net/wiki/Disney%27s_Aladdin_(SNES)) | They showed that slowdown in these games can be cured, and led to the measurements behind `Reduce slowdown`. No patch is included or needed |
| [libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo) by its authors | Which NEON instructions are slow on a Cortex-A53 |

### Tests

None of these is included. `setup.sh` fetches them.

| Who | What |
|---|---|
| [SingleStepTests](https://github.com/SingleStepTests) by Thomas Harte and contributors | Tests of each instruction of the [65816](https://github.com/SingleStepTests/65816) and the [SPC700](https://github.com/SingleStepTests/spc700) |
| [snes-tests](https://github.com/gilyon/snes-tests) by gilyon | Test ROMs that were checked on a real console |
| [SNES](https://github.com/PeterLemon/SNES) by krom (Peter Lemon) | Test ROMs for the processors, the picture, the sound and the Super FX, with pictures of the right result |

### Inside the core

| Who | What |
|---|---|
| [Cranelift](https://github.com/bytecodealliance/wasmtime/tree/main/cranelift), regalloc2 (Chris Fallin and the Mozilla SpiderMonkey developers), target-lexicon (Dan Gohman) and parts of Wasmtime, by the Bytecode Alliance | Makes the ARM64 machine code |
| [Rust](https://www.rust-lang.org) and its standard library, by the Rust project | The language that RRC is written in |
| [libretro](https://www.libretro.com) and [RetroArch](https://github.com/libretro/RetroArch), by the libretro and RetroArch teams | The interface between a core and its frontend |
| crc32fast (Sam Rijs, Alex Crichton), libc and log (the Rust project) | Checksums, the interface to the system, messages |
| sha2, digest, block-buffer, crypto-common, hybrid-array and cpufeatures (the RustCrypto developers), typenum (paholg) | Recognizing a game and its saved code |
| hashbrown (Amanieu d'Antras and contributors), indexmap and equivalent (the indexmap authors), rustc-hash (the Rust project), foldhash (Orson Peters), fnv and cfg-if (Alex Crichton), smallvec (the Servo project), bumpalo (Nick Fitzgerald), allocator-api2 (Zakarum), arbitrary (the Rust-Fuzz project), gimli (the gimli authors), libm (the Rust project) | What Cranelift needs |

[`THIRD-PARTY.txt`](THIRD-PARTY.txt) has the license of each one.

### Tools

| Who | What for |
|---|---|
| [Claude](https://claude.com/claude-code) by Anthropic | Wrote the code, the tests and the documents in Claude Code. The owner of the project had the idea, set the goals, made the decisions and tried it on a device |
| [LLVM](https://llvm.org/docs/CommandGuide/llvm-mca.html), with `llvm-mca` | Compiles the core, and estimates how long code takes on a Cortex-A53 and a Cortex-A55 |
| [QEMU](https://www.qemu.org) | Runs the ARM64 core on a PC, for tests and measurements |
| [Zig](https://ziglang.org) and [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) | Build the core for the devices |
| [cc65](https://cc65.github.io) | Assembles test programs |
| serde, serde_json, itoa, zmij, syn, quote, proc-macro2 and unicode-ident (David Tolnay, Erick Tryzelaar, Alex Crichton and contributors), memchr (Andrew Gallant, bluss), heck and stable_deref_trait (Robert Grosse) | Libraries for the test programs and for building. They are not in the core |
| [ShellCheck](https://www.shellcheck.net), Clippy, rustfmt, Python, Git, GCC, GNU Binutils and the GNU C Library, CMake, BusyBox, Info-ZIP, curl, jq, tmux, Ubuntu | Checks, scripts, and everything around them |

### The systems it runs on

| Who | What RRC owes them |
|---|---|
| [NextUI](https://github.com/LoveRetro/NextUI) by LoveRetro and contributors, after [MinUI](https://github.com/shauninman/MinUI) by Shaun Inman | The PAK, and its documentation |
| [NX Redux](https://github.com/nx-redux/nx-handheld) by its contributors | The same PAK runs there |
| [ZyperOS](https://github.com/tarikbc/ZyperOS) by tarikbc and contributors | A place for the core. Its documentation told how |

Thank you also to those who made the Super Nintendo and its games. If your work is missing here, please open an issue, and it will be added.

## License

ISC, see `LICENSE`. `THIRD-PARTY.txt` has the licenses of the libraries inside the core.
