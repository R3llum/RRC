# RRC (Rellum Recomp Core): design document

**Revision 2.** RRC is a SNES core for libretro, written in Rust. It recompiles a game's code to ARM64 before the game starts. It needs only the ROM.

The launcher tag, the core file name and the crate prefix all use the name `RRC`. Until version 0.3 it was `SAOT` (SNES, ahead of time). Save states still begin with that word, so that old ones load.

**How to read this:** sections 1 to 8 are the design, 9 is the code rules, 10 is the platforms, 11 is testing, 12 is the order of work, 15 is the evidence behind the choices. Where this document and the hardware disagree, the hardware wins: fix the document in the same commit.

---

## 1. Goals

| | Goal |
|---|---|
| 1 | Play every commercial SNES game, with only the ROM supplied |
| 2 | Be **the fastest possible** on a Cortex-A53 (TrimUI Brick: 4 cores, 1 GB RAM). "Fast enough" is not a reason to stop |
| 3 | Stay simple: small functions, one way of doing each thing |
| 4 | One binary for NextUI, NX Redux and ZyperOS |

When goals 2 and 3 conflict, speed wins **if a measurement shows the gain** (section 8). Without a measurement, the simple version stays.

"Fastest" is two numbers, and both count:

- **Work:** CPU cycles for a frame, all threads added. It decides battery life and heat.
- **Time:** from the start of a frame to the end. It decides fast-forward.

**Not goals:** GPU rendering (section 15), widescreen or HD modes, netplay, cheats, compiling during play, Super Game Boy, Satellaview, and exact timing of undocumented hardware faults.

## 2. The rules for time

### 2.1 Catching up

**The CPU runs ahead. Every other chip has one function, `catch_up(now)`, called only when the CPU needs an answer from that chip or an event is due.**

| Chip | Must catch up when |
|---|---|
| PPU | the CPU reads something only the PPU knows (VRAM, sprite overflow), or the frame ends |
| SPC700 and DSP | the CPU reads `$2140-$217F`, or the frame ends |
| DMA | never: it runs at once and advances `now` |
| SA-1, Super FX, other chips | their registers or shared memory are touched, or an event is due |

A write does not wait. It goes into the chip's **write log** with its time, and the chip applies it when it gets there. This is what lets a chip move to its own thread (section 7.4) with the same results.

### 2.2 The clock

- `now` is a `u64` count of SNES master clocks **that the CPU can use**. An NTSC line has 1,364 clocks, and memory refresh takes 40 of them, so a line counts as 1,324. One function turns `now` into a line and a position, and adds the 40 back. Refresh is therefore never an event.
- An NTSC frame has 262 lines, a PAL frame 312. Odd line lengths are corrected at the end of the frame.

### 2.3 Events

There are only two kinds. **The end of a line is not an event.**

| Kind | Events | Rule |
|---|---|---|
| Exact | NMI, H/V IRQ, end of frame | taken at the right instruction |
| Late | HDMA, on lines where it is active | taken at the first **boundary** after it is due |

A boundary is: after a jump, branch, call or return; after `PLP`, `PLB`, `PLD`, `TCD` and `XCE`, which can set any mode; after an access to anything that is not plain memory; and after 16 instructions without one. The `Instr` table marks them, so the interpreter and compiled code have the same boundaries.

A late HDMA can only be noticed by a program that changes an HDMA table within those few instructions. PPU writes made by HDMA carry the time they were due, so the picture is not affected.

A PPU write in the middle of a line takes effect on the next line. That is wrong for a few games. Do not solve it before a real game shows it.

### 2.4 Less slowdown than the console

A game slows down when its work does not fit into a frame. The core counts the same clocks as the console, so it slows down in the same places, however fast the device is. The core option **`Reduce slowdown: off | on`**, off by default, gives such a frame more time:

- Shortly before vertical blank, if the program is still working and not in a waiting loop, `now` stands still while the CPU goes on. No event is due and no chip moves in that time, so picture, sound and input keep their pace.
- Inside the core, `now` does go on, so that compiled code counts as always. Position and real time stay, and all that is due moves back by the length of the longest hold (`bus::hold`). At the end `now` and all that is due go back again.
- It ends when the program waits, or after **half a frame** of clocks (131 lines). The limit is needed: a program that waits for a line, a timer or the sound program would never go on.
- The program waits when it goes back for another pass of a waiting loop (5.6), or at `WAI` and `STP`. Compiled code says in the status it leaves whether it did, so interpreter and compiled code end a hold at the same instruction.
- Code is compiled as before, with the same costs, so a saved cache serves both settings.
- With the option off it must cost nothing that can be measured on a device. `SPEED.md` has the estimate.

Scenes that slowed down on the console play faster with it, and so are harder. That is why it is off by default.

## 3. Parts

A Cargo workspace with three crates. No more without a written reason in `DECISIONS.md`.

| Crate | Holds | May depend on |
|---|---|---|
| `rrc-core` | all emulation and recompilation, no files | `cranelift-*`, `sha2`, `crc32fast`, `libc` (executable memory) |
| `rrc-libretro` | the C interface, files, input, the writer thread | `rrc-core`, `libc` |
| `rrc-tools` | test runner, comparisons, benchmark (never shipped in the core) | both, `serde_json` |

Modules of `rrc-core`:

| Module | Job |
|---|---|
| `decode` | bytes to an `Instr`. The only place that knows the instruction format |
| `interp` | runs one `Instr`. The reference for all behavior |
| `recomp` | turns decoded code into machine code. One shared back end, one front end for each processor: 65816 (also SA-1), SPC700, Super FX |
| `analyze` | finds code from the entry points and the miss log |
| `cache` | the compiled code in memory and its file format |
| `bus` | memory map, registers, DMA and HDMA, scheduler |
| `ppu` | drawing: a plain version that is the reference, and a fast version |
| `apu` | SPC700, DSP, timers, ports |
| `cart` | ROM header, mappers, SRAM, enhancement chips |
| `machine` | owns all of the above and runs a frame |

