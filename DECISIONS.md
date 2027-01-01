# Decisions

**Does `rrc-tools` depend on `rrc-libretro`?** No, it loads the built `.so` with `dlopen`, as it does with other cores.
The core can then be a plain `cdylib`, and the tests run the very file that is shipped.

**How do ARM64 programs find a C library under QEMU?** `setup.sh` unpacks Ubuntu's `libc6-arm64-cross` into `ref/arm64-libc`.
It needs no root, and the shipped core is tested as it is, dynamically linked.

**`rrc-tools` also depends on `libc`,** which section 3 lists only for `rrc-libretro`: it needs `dlopen`.

**`(dp,X)` in emulation mode with an unaligned direct page:** ares and gilyon's console-checked `cputest` wrap the pointer
in its page, the SingleStepTests do not. The test ROM wins. The 264 cases it concerns are skipped in `cpu_65816.rs`.

**When are internal cycles spent?** All before the memory accesses, not between them. The total is exact, and compiled code
can charge each instruction once. A register access inside a read-modify-write is at most 6 clocks off.

**`rrc-tools` uses `serde`** (which `serde_json` brings in anyway) with typed records: the 3.1 GB of 65816 tests take 6 s
instead of 25 s.

**What is "before a special access" (2.3) for the interpreter?** The bus runs everything that is due (`SnesBus::sync`) at the
start of the access itself. Compiled code leaves before such an instruction and lets the interpreter run it without checking
events first, so both do the same at the same clock.

**Where does a frame begin?** At vertical blank: `run_frame` returns when the picture is complete. Games read the joypads
right after that, so input is as fresh as it can be.

**Which line does a PPU write in the middle of a line change?** Before clock 512 this one, after it the next. ares'
scanline renderer draws at that clock, and lists the five games that need another value.

**When does the CPU take an interrupt?** 12 clocks after the event: 4 for the signal, 8 for the last cycle of an instruction,
which is a constant here. `$4200`, `$4210` and `$4211` still see the event at its exact clock.

**Multiplication and division** finish at once. The hardware takes 8 and 16 cycles, and shows partial results before that.

**One DMA detail:** it runs right after the write to `$420B`, not after one more CPU cycle.

**Which pictures of Peter Lemon's ROMs are not used?** Those that show the original artwork or the state after a button press
(16 ROMs). `bsnes-libretro` decided instead: frame 120 was equal in both, and the test keeps the hash of ours.

**How is bsnes made comparable?** `frontend.rs` turns off its gamma, its blurring of hi-res and its other embellishments.
Then all 65816 and PPU test ROMs show the same frames, apart from the count of frames in loops that poll `$4210`.

**How bright is a brightness of n?** (n + 1) / 16, and 0 is black, as in ares. The plain renderer follows ares' line renderer.

**When does a write to an audio port arrive?** Between two instructions of the SPC700, one cycle after it was made. So the result
does not depend on how often it catches up, and compiled code can do the same. Without that cycle Terranigma lost bytes.

**How finely is the DSP timed?** One sample (32 cycles) at once, instead of ares' 32 steps. A register written in between
counts from the next sample on. A voice can then run over many samples in one go (step 8).

**What of the SPC700 is left out?** The `$F0` test register, and the reads that an instruction does and ignores.

**gilyon's `spctest` is not built:** its assembler `spcasm` needs an unstable Rust. The SingleStepTests cover every opcode.

**Our boot program** was written from the description of the protocol. It spends 25 cycles on a byte, as the original does: with
27, Zelda and Terranigma started a few frames later than in bsnes. With 25 every frame looked at is equal.

**MSU-1** is not emulated: it is an extension made by fans, and goal 1 is about commercial games.

**How is compiled code found while running?** In one hash table by PC and mode together, instead of a table by PC and a check of
the mode. It is smaller, needs no second level, and several modes for one PC are nothing special.

**When does the CPU see a changed I flag?** One instruction later. An interrupt right after `PLP` or `CLI` is judged by the old flag,
where the first version did not look at all. So compiled code can run a `PLP` that leaves the flag alone.

**What do unmapped addresses give to HDMA?** 0. The interpreter knows the last byte on the bus, compiled code does not.

**`rrc-core` uses `libc`** for `mmap` and `mprotect`: the standard library has no executable memory.

**How is compiled code tested before step 7 finds code by itself?** The lockstep tool compiles after every frame what was missing in it.
Both machines go on, so every new piece is compared from its first use.

**x86-64 keeps frame pointers,** which Cranelift needs there for tail calls. The devices do not have them.

