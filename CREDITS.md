# Credits

Every borrowed idea or line is listed here. Files that follow someone's code also say so at the top. `THIRD-PARTY.txt` has the licenses of
all libraries that are linked into the core.

| Source | Authors | License | Version | Used for |
|---|---|---|---|---|
| [ares](https://github.com/ares-emulator/ares) | ares team, Near et al | ISC | `e4500a5` | the base for hardware behavior |
| [libretro.h](https://github.com/libretro/RetroArch) | The RetroArch team | MIT | API version 1 | numbers and layouts of the C interface (`crates/rrc-libretro/src/ffi.rs`) |
| [NextUI](https://github.com/LoveRetro/NextUI) `PAKS.md`, after MinUI by Shaun Inman | LoveRetro and contributors, Shaun Inman | PolyForm Noncommercial 1.0.0 | `b6ec134` | how a PAK starts a core, and which folders it uses (`package/nextui/`). The script is our own, and nothing of NextUI is shipped |
| [NX Redux](https://github.com/nx-redux/nx-handheld) `.dev/PAKS.md` | nx-redux contributors | GPL-3.0 | `c8bc1fe` | where a PAK may be put. Nothing of it is shipped |
| [SingleStepTests 65816](https://github.com/SingleStepTests/65816) | Thomas Harte and contributors | MIT | `307c63f` | instruction tests of the 65816. Run, not shipped |
| [SingleStepTests SPC700](https://github.com/SingleStepTests/spc700) | Thomas Harte and contributors | MIT | see `setup.sh` | instruction tests of the SPC700. Run, not shipped |
| The work on the S-DD1 by Andreas Naive | Andreas Naive | read only as it is in ares | | the format of its compressed graphics (`crates/rrc-core/src/chips/sdd1/`) |
| The work on the SPC7110 by neviksti and talarubi | neviksti, talarubi | read only as it is in ares | | how its graphics are packed (`crates/rrc-core/src/chips/spc7110/unpack.rs`) |
| [Super Famicom Development Wiki, "Capcom Cx4"](https://wiki.superfamicom.org/capcom-cx4-hitachi-hg51b169) | Overload, Dr. Decapitator, byuu, Jonas Quinn, Segher, qwertymodo, zsknight, anomie | documentation | read in December 2026 | which table is where in the CX4 (`crates/rrc-core/src/chips/cx4/tables.rs`) |
| [Super Famicom Development Wiki, "ST010"](https://wiki.superfamicom.org/st010) | The Dumper, Matthew Kendora, Overload, Feather, Dr. Decapitator, byuu | documentation | read in December 2026 | the commands of the ST010 (`crates/rrc-core/src/chips/st010.rs`) |
| [plumemu, pull request 131](https://github.com/cochimbo/plumemu/pull/131) | cochimbo | only its description was read | December 2026 | the scale and rounding of each of these tables, and their checksum |
| [bsnes-libretro](https://github.com/libretro/bsnes-libretro) | Near, the libretro team | GPL-3.0 | see `setup.sh` | only run by `rrc-versus`, to compare pictures, and by `rrc-probe`, to compare chips: how the DSP-1 rounds, all of the DSP-2 and command 5 of the ST010 were found by giving it commands and looking at the answers. That behavior was worked out by the authors of its emulation of these chips. Its source is not read |
| [Hackaday, "Overclocking In An SNES Emulator"](https://hackaday.com/2019/08/14/overclocking-in-an-snes-emulator) | Jonathan Bennett, about bsnes by Near | article | August 2019 | the idea of more CPU time while picture and sound stand still (2.4 of `DESIGN.md`). No code was read |
| [Supafaust](https://github.com/libretro/supafaust) | the Mednafen team, the libretro team | GPL-2.0 | README and users' reports, December 2026 | the idea of drawing on a second thread (7.4 of `DESIGN.md`). No code was read. `rrc-bench` runs it on a device to compare the speed |
| [snes-retro-go-sd](https://github.com/Macs75/snes-retro-go-sd), from [sylverb's](https://github.com/sylverb/snes-retro-go-sd), after jshsakura's port of [LakeSnes](https://github.com/angelo-wf/LakeSnes) | Macs75, sylverb, jshsakura, angelo-wf | GPL-2.0, parts MIT | `docs/` at `332a181` | measurements of 134 games: waiting loops, the unseen sub screen, compiled Super FX code (15 of `DESIGN.md`). No code was read |
| [SNESRecomp](https://github.com/RetroPortingToolKit/snesrecomp) | mstan, the RetroPortingToolKit team | PolyForm Noncommercial 1.0.0 | `docs/PERFORMANCE.md` at `eab7bcb` | the gain of profile-guided optimization (8.3 of `DESIGN.md`). No code was read |
| [Demon's Crest Recompiled](https://github.com/magnopaz/DemonsCrestSNESRecomp) | magnopaz | MIT | `README.md` at `855305d` | that recompiling the CPU alone is not enough, and what it costs to cross into an interpreter. No code was read |
| [Snes9x](https://github.com/snes9xgit/snes9x) | the Snes9x team | its own, noncommercial | | options against slowdown and flicker, and for a faster Super FX, were there long before. No code was read. `rrc-bench` runs it on a device to compare the speed |
| FastROM patches, the [SA-1 patch for Mega Man X](https://retrorgb.com/sa-1-patch-for-mega-man-x-released.html), [SA-1 Root](https://github.com/VitorVilela7/SA1-Root), [Data Crystal on Aladdin](https://datacrystal.tcrf.net/wiki/Disney%27s_Aladdin_(SNES)) | kandowontu; Bosn; Vitor Vilela; contributors of Data Crystal | articles and descriptions | read in December 2026 | that slowdown in these games can be cured, which led to `Reduce slowdown` (2.4 and 15 of `DESIGN.md`). No patch was used |
| [libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo) | its authors | BSD-style | read in December 2026 | which NEON instructions are slow on a Cortex-A53 (`SPEED.md`) |
| [snes-dsp4](https://github.com/StackBlender/snes-dsp4) | StackBlender, for Super Apollo | GPL-3.0 or later | `docs/commands.md`, January 2027 | a description of the DSP-4, which RRC does not have yet. Its code was not read |
| [ZyperOS](https://github.com/tarikbc/ZyperOS) | tarikbc and contributors | GPL-3.0 | `fbb3dc1` | its documentation: where a core goes. Nothing of it is shipped |
| [SNESdev Wiki](https://snes.nesdev.org/wiki/) | its contributors | documentation | read in December 2026 | the timing of the console |
| [W65C816S data sheet](https://www.westerndesigncenter.com/wdc/documentation/w65c816s.pdf) | the Western Design Center | documentation, not redistributed | | the main processor |
| [snes-tests](https://github.com/gilyon/snes-tests) | gilyon | MIT | `5ecdf55` | the wrap of `(dp,X)`, and test ROMs. Run, not shipped |
| [SNES](https://github.com/PeterLemon/SNES) | krom (Peter Lemon) | none stated | `350b394` | test ROMs. Run, not shipped, and no code was used |
| [SNES Development Manual, Book II](https://archive.org/details/SNESDevManual) | Nintendo | documentation, not redistributed | as scanned there | the commands and formulas of the DSP-1 (`crates/rrc-core/src/chips/dsp1/`) |
| [sneslab.net](https://sneslab.net/wiki/DSP-1) | its contributors | documentation | read in December 2026 | the same commands, and which opcodes repeat them |
| [cc65](https://github.com/cc65/cc65) | the cc65 authors | zlib | fetched by `setup.sh` | assembles gilyon's test ROMs. Not shipped |
| [fullsnes](https://problemkaputt.de/fullsnes.htm) | Martin Korth | documentation | undated web page | cartridge headers and memory maps (`crates/rrc-core/src/cart/`) and the transfer protocol of the boot program (`crates/rrc-core/src/apu/boot.rs`) |
| [Cranelift](https://github.com/bytecodealliance/wasmtime/tree/main/cranelift) and regalloc2, and the crates they use | the Bytecode Alliance and contributors | Apache-2.0 WITH LLVM-exception, some MIT or Apache-2.0 | 0.139.1 | makes the machine code. Linked into the core |
| [crc32fast](https://github.com/srijs/rust-crc32fast), [libc](https://github.com/rust-lang/libc) | Sam Rijs, Alex Crichton; the Rust project | MIT or Apache-2.0 | see `Cargo.lock` | checksums, and the interface to the system. Linked into the core |
| [sha2](https://github.com/RustCrypto/hashes) and the crates it uses | the RustCrypto developers | MIT or Apache-2.0 | see `Cargo.lock` | names the files of a game. Linked into the core |