Chips never call each other. They go through `bus`. State is plain owned structs: no `Rc`, no `RefCell`, no global mutable state, no trait objects on a hot path.

## 4. Decoder and interpreter

- `decode` uses one constant table of 256 rows: operation, addressing mode, base cycles. The operand length comes from the mode and the M and X flags.
- `interp` splits each instruction in two small steps: work out the address, then do the operation. This avoids 256 separate functions.
- The interpreter checks for exact events after every instruction, and for late ones at boundaries (2.3).
- `recomp` and `analyze` use the same `Instr`, so they cannot disagree with the interpreter about what the bytes mean.

## 5. Recompiler

### 5.1 Regions

The unit is a **region**, not a single block: everything reachable from one entry point through direct branches, up to 512 instructions. Loops stay inside, so the SNES registers stay in ARM registers for the whole loop.

- Calls, returns and indirect jumps leave the region. So does any instruction that sets the mode (5.2) to a value not known when compiling, such as most uses of `PLP`, `PLB` and `TCD`: the next region is then looked up with the new mode. `REP` and `SEP` stay inside.
- A region is made of **nodes**. A node begins at a boundary and ends at the next one, as the interpreter counts them, so an instruction can be in two nodes.
- Entry points are: reset and interrupt vectors, call targets, return addresses, loop starts, the instruction after a special access, and every logged miss.
- A region in the ROM can be entered at each of its nodes. In the table its address then has the number of the node above it, and the region looks at that number only when it is not 0. A direct branch goes there through a **door**, a few instructions that set the number. So a place that is already inside a region does not begin one of its own.
- A region in work RAM is only entered at its start, because the check of its bytes is there (5.7).
- Regions may overlap. The same code compiled twice is fine, but it costs time at the launch and room in the instruction cache.

### 5.2 Mode

A region is compiled for one **mode**: a `u32` that packs D (16 bits), DB (8 bits), M, X, the decimal flag and the FastROM bit. Its key is `(24-bit PC, mode)`. The ROM offset is stored too, and must match if the mapper switches banks.

With the mode known, most addresses are known when compiling:

| Access | Becomes |
|---|---|
| direct page, stack, absolute in WRAM | one plain load or store |
| the same with an index | one range check, then one plain load or store |
| absolute in ROM | a constant, on mappers that cannot switch that bank |
| through a pointer (`[dp],Y`) | the page table (5.4) |
| a load or store at a known address that is not plain memory | a call to the bus, which ends the node |
| the same through a pointer or an index, `$420D`, decimal mode, a changed I flag, `RTI`, `BRK`, `COP`, `WAI`, `STP`, `XCE` | leave the region. The interpreter runs that one instruction |

If one PC is seen with more than 4 modes, compile one version that reads D and DB at run time.

**Compiled code calls only two functions,** to read and to write what is not plain memory (`bus::calls`). Time is right before and after the call, and a node ends there. So only regions with such an access need a stack frame, and nothing is caught in a half-done state.

### 5.3 Registers

Cranelift's `Tail` calling convention passes six integers in registers on ARM64, and its pinned register gives a seventh. They hold everything that matters:

| Register | Holds |
|---|---|
| pinned (`x21`) | one memory block: CPU state, then WRAM, so one base reaches both |
| 1 | `left`: clocks until the CPU must stop |
| 2 to 5 | A, X, Y, S |
| 6 | a `u64` status: N, Z, C and V, packed only when leaving, and above them the key and the count of instructions since the last boundary, when somebody needs them. On the way into a region: the number of the node to begin at |

Flags are kept as plain values, and Cranelift removes those nobody reads.

A region ends by jumping to the next one. If that region is known and its mode is known, it is a direct branch. Otherwise one shared piece of code finds it in a hash table, by PC and mode together.

### 5.4 Page table

2,048 entries of 8 KB, one table for reads and one for writes. An entry is a pointer, with the clock cost in its **top byte**: ARM64 ignores that byte in loads and stores, so one load gives both. An entry of 0 means "leave the region".

Only generated code uses such a pointer directly. Rust code removes the top byte first, and it never goes to a system call.

What a node knows of memory it does not ask twice (`cpu::seen`). An address that is a known value plus a number, at most 64 bytes from one that was looked up before, only has to be in the same page. And a byte or word that was read or written at a fixed place in WRAM is not loaded again, until something else can have been written there.

### 5.5 Stopping on time

After each block: `left -= cost`, and if it is not positive, leave. That is the only check.

The main loop sets `left` to the smaller of: the next late event, and the next exact event minus the longest possible block. When `left` is used up before an exact event, a block still runs if its own longest time fits. The interpreter then walks the last few instructions to the event.

Native and interpreted runs therefore give **the same state at the same clock**. The tests rely on this. Never trade it away.

### 5.6 Waiting loops

This is one of the largest savings: many games wait for half of each frame. A loop can be skipped when one pass leaves the machine exactly as it was.