**How are waiting loops skipped?** `recomp::wait` recognizes them by their code, and the machine runs one pass in the interpreter. If
that changed nothing, whole passes are skipped. Loops that also write, call or use pointers are not recognized yet.

**The sound unit runs ahead during a skipped wait** until it changes a port. The CPU still sees the old value up to that cycle.

**Two builds:** `package.sh` makes the files in `dist/` with what the compiler learns from running games (`./profile.py train`), which takes
some minutes. `check.sh` leaves only that out. The settings are the same, so what `profile.py` measures is what the devices get.

**Why no fat LTO and only the default number of codegen units?** They took 3 minutes and gave a slower core: 14.55M cycles for the six scenes
together, 14.15M without them.

**What does the compiler learn from?** The six scenes of `SPEED.md`, if the games are there, and the PPU, sound and Super FX test ROMs. With half
of the scenes and no test ROMs, F-Zero and Battletoads took 36% and 51% longer, because nothing had run their ways of drawing.

**A place in work RAM keeps at most 4 versions of its code,** each behind a check of its bytes, and a region is wholly in the ROM or
wholly in work RAM. More versions mean code that changes all the time, which the interpreter runs as fast.

**Exploring runs compiled code too.** The players share what they compile. With the interpreter alone every boundary would look like
an entry point, and a player would get less far in the same time.

**How good are the guesses of `analyze`?** A called routine is assumed to leave the mode as it was. In the first launch after exploring this
found 1% to 12% more of the code in some games and nothing in others, so it may take 10 seconds at most.

**Cranelift's optimizer is off** (`opt_level=none`). It doubled the time to compile and made the code larger, and three games ran at the
same speed on the server. Step 10 looks at it again.

**All ways out of a region share one block.** Each had its own before, and they were a quarter of the code.