- The loop has at most 16 instructions, and all it reads is WRAM, ROM, `$4210`, `$4212`, or the audio ports.
- One pass ends with the same registers, and any value it wrote was already there.
- Then `now` moves forward to the last boundary before something it reads can change: an exact event, a change of `$4212`, or a new value from the SPC700. HDMA that only writes to the PPU takes its time on the way and does not end the skipping.
- A loop that only asks `$4212` for the vertical blank does not stop for the end of each line, although it reads that too. It is skipped to a line before the next event, so that the registers are right again when something can see them.
- A loop that latches the beam (`$2137`) and compares the low byte of its line (`$213D`) with a byte, until they are the same, is skipped in the same way: to a line before that one, or before the next event.
- A loop that reads a port of the sound unit, perhaps compares it, and goes back has nothing left of a pass in the next one. So the pass that compiled code has just run stands for all others: the SPC700 runs until it answers, and the time of the answer tells how many passes come before it. None of them is interpreted. Games wait like that for each byte that they send. The loop may also send the same byte again in every pass before it reads (Castlevania does). That changes nothing until the SPC700 clears its ports, which counts as an answer too. Or it reads ports up to three times, as in Harvest Moon, which first reads one until it is twice the same: then the times of all three must be those of a whole pass, and no register or byte that it uses may be left from the pass before.
- A loop that counts is never skipped. `WAI` always is.
- The same rule serves the SPC700 (waiting on a timer or a port) and the SA-1.
- A loop that asks whether the Super FX has stopped is skipped to just before the chip stops, which runs ahead for that.
- A loop that reads the memory inside the SA-1 is skipped if the SA-1 rested during the whole pass: it changes nothing until the main CPU writes to it. The main CPU also reads from a chip that rests without letting it catch up. While the SA-1 works, its compiled code goes on by itself: the shared way out compares the bytes that the loop looks at (two at most) after each block, and leaves when one has changed, when the program does anything else than use plain memory, or when the main CPU has something else to do. So the main CPU sees the change in the same pass as if the SA-1 had caught up for each look.
- Code in work RAM is known only by the bytes that were noted for a region. So a region also notes the bytes of all waiting loops that it goes to. Otherwise the loop would run in compiled code, pass by pass.

A loop that only copies or fills memory does not wait, but it has its own way too (`recomp::repeat`): one block that loads, or not, stores at an address with an index, and moves the index. Compiled code of the main CPU works out how many passes certainly come before the last one, and calls a function that runs as many of them at once as there is time for (`bus::repeat`). It stores one byte or word after the other, as the loop does, because a source may be what the loop has just written. The last pass runs as usual and leaves the registers right. `MVN` and `MVP` are such loops.

### 5.7 Code in RAM

Some games run much of their code from RAM, so it is compiled too, for the 65816 and the SPC700.

- The miss log stores the bytes of the code with its address and mode. The next launch compiles it.
- On entry, a RAM region compares its source bytes with memory. If they differ, the interpreter runs it and logs a miss.
- Stores inside a RAM region check that they do not hit that region.

### 5.8 Saved code

- Regions are placed one after another in one arena, in the order they were first needed, which keeps code used together close together.
- The only relocation allowed is a direct branch to another region (`Arm64Call`). Our code fills it in when the arena is built. It is relative, so the arena works at any address. If a region has any other relocation, it is not compiled.
- Loading: map memory read/write, copy, clear the instruction cache, then switch the memory to read/execute. It is never writable and executable at once.

Use `cranelift-codegen` and `cranelift-frontend` directly, not `cranelift-jit`. Settings: `opt_level=none` (see `DECISIONS.md`), `enable_pinned_reg=true`, `preserve_frame_pointers=false`.

## 6. Launch, play, next launch

1. **Load:** hash the ROM (SHA-256, copier header removed). Read the cache and the miss log.
2. **Analyze:** follow branches, jumps and calls with the mode from all code that is new, for 10 seconds at most. Assume that a called routine leaves M, X, D and DB unchanged. A wrong guess is safe: that key is never looked up. After exploring (3), so that known code comes first.
3. **Explore**, on the first launch only: run the game invisibly, no picture and no sound, one copy on each core, each with different random input, for 20 seconds in total. SRAM is a copy. Every miss is a new entry point, compiled at once and shared by all copies.
4. **Compile** whatever the cache lacks, on all cores. Steps 2 to 4 happen while `retro_run` draws a plain progress bar, so the menu still works.
5. **Play:** nothing is compiled during play. Misses run in the interpreter and are logged.
6. **Next launch:** go to 1. The misses are now entry points.

**Files**, in `<save directory>/rrc/`:

| File | Holds |
|---|---|
| `<hash>.miss` | text, one line for each entry point, in the order first seen: processor, PC, mode, and the code bytes if it is in RAM. Also one line for all graphics that the S-DD1 has unpacked: address, banks and length. Survives every core update |
| `<hash>.cache` | code and index, with format version, core version, CPU type, ROM hash and a CRC32. Any mismatch: delete it and rebuild |

One writer thread saves the miss log at most every 10 seconds, if it changed. Every file is written under a temporary name and then renamed. A failed write is logged once and never stops the game.

A shared database of addresses for known ROMs can be added later. It would use the `.miss` format.

## 7. Chips

### 7.1 PPU

Software, one line at a time, RGB565. All eight modes, sprites, windows, color math, mosaic, offset per tile, Mode 7, hi-res and interlace. Range and time limits for sprites.

The core option **`Reduce flicker: off | on`**, off by default, also draws the sprites and tiles beyond the limits of a line (32 and 34). Only the picture changes: the flags in `$213E` and all else that the game can see stay as on the console. Sprites that a game leaves out itself, for shadows or false transparency, still blink. A few games fill a line on purpose to hide a sprite, and that sprite shows with the option on.

Write the plain version first. It stays as the reference, and draws the lines that are too rare for a fast way: Mode 6, hi-res with interlace, direct color, and sprites of half their height. Then the fast version, which must give the same pixels:

1. **Decode straight from VRAM.** A table of 2 KB turns a byte of a bit plane into eight bytes, one for each pixel, so a tile is a few loads and shifts of 64 bits. There is **no cache of decoded tiles**, so nothing to invalidate.
2. Each layer gives two rows of bytes: color number, and level (the priority, and whether color math applies).
3. Combine the layers 64 pixels at a time: keep the color with the higher level.
4. Look up colors once, at the end. The table already includes the screen brightness.
5. Color math 8 pixels at a time, only on lines that use it. Where only the fixed color takes part, everywhere in 32 pixels, the result depends on the color number alone and comes from a second palette, which is made again when something that it depends on has changed.

NEON comes from the compiler: loops over arrays of known size, without branches. Check that they became vector code, and use intrinsics only where they did not.

Skip work that cannot be seen:

- the sub screen, on lines where no visible pixel uses it
- layers that are off, and those of which all pixels in the line are transparent
- **each line** that would look the same as in the last frame. A hash of all that it depends on tells: comparing the values at each write does not, because games turn the picture off and on in every frame, and HDMA changes registers and puts them back. VRAM has a hash for each of 64 parts, and the palette one for each 16 colors. A drawing can find out which of them it reads, so other changes do not matter. When only backgrounds of which nothing was seen have moved, it is enough to see that they are still empty. A line does so as long as that saves it a drawing, and less and less often while it does not. A line that was drawn again with the settings that it had finds it out sooner, because knowing could have saved that. When nothing was written since the line above and that one stays, three comparisons are enough. If no line changed, pass `NULL` to the frontend, which repeats the picture
- **HDMA that sends the same bytes** to the same registers as in the line before, if nobody else wrote them meanwhile and they do not move an address on. It is not even noted. In some games that is nearly all of it. Only the latches of the registers that are written twice must be made up for before the next write that uses them. A whole line in which no channel changed anything is only compared with the next one: when all bytes are the same again, each channel moves on, and nothing else is done. Otherwise a channel whose settings are the same, and whose registers nobody else wrote, only compares or notes its bytes.
- everything but the state, when the frontend says it will not show the frame (`GET_AUDIO_VIDEO_ENABLE`)

Unroll NEON loops so that no instruction waits for the one before it. The A53 runs in order and does not hide such waits.

### 7.2 Audio

The SPC700 and the DSP follow ares. Output is the DSP's own rate and the frontend resamples it.

- The **SPC700 is recompiled** with the same back end. Its code is always in RAM, and the whole program can be replaced at any time. So every jump between regions goes through a table with an entry for each address, and an entry is filled only when the bytes of its region were compared with memory. A write to a page with compiled code empties the entries that were made from that byte. The place where a region ran out of time is an entry too, so that the interpreter only runs the few instructions until the next one. Most of the time not even these are left: the main CPU sees nothing of the SPC700 but the ports, so a piece of code that uses no port after its time may end late. Only the end of a frame is exact, because the state may be saved there. No region has to check itself. Many sound programs write the address where received bytes go into an instruction of their own. If the region itself writes there, the operand is not compared, and is read when the instruction runs.
- Its time is exact to the instruction. A node runs only if its last instruction begins in time, and the interpreter runs the rest. Registers, and pages that the DSP uses, are read and written by two functions (`apu::calls`), like those of the bus. Where such a call is rare, it keeps all registers (`recomp::bridge`). It takes longer, but the region then does not save any registers for a call that it does not get to.
- **Waiting loops of the SPC700** are found while it runs, because half of the games call routines in them or write bytes that do not change. When it jumps back to a place with the same registers as the last time, one pass is run and watched. If it leaves nothing behind, all passes are skipped until a timer that it read ticks, or a byte of the main CPU arrives. Such a pass is remembered with everything that it used, and as long as all of that is the same, the loop is skipped again without running a pass. This is kept for eight places, by the low bits of their address. Compiled code compares the registers itself and only leaves when they are the same.
- The **DSP** runs one voice at a time over many samples, instead of all voices one sample at a time. It lags behind the SPC700, by 128 samples at most, and catches up before anything changes that it reads: a register, or a byte that it reaches in the samples that it is behind. A table with a byte for each page says where such bytes can be, and only for writes there, near a place where a voice can be, the headers of the sources are followed. Page 0 has a byte for every four of its own, because programs have their variables there, and some have an echo of four bytes at address 0 among them. It also catches up before the SPC700 reads what the DSP writes: three kinds of registers, and the bytes that the echo writes in those samples. When a register of one voice changes or is read, or its key, only that voice catches up, and all are mixed later (`dsp::fast::lag`). Voices that are silent and have no pitch read nothing, and many programs leave the voices that they do not use like that, at address 0. Decoded blocks of the sources are kept, and are compared with memory each time, so nothing has to be invalidated.
- The 64-byte boot program is **written new**, with the same behavior at the ports. It is compiled too. While it covers the end of memory, no other code is, because that might read there. When it comes or goes, all entries of the table are emptied.

### 7.3 Enhancement chips

No firmware file is ever required, included or downloaded.

Two cartridges have a clock. It counts the time of the console. Between two launches, `rrc-libretro` moves it on by the real time that has passed.

| Order | Chip | How |
|---|---|---|
| 1 | DSP-1, 1B | reimplemented |
| 2 | SA-1 | second instance of the same interpreter and recompiler, with its own page table. `recomp::view` holds what differs: what is at an address, and how long an access takes |
| 3 | Super FX | interpreter as the reference, then recompiled with the same back end. In its games it is often the largest cost. A `LOOP` that only draws points of one color is compiled as whole rows of eight, and one that only fills memory with a word as one call. The byte behind a jump runs in any case, so it is compiled with the jump. Its operand comes from where the jump goes. A region holds the places after each `LINK`, so that a routine can return without leaving it. The addresses of the banks in use are values like the registers, and `ROMB` and `RAMB` change them |
| 4 | CX4, DSP-2, OBC1, S-DD1, SPC7110, S-RTC | reimplemented. What the S-DD1 has unpacked is kept, as games load the same graphics again and again. What the miss log knows of that is unpacked before the game starts (6) |
| 5 | DSP-4, DSP-3, ST010 | reimplemented |
| 6 | ST011, ST018 | last. Two games. May stay undone, and then the core says so on screen |