**One PC with many modes** is compiled once for each of them, up to 12,000 regions a game. A version for any D would halve the number in two
of 25 games (Trials of Mana, Super Ghouls'n Ghosts) and slow down its code, so it has to wait for a reason.

**`Recompiler: wait`** is a value of the core option that is not offered: the first frame waits until all is compiled, for tests.

**The cache belongs to one build:** `build.rs` makes a number from the sources and `Cargo.lock`. Nobody has to remember a version.

**Why does compiled code call the bus?** Section 5.2 said that it never calls. But register accesses were most of what the interpreter still
ran, and leaving and coming back costs more than a call.

**Not every access is a call.** Through a pointer or an index compiled code leaves, as it learns too late that the address is special.
`$420D` leaves because it changes the mode.

**What does a skipped wait do with HDMA in the middle of an instruction?** The interpreter runs that piece of the pass, if the loop reads
registers: HDMA then starts inside the access, not after it, and takes a few clocks more or less.

**How much of a waiting loop is interpreted?** The first pass and the last run as compiled code, and a jump back leaves the region. The
interpreter then runs one pass to see that it changes nothing. That pass stays there: entering compiled code costs as much as two instructions.

**What does the fast PPU not draw?** Hi-res, sprites with half their height, and direct color. The plain version draws those lines, so there
is one way for each thing until a game shows that these matter.

**How is NEON used?** By the compiler, from plain loops over arrays. Combining layers became 20 times faster without any `unsafe`, and the
same code runs on the server. Intrinsics come only where a loop does not become vector code.

**Does a silent voice cost nothing?** No: it still decodes, because the SPC700 can read when a sample ends, and the last samples decide how
the next one begins. It only skips joining and mixing, which is most of the work.

**How does compiled SPC700 code find the next region?** In a table of 1 MB with an entry for each address and place of the direct page. Direct
branches would be faster, but then every region needs a check of its own bytes, because a game can load another program over it.

**What does compiled SPC700 code do at an address that is not plain memory?** It calls a function and goes on. The first version left to the
interpreter instead, which then ran on to the next jump: 430 instructions a frame in Zelda, and 60 with the calls.

**How does the core know that a line looks the same as before?** By a hash of 64 bits of VRAM, palette, registers and the sprites in the
line. Two different lines with the same hash are possible, but would show a wrong line for one frame about once in 10^19 lines.

**How was a game that hung at its first start missed?** The recompiled SPC700 ran backwards in time when nobody listens, which is how the core
explores a game. No test explored one. Now `exploring_a_game_ends_and_finds_code` does, and the random programs also run silently.

**What of a frame that the frontend does not show?** Nothing is drawn, but sprites are still looked up, because the game can read whether a
line had too many. RetroArch goes on from such a frame when it runs ahead, so its state must be exact.

**Where does the arithmetic of the DSP-1 come from?** From formulas in Nintendo's manual. How each step rounds was found with `rrc-probe`, which
gives commands to bsnes from a test ROM. 517,000 random answers and all special cases that came up are the same.

**When is the DSP-1 ready?** Always. The real chip needs up to 120 microseconds for a command, and games ask before they read. bsnes does not wait
either. In a race of Super Mario Kart both cores stay in step.

**What does command 1F of the DSP-1 give, which reads out its tables?** Zeros. The tables are Nintendo's, and a game has no use for them.

**Does the SA-1 wait while the main CPU uses the same memory?** No, though the real one does. That would need the exact place of both at every
access. Super Mario RPG shows the same pictures as in bsnes, up to 5 frames earlier after 5,000 frames.

**When does the SA-1 run?** When the main CPU uses something that both can see, at the end of a frame, and every 600 clocks while it may interrupt
the main CPU. A loop of the SA-1 that changes nothing in a pass is skipped until something comes from outside. While it rests like that, with its
timer off, nothing the main CPU reads makes it run.

**Where are waiting loops in work RAM remembered?** In a table of eight, with their bytes. Such a loop has no entry among the compiled code, and
looking through it each time took longer than running it.

**When does the SA-1 stop, and when do interrupts reach it?** At boundaries, as the main CPU for late events, so that its compiled code and the
interpreter do the same. It may be up to 16 instructions ahead of the main CPU. Compiled code runs only while the ROM is in its usual place and
the SA-1 may write to all of its own memory, because every game sets that once and the code need not check it.

**What if a game moves the ROM with the registers of the SA-1?** Then the interpreter runs it as long as the ROM is not in its usual place, because
compiled code takes addresses in the ROM as fixed. Super Mario RPG never does it.

**Where does the SA-1 differ from bsnes in the tests?** An NMI needs its enable bit, and the overflow of a sum is bit 7 alone, as ares has it.

**How was the Super FX checked?** 6,800 random programs gave the same in bsnes (`rrc-probe`), and so do Peter Lemon's 58 ROMs. Only banks with
nothing in them differ: 0 here, as in ares. The first 110 programs are `chips/gsu.txt`.

**When does a store of the Super FX arrive?** At once. The hardware takes 5 clocks more, which only the program that made it could see, and it
waits. Only the time is kept. The main CPU may not use the RAM until it has asked whether the chip has stopped.

**How close is the time of the Super FX?** Programs take 0.2% less than in bsnes. Star Fox shows the same pictures, 23 frames earlier after 2,300.

**How far does the Super FX run at once?** To a boundary: behind the delay slot of a jump, behind CMODE, RAMB and ROMB, before STOP, and after 32
instructions. The interpreter and compiled code stop at the same places, so either can go on from the other.

**What of the Super FX is compiled?** Programs in the ROM. Those in its RAM or written into its cache by the main CPU, and rare instructions,
are interpreted: 4% to 6% of the instructions of Star Fox and Yoshi's Island.

**How long is a region of the Super FX?** Up to 512 instructions. With 128, a frame of Star Fox took 4.80M cycles instead of 4.36M.

**How does the core skip a loop that waits for the Super FX?** It lets the chip run ahead to just before its STOP, and then skips the passes of the
loop until there. The last 3 passes before an event, and those with an HDMA in them, are interpreted.

**Why does lockstep take so long on the CPU test ROMs?** They run straight through new code, about 100 regions in every frame, and compiling
those is 98% of the time. It is what the test is for, so it stays.

**How was the S-DD1 checked?** 2,700 answers of random bytes, lengths and channels are those of bsnes; the first are `chips/sdd1.txt`. Two enabled
channels with the same address differ: bsnes takes the lower one, RRC the one that runs. Street Fighter Alpha 2 shows the same pictures.

**When does the S-DD1 unpack?** All of a transfer at once, when the DMA begins, and only from a fixed address. The registers of a transfer cannot
change while it runs, so nobody can see a difference, and nothing of it is in a save state.

**What if a game moves the ROM with the S-DD1?** Up to 4 MB, as for the SA-1: the interpreter runs it until the ROM is back. Street Fighter Alpha 2
never does it. A larger ROM (Star Ocean) moves all the time, so there only the banks that stay are compiled, and it runs on. Not tried with a game.

**Where do the tables inside the CX4 come from?** From formulas, so no firmware file is needed. Their checksum is that of the real chip. The
program that uses them is in the ROM of each game.

**How was the CX4 checked?** Random instructions, programs and programs of several pages gave the same in bsnes, which got the tables from us
(`rrc-probe tables`). One thing differs: bsnes cuts a product that a program writes itself to 32 bits. RRC keeps 48, as ares does.

**What of the CX4 is left out?** The main CPU can always read the ROM, also while the chip uses it. A game cannot want what it would read then.

**What do the chip scripts test?** Each runs three times: interpreted, compiled, and with a new machine from a save state after every frame.

**What of an SPC7110 game is compiled?** Code in its first megabyte, which never moves. For the recompiler (`lasting_area`) the other banks and the
RAM, which can be switched off, are not plain memory, so compiled code asks the bus. Running code goes on when the data move.

**How were the OBC1, the S-RTC and the SPC7110 checked?** Random accesses (about 5,000 answers) gave the same in bsnes. bsnes crashes when the
SPC7110 divides the smallest number by -1; RRC wraps. No game for them is in `roms/`.

**How does a cartridge clock know the time?** The core stays deterministic: the clock counts the time of the console. `rrc-libretro` sets it when the
game begins, from what the frontend saved as `RETRO_MEMORY_RTC`, plus the time since then. A new one gets the time of the player.

**What does a save state do to the clock?** It goes back with the game, as in bsnes. Keeping it would make it run too fast with run-ahead.

**What of the clocks is simplified?** They hold a date and not single digits, so digits that make no date are kept only as far as they fit. The
RTC-4513 is always ready, and its interrupts are not built: ares connects them to nothing either.

**How were the DSP-2 and the ST010 built?** No documentation of the DSP-2 could be found, so its commands come from questions to bsnes. For the ST010
there is a wiki page, but command 5 (it drives a car) is not explained there, and also comes from questions. About 2,500 random answers are the same.

**What is not like bsnes in them?** The DSP-2 says that it is ready, bsnes always gives 0 as its status. After a command that does not exist, bsnes
waits for as many bytes as the command before it, and RRC for none. Dungeon Master and Exhaust Heat II are not in `roms/`.

**Why is release 0.4 made without the DSP-3, DSP-4, ST011 and ST018?** One game each, none of them in `roms/`, and nothing about them that may be
read was found: only the source of other emulators. bsnes answers for the DSP-4 but not for the other three without firmware. The core says on
screen that the chip is missing. The DSP-4 is tried again after steps 10 to 12.

**How do threads share the machine?** `Lent` in `lend.rs`: a part of the machine is given to a thread together with its orders, and is taken back
when somebody needs it. So nothing is ever used by two threads at once, no `unsafe` is needed, and the result cannot depend on the threads.

**When do the threads begin?** Every 16 lines the bus hands over what was written since. This moment is a late event with and without threads, so
that compiled code and the interpreter stop at the same places. The game waits for a thread when it reads `$2138-$213E` or a port of the sound unit.

**How do two threads draw one picture?** Both painters get every order and so have the same memory, and each draws every second line. At the end the
first one copies the lines that the second one drew. It is used when there are 4 cores or more.

**How does the profiler count?** `profile-counter.c` is loaded into QEMU and takes the lines of its log before they become text. That takes seconds, not
minutes. It counts from `run_frames` on, so no run without frames has to be taken off, which had gone wrong for Zelda. Code that a scene needs is
compiled again only when a source outside of the PPU and the DSP changes, so its build gets its number from `profile.py` (`RRC_BUILD_AS`).

**Is QEMU always right?** No. QEMU 8.2.2 of this server fails when four or two lanes of 32 bits are compared with zero (`cmge v.4s, #0` and its like):
every second lane keeps its old value. The plain DSP was compiled to one, so its echo was wrong under QEMU. Now it is written in a way that needs none,
and all games and all tests of the core can run for ARM64. The gate only runs the tests that begin with `neon_`, because all of them take 6 minutes.

**Why are there NEON functions in `apu/dsp/fast/join.rs`?** The compiler did not make vectors out of the loop that joins four samples. A plain twin does
the same on other computers, and is the reference in the test.

**Which model of the processor decides?** Both. llvm-mca's Cortex-A53 lets a calculation wait for the load ahead of it, which a real one does not, so it is
unfair to loops that mix the two. `MODEL=cortex-a55 ./profile.py` has no such fault. Such loops are kept only when they gain with both.

**Why is there assembly in `ppu/fast/look_up.rs`?** Looking up colors is the most frequent loop of the picture. The compiler made one pixel after the other
through one register and waited for every load. A plain twin does the same on other computers, and is the reference in the test.

**Which processor does QEMU emulate for the profiler?** A Cortex-A53. Its default has instructions that copy memory of any length, and the C library
used them, so every copy looked free. The C library is found by its bytes, because QEMU knows no names in it.

**Where may compiled code of the Super FX begin?** Also after a prefix (`FROM`, `WITH`, `ALT`), which is in the key then. Keys have 7 bits left, so
not after `TO`, which a program rarely does at a boundary. The interpreter goes on there until the next boundary.

**How is the order of functions given to the linker?** With a linker script that is inserted before `.text`. `zig cc` refuses
`--symbol-ordering-file`. Cargo does not notice when the script changes, so its file name has a digest of its content.

**Which scenes say where the time goes?** Not only the six of `./profile.py all`. A look at all 25 games at frames 1000 and 2400 found Gradius III
at 7,678 thousand cycles, because its echo reads four bytes among the variables of the program. The six are for comparing two versions,
and all games are looked at again before each release.

**Why can a region be entered at each of its nodes?** Compiled code stops at any node when its time is up, and each such place used to become a
region of its own. That was 60% to 85% of all compiled bytes: the same instructions again, up to a dozen times. One comparison at the start of a
region costs less than 1% of a frame, and a game is explored in a half to a third of the time.

**How can a game slow down less than on the console?** With an option that stops the clock for up to half a frame when a frame is late (2.4 of the
design). FastROM helps Aladdin but not Mega Man X, and a faster CPU needs other compiled code. The owner approved this on 31 December 2026 as
the new step 11.

**Which options come with step 12?** The owner chose `Super FX speed`, `Reduce flicker` and the experiment `Picture on all cores` on 31 December 2026. Screen size, cropped borders, a speed
display and going on where a game was left are the frontend's work.

**Is there an app for ZyperOS?** No. The owner wants SAOT to be a core only, so route B, the last step until 31 December 2026, was removed.
The core already runs in the player of ZyperOS, which has save states and fast-forward.

**What comes at the end?** On 31 December 2026 the owner asked for a build after each step from step 10 on, all of them kept
(12.1 of the design), and for a source that is ready for GitHub under the name RRC (12.2). That is step 13. The builds before it still have the name SAOT.

**How much must an idea for speed gain?** 5% on any ROM, no longer 1%. The owner decided this on 31 December 2026. It holds for all ideas from then on,
and for the end of step 10 too: three in a row under 5% (8.4 of the design).

**Why does step 11 begin before step 10 is finished?** The owner put step 10 on hold on 1 January 2027, until further orders: the core is fast enough for now, and the next
steps matter more. An idea that was not finished then is kept in `refs/old/speed-on-hold`, on the owner's computer. When only step 10 is left, the work counts as done.

**How does the clock stand still while the CPU goes on?** `now` goes on and everything else is moved back, because compiled code and all events
compare with `now`. A second clock for the CPU would cost a subtraction at each access, also with the option off. Whether a hold begins or ends
depends only on the program and its registers, so that lockstep holds.

**When does a changed option count?** From the next frame. The core asks the frontend once per frame whether an option is new, as libretro means it.
The recompiler and the threads are still chosen when a game is loaded.

**Where are the options that change a game?** In one struct, `Options`, which the machine keeps over a reset. The recompiler and the threads are not in it:
they never change what a game does.

**How are 150% counted?** As the console's time and half of it, rounded down from power on, not from the last look at the chip. So it does not matter how
often the main CPU looks, and plain and compiled code give the chip the same clocks.

**How does `Picture on all cores` use them?** With no more threads than before. A third painter on a thread of its own made every game slower, but the main
thread can draw while it would wait for the picture. The option is chosen when a game is loaded, like `Threads`, and stays off by default, as the owner asked.

**What keeps the old name?** Only the mark at the beginning of a save state, so states go from SAOT to RRC and back. The core options begin with `rrc_` now. On
NextUI the launch script renames them in the copied settings; elsewhere a player has to choose them again.

**What if the saves of SAOT cannot be copied?** Then the PAK starts no game and its log says why. A game that starts without its save writes a new one, and
the old one would never be copied.

**Which version is the final build?** 0.4, in `releases/final/`. 1.0 should wait until somebody has played it on a device.

**Who keeps the list of libraries right?** `third-party.py` writes `THIRD-PARTY.txt` from `Cargo.lock`, and `check.sh` fails when it is out of date. Where a
library leaves the choice of its license, MIT is taken.

**Why is the DSP-4 still missing at the end?** The only description that may be read and the answers of bsnes contradict each other in commands 01, 0A and 11,
and neither the game nor the chip is here to decide. A chip that is a guess would show a broken road and no message. `STATUS.md` has the details.

**How do the built files stop naming the home folder of whoever built them?** `trim-paths` in `Cargo.toml`, which cargo has for this. `package.sh` searches the
core and the bench tool for such names and fails when it finds one.