The core option **`Super FX speed: 100% | 150% | 200%`**, 100% by default, gives the Super FX more clocks in the same time. It has its own `now`, so only the way from the console's time to its own changes. Costs inside compiled code stay, and a saved cache serves all speeds. A state is saved in the console's time, so it loads at any speed. `Reduce slowdown` (2.4) does not help these games when the CPU waits for the chip. A game that ties its pace to the pictures it finishes may play faster.

### 7.4 Threads

A chip on its own thread reads its write log and publishes how far it has come. `catch_up(now)` then means "wait until it has reached `now`". Callers do not change, and the result is the same with or without threads.

| Thread | Runs |
|---|---|
| Main | 65816, bus, DMA, enhancement chips |
| Picture | PPU |
| Sound | SPC700 and DSP |
| Second picture | half of the lines, if the measurement says so |

- The main thread waits for both at the end of the frame, so there is **no added input lag**.
- A waiting thread spins for some tenths of a millisecond, then sleeps. Waking it takes longer than the time between two batches of lines.
- The option `Threads: off` runs everything on the main thread. Tests use both.

**Picture on all cores.** The core option `Picture on all cores (experimental): off | on`, off by default, counts from the next start of a game. No line belongs to a painter from the start: whoever comes to a block of eight lines first draws it, and what is known of the block from the last picture goes with it. There are two painters on threads and a third one on the main thread. The third one begins when the main thread needs the picture and would otherwise wait, so no core gets a second thread to run. It needs four cores, as the second picture thread does. `SPEED.md` has the times and the ways that were slower.

## 8. Speed

### 8.1 Where the time goes

Recompiling the 65816 is only the first step. Once it is done, **drawing and sound are the largest costs**, and most of the remaining work is there (section 15).

### 8.2 How to measure

| What | How | Trust it for |
|---|---|---|
| Speed on the device | `rrc-bench` on the Brick: cycles for each frame and each part | everything. It is the only real speed |
| ARM instructions | `./profile.py`: a scene of a game under `qemu-aarch64 -d exec,nochain`, counted for each function | comparing two versions of our own code |
| Estimated A53 cycles | the same tool: the executed blocks through `llvm-mca -mcpu=cortex-a53` | comparing two kernels. It knows nothing about cache or branch misses. `MODEL=cortex-a55` is the cross-check for loops that mix loads and calculations (`SPEED.md`) |

Measure one change at a time. A change in one place can move the compiler's work in another, so check that the part you changed is the part that got faster.

`rrc-bench` also runs the SNES cores already on the device (`snes9x`, `mednafen_supafaust`) on the same ROMs and reports them side by side. **Being faster than both, on every ROM, is the least that is acceptable.** It is not the finish line.

### 8.3 Always on

`opt-level = 3`, `panic = "abort"`, `target-cpu = cortex-a53`. No fat LTO and no single codegen unit: both made the picture slower (`SPEED.md`). `package.sh` also uses **profile-guided optimization**: `./profile.py train` builds with `-Cprofile-generate` and runs scenes of games and all PPU and sound test ROMs under `qemu-aarch64`, then the core is built with `-Cprofile-use`. The functions that ran are linked next to each other, first those of the picture, then those of the sound, then the rest, so that each thread fits the instruction cache. The scenes must run every way of drawing, because code that none of them runs becomes up to 50% slower. No memory allocation inside a frame.

### 8.4 The list

Every item is tried. An item stays if it gains at least 5% of a frame's work or time, on any ROM, without a loss above 1% on another. (Until 31 December 2026 it was 1%. What was kept under that rule stays.) The numbers before and after go into the commit message and into `SPEED.md`. Items that fail are recorded there too, so nobody tries them twice.

Without a device, decide by the other two measures and mark the item "not confirmed on a device". When numbers from a device arrive, check those items first.

1. Threads (7.4): picture, then sound, then second picture
2. NEON for color math, Mode 7, sprites and offset per tile
3. DSP: NEON across the four filter taps or across voices
4. DMA: copy whole runs, and VRAM in 16-bit words
5. Hardware registers that hot code uses often (multiply and divide, `$2118`) handled inside regions
6. Small called routines compiled into the caller's region
7. Guess the return address after a call and check it, instead of looking it up
8. Reading the page table less often when a loop walks through one page
9. Order of functions and data, to fit the 32 KB instruction and data caches

**On hold:** the owner stopped this search on 1 January 2027, until further orders. Try no new ideas for speed on your own. What steps 11 to 13 need to run well is part of those steps.

**Finished means:** the list is used up, the three largest remaining costs have been named from a profile, and three new ideas in a row for them each gained under 5%. An idea that the profile shows cannot gain 5% is not built, and counts as one of the three.

## 9. Code rules

### 9.1 Always

1. One function, one job. At most **60 lines**, at most **5 parameters**, cognitive complexity at most **15** (Clippy checks all three).
   The one exception is a flat `match` with one short line for each arm. Mark it `#[allow]` with a reason.
2. If a function is hard to name, split it. If two functions are always called together, join them.
3. Prefer a table to a branch, a branch to a trait, a plain struct to a pattern.
4. No macro where a function would do. No generic where one type is used.
5. No code for later. No option nobody asked for.
6. A comment says why, not what.

### 9.2 MISRA C++ 2008 and 2023, applied to Rust

Those rules are written for C++, so they are followed by intent. The project is **guided by MISRA, not MISRA compliant**, and must never claim otherwise. The rule texts are sold by MISRA: do not copy them into the repository.

| MISRA concern | In this project |
|---|---|
| Undefined behavior, uninitialized data, dangling pointers | the compiler prevents it outside `unsafe` |
| Type conversions | `as` only when it cannot lose data, or when dropping bits is the point and the name says so (`low_byte`). Otherwise `from` or `try_from` |
| Integer overflow | say what is meant: `wrapping_`, `checked_` or `saturating_`. Overflow checks are on in tests |
| Dynamic memory | only while loading a game |
| Recursion | none. `analyze` uses a work list |
| Every case handled | no `_` arm on this project's own enums |
| Unused results and dead code | warnings are errors |
| Error handling | `Result` for anything outside the program. No `unwrap`, `expect` or `panic` outside tests |
| Global mutable state | none, except the single core instance that libretro needs |
| Pointers and low-level code | `unsafe` only in `cache::exec`, in the memory fast path, in the functions that compiled code calls and the ones that start it, in NEON functions and in `rrc-libretro`. Each block has a `// SAFETY:` comment |
| Departures from a rule | listed in `DEVIATIONS.md`: the rule's subject, where, why |

### 9.3 Proposed: rules that fit Rust better

**Status: ACCEPTED** (the owner changes this word to `ACCEPTED` or `REJECTED`. While it says PROPOSED, only 9.1 and 9.2 apply.)

| Guideline | Why it may fit better | Recommendation |
|---|---|---|
| MISRA C:2025 Addendum 6 | MISRA's own review of which rules apply to Rust. Replaces guessing in 9.2 | adopt |
| Safety-Critical Rust Coding Guidelines (Safety-Critical Rust Consortium) | written for Rust, covers `unsafe`, which is where this project's risk is. Still being written | adopt for `unsafe` code |
| Rust API Guidelines | naming and interface conventions | adopt for public items |
| The Power of 10 (NASA/JPL) | ten short rules. Most are already in 9.1 and 9.2 | adopt, except its rule on the number of assertions |
| MISRA C++ 2008 | replaced by the 2023 edition | drop, keep 2023 |

### 9.4 Checks

`./check.sh` is the only gate. It runs `cargo fmt --check`, `cargo clippy` with warnings as errors, all tests, the ARM64 build and `shellcheck`. Every commit passes it.

## 10. Platforms

One file, `rrc_libretro.so`, for ARM64 Linux. Build with `cargo zigbuild --target aarch64-unknown-linux-gnu.2.28`, so it does not need a newer C library than the devices have. No other shared library is needed at run time.

The core must work with software frames in RGB565, and must not ask for a hardware renderer: NextUI's player does not offer one. It provides save states of a fixed size, SRAM through `retro_get_memory_data`, two joypads, and input names.

### 10.1 NextUI and NX Redux: one PAK

Read `ref/NextUI/PAKS.md` and `ref/nx-handheld/.dev/PAKS.md` first.

```
Emus/tg5040/RRC.pak/launch.sh
Emus/tg5040/RRC.pak/default.cfg
Emus/tg5040/RRC.pak/rrc_libretro.so
Emus/tg5040/RRC.pak/{LICENSE,CREDITS.md,THIRD-PARTY.txt}
Roms/Super Nintendo (RRC)/
```

- The tag is `RRC`, not `SFC`: NX Redux ignores a user's PAK that has the tag of a bundled one.
- `launch.sh` starts the player with the core beside it. Before that it copies the saves, states, slots and settings of SAOT if RRC has none yet, and starts no game if that fails: without its save, a game would write a new one, and the old one would never be copied. `test-launch.sh` checks it with BusyBox.
- Both systems find a PAK in `Emus/tg5040/`, so one zip serves both.
- A second PAK, `Tools/tg5040/RRC Bench.pak`, runs `rrc-bench` on every ROM in that folder, with our core and with the SNES cores it finds on the device (8.2). It writes `rrc-bench.txt` to the top of the card.

Scripts must work with the device's BusyBox: no `nohup`, `setsid` or `unzip`. Never ship a static glibc program: it stops with "kernel too old" there.

### 10.2 ZyperOS

ZyperOS runs games with its own libretro player, Diatom. There is no documented way to add a core to its list. So the same `.so` is put over one of its optional SNES cores: `ZyperOS/cores/snes9x_libretro.so`, with the original kept beside it. The player then picks **snes9x** in the game's Core row. ZyperOS's source allows for a user's own build under a core's name, but a system update may put the original back.

**RRC is only a core.** There is no app of its own: save states, going on where a game was left, the size of the picture and fast-forward are the player's work.

## 11. Testing

| Level | What | Passes when |
|---|---|---|
| Instructions | SingleStepTests for the 65816 and SPC700 | registers, memory and cycle counts match. Any skipped case is listed with a reason |
| Hardware | `gilyon/snes-tests`, `PeterLemon/SNES` | the test ROMs report success or match their picture |
| **Lockstep** | the same ROM and input in two machines: one interpreter only, plain PPU, no threads; one with everything on | the hash of the state, the picture and the sound is the same after every frame. On a difference, the tool finds the first bad region or line |
| Outside reference | the same ROM and input in `bsnes-libretro`, loaded by the test tool | pictures are compared and differences reported for review. Small timing differences are normal, so this does not fail the build |
| Games | every ROM in `roms/`, one hour of game time with seeded random input | no crash, the picture changes, lockstep holds |
| ARM64 | the lockstep test under `qemu-aarch64` | same hashes as on the server |

ROMs come from the owner, in `roms/`. That folder is never committed, and commercial ROMs and firmware are never downloaded.

## 12. Order of work

Each step ends with `./check.sh` passing, a commit, and `STATUS.md` updated.

| Step | Work | Done when |
|---|---|---|
| **0** | workspace, lints, `check.sh`, `package.sh`. A core that shows a color test | the packages are built and their layout is checked |
| **1** | `decode`, `interp` | the 65816 tests pass |
| **2** | `bus`, clock, events, DMA, LoROM and HiROM | the CPU test ROMs pass |
| **3** | `ppu`, plain version, fed by a write log | the PPU test ROMs match |
| **4** | `apu`, fed by a write log | the SPC700 tests pass, and test ROMs with sound play |
| **5** | `rrc-libretro`: input, SRAM, save states. `rrc-bench`. **Release 0.1**, interpreter only | the ROMs without special chips run. Playable on the device |
| **6** | `recomp` for the 65816, main loop, waiting loops | lockstep holds on every test ROM and game ROM |
| **7** | `analyze`, `cache`, miss log, exploring, code in RAM, progress bar. **Release 0.2** | on the third launch at least 98% of instructions run native, or `STATUS.md` explains why not |
| **8** | `ppu` in NEON, SPC700 recompiled, DSP by voice. **Release 0.3** | lockstep holds, and each is faster than the version it replaces |
| **9** | enhancement chips, in the order of 7.3. **Release 0.4** | each chip has its own tests, and any owned ROM that uses it runs |
| **10** | speed (section 8), with threads first. **Version 0.1**, a build that is kept (12.1) | **ON HOLD since 1 January 2027, until the owner orders otherwise. Skip it and go on with step 11.** Before that, `releases/0.1/` gets the build of the last finished commit. If the step is taken up again: "Finished" in 8.4 |
| **11** | the option `Reduce slowdown` (2.4). **Version 0.2** (12.1) | replaying late frames from the same state with it on, at least 96% fit into one frame in Aladdin and 96% in Mega Man X. All 25 games run with it on, and lockstep holds with it on. With it off, state, picture and sound are the same as before. `releases/0.2/` holds the build |
| **12** | the options `Reduce flicker` (7.1), `Super FX speed` (7.3) and `Picture on all cores` (7.4). **Version 0.3** (12.1) | With `Reduce flicker` on, a test with more than 32 sprites and 34 tiles in a line shows all of them, all 25 games run, the state after every frame is the same as with it off, and lockstep holds. With it off, nothing changes. Star Fox and Yoshi's Island run at each speed, lockstep holds at each, and `SPEED.md` says how many pictures a second Star Fox finishes at each. At 100% nothing changes. With `Picture on all cores` on, lockstep holds on all 25 games, and `SPEED.md` has the times with it off and on. If it is not faster in any game after three real attempts, it is left out, and `SPEED.md` says why. `releases/0.3/` holds the build |
| **13** | the name RRC, and all that a public repository on GitHub needs (12.2). Last of all, the **final build**, which is kept (12.1) | the list in 12.2 is done, a fresh clone passes `./check.sh` after `./setup.sh`, and `releases/final/` holds the build |

### 12.1 Builds that are kept

The owner wants a build **after each step from step 10 on**, and nothing overwrites them. Make it when the step is done, before the next one begins. Step 10 is on hold, not done, and its build is made from where it stopped. If it is taken up again, what comes of it gets the next number, and 0.1 stays as it is.

| After step | Version | Folder |
|---|---|---|
| 10 | 0.1 | `releases/0.1/` |
| 11 | 0.2 | `releases/0.2/` |
| 12 | 0.3 | `releases/0.3/` |
| 13, the last one | final | `releases/final/` |

A step that is added later gets the next number, and the last step always gives the final build. The numbers of earlier releases in the table of steps do not matter for this. `version` in `Cargo.toml` is 0.1.0 for the first one and goes up with them. The final build has version 0.4.

- Each folder has both zip files, with the version in their names, and a text file with the commit, the date, the SHA-256 of each and what is new since the one before. The commit gets a tag: `kept-0.1`, `kept-0.2` and so on, and `final`. The tags before `final` are on the owner's computer only, under `refs/old/`.
- `/releases/` is in `.gitignore`. Add it before the first build is copied there.
- They are made by `./package.sh`, from a commit that passes `./check.sh` and lockstep on all games in `roms/`, and copied from `dist/`.
- Nothing may change or delete a folder there once it exists. If it exists, stop and leave it. `package.sh` keeps writing to `dist/` only, and builds for testing go on as before.

### 12.2 Ready for GitHub

The project gets the name **RRC (Rellum Recomp Core)**. The owner publishes it. Never create a repository, add a remote or push.

- **Name:** in the documents, crates, files, scripts, messages and what the player shows. Core options keep their meaning. `SAOT` stays only where old files need it, and in the notes about the past.
- **Nobody loses a save.** Save states made by SAOT still load, whatever their mark. On NextUI, the tag of the PAK decides the folders of saves and states: the launch script copies what is in the old ones when the new ones do not exist, and never deletes anything. The old PAK may stay on the card beside the new one.
- **`README.md`:** what it is, which systems and games it runs on, how to install it, the core options, how to build it, what is still missing, and thanks to the sources. It says that no games come with it, and that it is not connected with Nintendo.
- **`.gitignore`:** ROMs, saves, states, firmware, packages, logs, `device.env`, `__pycache__/` and all that is built or fetched.
- **Nothing private or not ours,** in any file and in the whole history: names of people, addresses, home folders, keys, ROMs, firmware, or code without a license that allows it. The public history begins with version 0.4, by the owner's order. If something gets in again, list it in `STATUS.md` for the owner.
- **Licenses:** `LICENSE` and `CREDITS.md` are complete, also for all crates that are linked in, and the packages contain them.

## 13. Sources and credit

**Every borrowed idea or line is credited.**

- **ares** is the base for hardware behavior. Its license is ISC, which requires its notice to be kept: `Copyright (c) 2004-2025 ares team, Near et al`. Everything is rewritten in Rust, and is still treated as derived from ares. RRC is under ISC too.
- `CREDITS.md` lists each source: name, authors, license, version or commit, and what it was used for. Documentation counts.
- A file that follows someone's code starts with their name, the original path and the commit.
- Authors named inside the code are credited by name. Example: the SPC7110 decompressor in ares names neviksti and talarubi.
- **Never read for implementation, and never copied:** snes9x, snesrecomp (their licenses forbid commercial use), and bsnes, higan, supafaust, snes-retro-go-sd and ZyperOS's system code (GPL). Their published measurements in section 15 are credited as ideas. `bsnes-libretro` is only run, by the test tool, and is never shipped.
- Code with no clear license is not used.
- The documentation to follow: fullsnes (Martin Korth), the SNESdev Wiki, the Super Famicom Development Wiki, and the WDC W65C816S data sheet. When they disagree with ares, a test ROM decides. If no test covers it, follow ares and note it in `DECISIONS.md`.

## 14. Known risks

| Risk | Answer |
|---|---|
| The analysis misses code | the interpreter runs it, and the next launch compiles it |
| Too much code is compiled, and the 32 KB instruction cache suffers | order of first use (5.8), and measure region size limits of 128, 256 and 512 |
| Threads wait for each other when a game loads sound data | the read waits by spinning. Measure it on loading screens |
| A game needs timing inside a line | known limit. Collect real cases in `STATUS.md` before doing anything |
| A system blocks executable memory | detect it at load and run in the interpreter, with a message |
| Compiled code is wrong | lockstep finds the block. The core option `Recompiler: off` keeps the game playable |
| DSP-1 is not exact | small errors change the game's behavior. Compare against `bsnes-libretro` over long runs |

## 15. Evidence

Measured or read on 28 December 2026. "Estimate" means the `llvm-mca` model of the Cortex-A53, with no cache or branch misses. **Nothing here was measured on a Brick.**

### Our own tests

| Question | Result | Decision |
|---|---|---|
| Shape of compiled code: one 65816 loop, same results and clocks in all four | block by block with registers in memory (revision 1): 174 ARM instructions a pass, 334 cycles (estimate). Region with page table: 69 and 98. **Region with D and DB known: 25 and 37.** LLVM -O3 on the same: 19 and 30 | regions, known mode |
| Can regions be linked and moved? | direct branches filled in by our own code, state in the pinned register, no stack frame. Ran correctly at two addresses under QEMU | 5.3, 5.8 |
| Pointer with the cost in its top byte | works under QEMU, and Linux documents it for ARM64 programs | 5.4 |
| Every line an exact event (revision 1) | in a simulation, 12% to 27% of instructions fall to the interpreter, depending on block length | 2.3 |
| Drawing a background layer, for a frame | pixel by pixel from decoded tiles: 958K cycles (estimate). NEON from decoded tiles: 451K. NEON straight from VRAM, four tiles at a time: 328K. **With a table of 64-bit values: about 270K**, measured in the core | 7.1 |
| Combining three layers, for a frame | simple loop: 282K cycles (estimate). Unrolled: 62K | 7.1 |
| LLVM instead of Cranelift | about 18% fewer cycles in this loop. It would need a very large library on the device and far longer compile times, for a part that is no longer the largest | stay with Cranelift |

### Slowdown

Measured on 31 December 2026 with a throwaway program: a script plays Aladdin's first level and parts of the eight main stages of Mega Man X. Each stretch of work that took two or three frames ran again from the same state in other ways. The numbers are how many then fit into one frame.

| Way | Aladdin, of 151 | Mega Man X, of 100 | Decision |
|---|---|---|---|
| FastROM for all code | 139 | 1 | no: it helps only games that run from slow ROM |
| CPU at twice the speed | 144 | 98 | no: costs are part of compiled code, so each game would be compiled twice |
| A quarter of a frame more | 143 | 89 | too little |
| **Half a frame more** | **146** | **96** | 2.4 |
| A whole frame more | 147 | 98 | little gain over half a frame |

Aladdin switches FastROM on when it starts, and then clears `$420D` by mistake in a loop that resets the registers from `$4200`. Mega Man X runs 99.99% of its instructions from fast ROM.

### Other projects

| Source | What they measured | Used in |
|---|---|---|
| `Macs75/snes-retro-go-sd`, `docs/` at `332a181` (Cortex-M7, in order like the A53) | 134 games: 60 wait in loops that a general rule skips, half of the frame in the typical one. 50 more need only a more general rule. In the scenes they list, drawing takes 1.05M to 2.05M cycles a frame, the DSP about 530K, the SPC700 321K to 882K. Skipping the unseen sub screen: 32% less drawing in one game. In one level of Star Fox, half of the 65816 code runs from RAM. Super FX code compiled for each game: from 102% of the time available to 25%, together with a faster pixel routine | 5.6, 5.7, 7.1, 7.2, 7.3 |
| `mstan/snesrecomp`, `docs/PERFORMANCE.md` at `eab7bcb` | profile-guided optimization: 14% to 22% less CPU time in six games | 8.3 |
| `magnopaz/DemonsCrestSNESRecomp`, `README.md` at `855305d` | recompiling the CPU alone does not beat a good emulator. Crossing between compiled and interpreted code is a real cost | 5.2, 5.5, 8.1 |
| supafaust, its README and users' reports | draws on a second thread. Users report full speed on Cortex-A53 handhelds where other cores drop frames | 7.4, and the one to beat |

### Considered and rejected

| Idea | Why not |
|---|---|
| Drawing with the GPU | NextUI's player takes finished pictures only, so the image would have to be read back. Drawing in NEON on a spare core leaves little to gain |
| Mapping SNES memory with page faults | needs signal handlers inside someone else's program, and with the mode known most accesses are already one instruction |
| A cache of decoded tiles | slower than decoding in our test, and needs invalidation |
| Compiling with LLVM on a PC for known games | possible later: the cache format does not care who made the code. Small gain today |
