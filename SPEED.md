# Speed

What was tried to make the core faster, with the numbers before and after. Section 8 of `DESIGN.md`.

**Nothing here was measured on a device.** All numbers are estimated Cortex-A53 cycles for a frame, in thousands,
from `./profile.py`, which knows nothing about cache and branch misses. A Brick has 4 cores.

| Scene | Command |
|---|---|
| Zelda | `./profile.py "roms/Legend of Zelda, The - A Link to the Past.sfc" 3000` |
| Mega Man X | `./profile.py "roms/Mega Man X.sfc" 1500` |
| Star Fox | `./profile.py "roms/Star Fox.sfc" 1500` |
| Yoshi's Island | `./profile.py "roms/Super Mario World 2 - Yoshi's Island.sfc" 1500` |
| F-Zero | `./profile.py roms/F-Zero.sfc 1600` |
| Battletoads | `./profile.py "roms/Battletoads in Battlemaniacs.sfc" 500` |

`./profile.py all FOLDER` runs all of them in less than a minute. F-Zero is there for Mode 7, Battletoads for offset per tile.

Until "Whole colors" below, a call counted as 100 cycles, which is what llvm-mca takes when it does not know what is called. That made
code with many small calls look too expensive. Now it counts as a branch. Where the same version was measured both ways:

| Scene | All, old | All, new | Picture | DSP | SPC700 | Bus, DMA, main loop | Compiled code |
|---|---|---|---|---|---|---|---|
| Zelda | 4,173 | 3,248 | 1,784 | 804 | 398 | 91 | 157 |
| Mega Man X | 3,171 | 2,384 | 729 | 774 | 388 | 55 | 383 |
| Star Fox | 3,823 | 2,664 | 650 | 528 | 400 | 387 | 544 |
| Yoshi's Island | 7,890 | 5,595 | 2,778 | 696 | 392 | 768 | 606 |

The same code gives some percent more or less for a part when other code around it changes. Only the number of instructions repeats exactly.

Until the row for tiles and `pmull` below, the profiler also mixed up some blocks: 11 instructions in each scene were unknown to the
disassembler, which moved all blocks after them. The same version measured both ways differs by up to 1% for a frame, and up to 8% for a
large part. The numbers of instructions were always right. So trust no difference below 1% in the older rows. The one that was accepted
for so little, "the bus asks with one comparison", was measured again and gains 1.1% in Yoshi's Island and 0% to 0.6% elsewhere.

Until the row "without what the profiling program does after the last frame", every frame also had a quarter of the time that the program
took to free its list of compiled code: 15 to 310, counted as compiled code. That is the same before and after each change, so the gains
are right, but the older frames are too long by it.

**The model has a flaw.** In llvm-mca's model of the Cortex-A53 an instruction cannot finish before the one ahead of it, so a calculation
after a load waits for that load. A real A53 runs the two together. So the numbers are too high where loads and calculations take turns,
and code that does so on purpose looks slower than it is. The model of the Cortex-A55, which is also in order, does not have this.
`MODEL=cortex-a55 ./profile.py ...` uses it. A change to such loops must gain with both.

Until the row "without the C library's new instructions", QEMU emulated a processor that copies any amount of memory with three
instructions, which a Cortex-A53 does not have. Now it emulates a Cortex-A53, and the C library is a part of its own in the list of the
profiler. The same version costs 26 to 119 thousand cycles more for a frame. Older rows about whole frames are too short by about that,
and nothing that removed copies got credit for it.

## Kept

| What | Scene | Before | After |
|---|---|---|---|
| Picture: layers are combined and mixed in loops that the compiler turns into NEON | Zelda | 5,915 | 3,168 |
| Sound: the DSP lags behind, and runs one voice after the other over many samples | Zelda | 2,313 | 888 |
| Sound: waiting loops of the SPC700 are skipped, and an instruction is read as three bytes at once | Zelda | 3,927 | 1,425 |
| Sound: the SPC700 is recompiled | Zelda | 1,425 | 730 |
| Picture: lines that would look the same as in the last frame stay | Mega Man X | 2,311 | 983 |
| The same, where every line changes: this is what the search costs | Zelda | 3,217 | 3,292 |
| Super FX: it is recompiled | Star Fox | 62,900 | 17,400 |
| Loops that wait for the Super FX are skipped | Star Fox | 17,400 | 4,360 |
| Both of these | Yoshi's Island | 13,900 | 10,240 |

| Whole colors: color math on all three parts of a color at once, 32 pixels in a pass, and no multiplication at full brightness | Yoshi's Island | 8,442 | 7,890 |
| The same | Zelda | 4,516 | 4,173 |
| The same | Star Fox | 3,946 | 3,823 |

The last six rows are whole frames, the others the named part. From here on, with the new count for calls, all rows are whole frames:

| What | Zelda | Mega Man X | Star Fox | Yoshi's Island |
|---|---|---|---|---|
| Before | 3,248 | 2,384 | 2,664 | 5,595 |
| Sound: a voice first finds all places in its source, then decodes block by block, then joins all samples with NEON | 3,101 | 2,268 | 2,542 | 5,462 |
| Picture: a tile that is the same as the one to its left is not decoded again | 2,920 | 2,144 | 2,470 | 5,504 |
| Picture: a loop for each size of tiles, instead of asking for each tile | 2,926 | 2,136 | 2,488 | 5,421 |
| DMA to work RAM through `$2180` as whole runs (fewer instructions in all four, the rest is noise) | 2,950 | 2,168 | 2,532 | 5,320 |
| The bus asks with one comparison whether anything is due | 2,917 | 2,140 | 2,482 | 5,239 |
| Sound: the questions about all 256 pages of its memory look at 16 pages at once | 2,758 | 2,004 | 2,350 | 5,089 |
| Waiting loops: when HDMA comes in a pass, only the instruction that reads a register is run, not the whole pass (the first two are noise) | 2,783 | 2,016 | 2,225 | 5,080 |

Until here the counted frames were the first four after loading a state, when all compiled code still has to be found. From here on, 30 frames
run before them. That shows an ordinary frame: Mega Man X, for one, stands still by then, and most lines stay as they are.

| What | Zelda | Mega Man X | Star Fox | Yoshi's Island | F-Zero | Battletoads |
|---|---|---|---|---|---|---|
| Before | 2,709 | 1,439 | 1,986 | 5,010 | 4,553 | 3,636 |
| Picture: Mode 7 finds the places of all pixels with NEON, then looks them up | 2,708 | 1,444 | 1,980 | 5,015 | 3,723 | 3,612 |
| Picture: offset per tile reads all words of a line first, and chooses without branches | 2,710 | 1,442 | 1,979 | 4,985 | 3,738 | 3,470 |
| Picture: palette, color math and brightness in one pass over 32 pixels, not one after the other over the line | 2,483 | 1,444 | 1,967 | 4,725 | 3,621 | 3,121 |
| Four small things: a write to the PPU costs nothing when no line is to be drawn, masks widen without a multiplication, HDMA visits only the channels that are on, and the DSP looks once for what it reaches | 2,459 | 1,445 | 1,948 | 4,613 | 3,495 | 3,032 |
| Picture: one kind of work after the other for all tiles of a line, and bit planes become pixels with NEON (`pmull`), 8 tiles at a time | 2,317 | 1,447 | 1,939 | 4,116 | 3,492 | 2,470 |
| The same version, measured without the fault described above | 2,329 | 1,453 | 1,944 | 4,151 | 3,528 | 2,476 |
| The same version, without what the profiling program does after the last frame | 2,248 | 1,224 | 1,860 | 3,842 | 3,386 | 2,461 |
| Sound: a steady envelope goes from step to step, a release is a plain loop, and a new block of the source changes neither | 2,188 | 1,181 | 1,843 | 3,806 | 3,351 | 2,404 |
| Sound: the echo writes its ring in one loop, silent voices have no envelope to note, and the outputs of two voices are not copied | 2,136 | 1,140 | 1,788 | 3,735 | 3,300 | 2,350 |
| Sound: joining samples checks once that all are there, and a division finds the end of a block, not a search | 2,092 | 1,105 | 1,762 | 3,695 | 3,280 | 2,322 |
| Picture: a write to a register asks only what this register needs | 2,085 | 1,100 | 1,758 | 3,675 | 3,244 | 2,311 |
| Super FX: the compiler counts the time until the RAM and the ROM are ready when it can, and leaves out masks that nobody needs | 2,086 | 1,103 | 1,725 | 3,658 | 3,247 | 2,312 |

| How it is built: no fat LTO and no single codegen unit. "Before" is what was in `dist/` until then, which nobody had measured | 2,109 → 2,087 | 1,052 → 1,104 | 1,688 → 1,725 | 3,740 → 3,660 | 3,518 → 3,247 | 2,442 → 2,312 |
| Sound: a sample times a volume, a weight or an envelope is one instruction (`SQDMULH`) instead of four, and the filter of the echo makes eight samples at a time | 2,056 | 1,067 | 1,700 | 3,633 | 3,214 | 2,285 |
| HDMA gives the PPU all bytes of a channel at once (the first three do not use it) | 2,056 | 1,068 | 1,703 | 3,606 | 3,163 | 2,266 |
| Picture: a part of 32 pixels without color math takes finished colors, an empty part of the sub screen is not looked up, the look-up is in assembly, and full brightness takes six instructions instead of ten | 1,899 | 1,066 | 1,698 | 3,542 | 3,040 | 2,205 |
| The same two versions with the model of the Cortex-A55 (see below) | 1,866 → 1,730 | 949 → 948 | 1,553 → 1,544 | 3,290 → 3,196 | 2,837 → 2,706 | 2,047 → 1,953 |
| SPC700: a write asks whether that byte is part of compiled code, not whether its page is. Mega Man X has its variables next to its program, and searched all code at each write | 1,899 | 1,009 | 1,698 | 3,546 | 3,041 | 2,205 |
| Picture: Mode 7 finds places in lanes of 16 bits instead of 32, and looks up tiles and colors in assembly: 52 instructions for eight pixels instead of 82 (A55 model: F-Zero 2,706 → 2,562) | 1,900 | 1,011 | 1,699 | 3,548 | 2,876 | 2,209 |
| Sound: before a write near something that the DSP reads, it is asked whether a voice reads that byte, and whether the value is new. Before, every write to such a page made all samples until then | 1,901 | 921 | 1,699 | 3,549 | 2,715 | 2,211 |
| Picture: a line whose settings are the same is drawn only if a part of VRAM that it read has changed. There are 64 parts (A55 model: 1,733 → 1,305, 819 → 818, 1,544 → 1,546, 3,200 → 2,060, 2,422 → 2,429, 1,954 → 1,995) | 1,441 | 918 | 1,699 | 2,275 | 2,725 | 2,228 |
| The same version, without the C library's new instructions (see above; A55 model: 1,335, 852, 1,575, 2,098, 2,580, 2,027) | 1,468 | 948 | 1,725 | 2,310 | 2,844 | 2,258 |
| Sound: all voices use one work area that nobody clears, a voice joins its samples straight into the output, and the 12 samples that it keeps are copied as three fours. Mode 7 does not move its places | 1,419 | 893 | 1,680 | 2,243 | 2,685 | 2,214 |
| Sound: a block of a source that comes again after the same two samples is not decoded again. 2,048 blocks are kept, and 77% to 99.9% of all blocks are found in the first 3,600 frames of the 25 games. A profile begins with none (A55 model: 1,290 → 1,248, 795 → 782, 1,529 → 1,500, 2,032 → 1,993, 2,404 → 2,388, 1,996 → 1,996) | 1,377 | 876 | 1,652 | 2,204 | 2,673 | 2,208 |
| Picture: DMA fills the table of sprites and the palette as whole runs, as it does VRAM, also when the run begins at the upper byte. The lists of sprites and the table of colors are only made again when something in them has changed, not at each write (A55 model: 1,248 → 1,210, 782 → 717, 1,500 → 1,401, 1,993 → 1,934, 2,388 → 2,330, 1,996 → 1,968) | 1,336 | 804 | 1,544 | 2,138 | 2,609 | 2,174 |
| HDMA: which channels are active, and which transfer in this line, are bits of one number each. A line that only counts down in its table needs no call | 1,339 | 808 | 1,525 | 2,115 | 2,535 | 2,167 |
| Super FX: code can begin after `FROM`, `WITH` or `ALT`. Yoshi's Island jumps through a table to such places, and the interpreter went on from there for hundreds of instructions. A line of the program cache is copied in one piece (A55 model: Yoshi's Island 1,910 → 1,677) | 1,346 | 813 | 1,526 | 1,859 | 2,547 | 2,176 |
| Sound: the DSP lags by 128 samples at most instead of 64. A write only makes it catch up when a voice gets to that byte in the samples that it is behind, and the headers say where a source ends. Without that, F-Zero took 2,971, because its program writes the sound of the engine right before it is played (A55 model: 1,216 → 1,169, 722 → 671, 1,386 → 1,362, 1,677 → 1,637, 2,269 → 2,217, 1,966 → 1,905) | 1,293 | 754 | 1,500 | 1,812 | 2,481 | 2,110 |
| Picture: the number that stands for the settings of a line is kept until the next write to a register, not worked out for each line | 1,276 | 734 | 1,494 | 1,821 | 2,502 | 2,120 |
| SPC700: compiled code goes on after it jumped back out of a region, and from where its time ran out. Before, the interpreter ran from there to the next jump, which was a whole pass of a long loop in Star Fox | 1,259 | 718 | 1,356 | 1,817 | 2,469 | 2,111 |
| SPC700: a pass that is watched ends as soon as it differs, and after 16 instructions instead of 64. No waiting loop in 25 games has more (A55 model since the last such row: 1,169 → 1,072, 671 → 624, 1,362 → 1,219, 1,637 → 1,617, 2,217 → 2,180, 1,905 → 1,901) | 1,187 | 705 | 1,343 | 1,790 | 2,438 | 2,102 |
| Super FX: a loop that waits for it moves the time of the next look at the chip, and does not look. An access to a register looks once, not twice (A55 model: Star Fox 1,219 → 1,189, Yoshi's Island 1,617 → 1,595) | 1,187 | 705 | 1,307 | 1,763 | 2,437 | 2,102 |
| Compiled code: both page tables are a multiple of 4 KB away from the base register, which takes one instruction instead of two, and nothing is added to an address in bank 0 | 1,186 | 702 | 1,307 | 1,761 | 2,435 | 2,101 |
| Picture: color math has a loop without halves, which is what games use most, takes its colors from a palette with red and blue swapped (4 instructions to the color of the screen instead of 8), and finds the fixed color at number 0 of the sub screen instead of asking where a layer is | 1,181 | 702 | 1,294 | 1,752 | 2,390 | 2,025 |
| HDMA: the line counters of all channels lie in one number of 64 bits. One subtraction counts them all down, unless a channel has to read its table | 1,181 | 702 | 1,294 | 1,746 | 2,360 | 2,029 |
| Sound: the envelope of a voice runs once over all samples, not block by block. Only a block that ends its source without a loop changes it | 1,162 | 681 | 1,289 | 1,732 | 2,356 | 2,018 |
| Four small things, none of them with more code: both sides of the sound are woven together with vectors, a write near a source that changes nothing asks no voice, Mode 7 finds its first 16 places by multiplication, and a line that stays the same does not save the registers that drawing needs (A55 model since the last such row: 1,071 → 1,046, 624 → 600, 1,189 → 1,175, 1,595 → 1,564, 2,179 → 2,100, 1,903 → 1,835) | 1,158 | 675 | 1,287 | 1,722 | 2,327 | 2,017 |
| Picture: offset per tile finds out where each column goes only when a scroll, the mode or VRAM has changed, not for each line and background | 1,159 | 675 | 1,287 | 1,724 | 2,329 | 1,926 |
| Picture: before the first pixel of a line, color math takes its masks as they are instead of copying them, and asks once instead of twice whether it changes anything | 1,132 | 671 | 1,283 | 1,714 | 2,311 | 1,889 |
| Sound: of a voice whose volume is 0 only the last sample is made, which the SPC700 can read. That is 46% of all voice samples in Breath of Fire II, 30% in Final Fantasy III and 27% in Harvest Moon, but next to none in these six. At frame 1000, Breath of Fire II went from 596 to 570 and Harvest Moon from 1,315 to 1,303 | 1,123 | 670 | 1,278 | 1,710 | 2,307 | 1,865 |
| Sound: the DSP catches up less often, now 5 to 23 times a frame in all games. An echo that does not write stops nobody from reading its ring, a write there matters only if the echo reads that byte in the samples it is behind, and voices that rest at address 0, among the variables of the program, mark no pages. A silent voice only goes through its source. These six did that seldom. Others did it all the time: Gradius III went from 7,678 and 5,967 at frames 1000 and 2400 to 1,055 and 770, Castlevania from 2,674 and 3,796 to 1,036 and 2,723, Yoshi's Island at frame 1000 from 4,665 to 2,898, Earthworm Jim 2 from 1,680 to 665, Terranigma from 1,776 to 1,158 | 1,126 | 667 | 1,258 | 1,690 | 2,313 | 1,858 |
| Picture: mosaic with blocks of one pixel does nothing, and larger blocks are written 16 pixels at a time. Before, every block was a call to the C library: Super Mario RPG went from 8,152 to 3,925 at frame 1000 | 1,121 | 664 | 1,255 | 1,686 | 2,304 | 1,846 |
| SA-1: while it rests, reading from it does not let it catch up, loops that ask its memory are skipped, and DMA from the battery memory moves whole runs. Waiting loops in work RAM are remembered. Super Mario RPG went from 15,515 to 8,860 at frame 6000 | 1,121 | 664 | 1,245 | 1,669 | 2,304 | 1,847 |
| SA-1: its programs are compiled too, and while it works, a loop that waits for it asks its memory without running instructions. Super Mario RPG went from 8,860 to 4,044 at frame 6000. The sums below moved only because the compiler laid out code elsewhere in another way | 1,135 | 667 | 1,251 | 1,680 | 2,322 | 1,878 |
| Compiled code can be entered at each of its nodes, so the same instructions are not compiled again for every place where the time was up. It costs a comparison at the start of each region. The gain is not in these sums: playing 3,000 frames while compiling took 24.5 s of one core in Star Fox and takes 8.5, in Zelda 4.3 and 2.1, and a simulated second level cache misses 861 instead of 1,476 instructions in a frame of Super Mario RPG at frame 6000 | 1,150 | 671 | 1,265 | 1,691 | 2,336 | 1,892 |
| Loops that ask `$4212` for the vertical blank do not stop twice in each line. Super Mario RPG went from 4,044 to 3,107 at frame 6000 | 1,137 | 669 | 1,263 | 1,691 | 2,326 | 1,875 |
| Picture: what the program writes to it byte by byte takes a short way when nothing is due, and writes that go on become one run for the painter. Castlevania went from 2,721 to 1,642 and Super Ghouls'n Ghosts from 2,156 to 1,300 at frame 2400, Zelda from 928 to 797 at frame 1000 | 1,143 | 667 | 1,262 | 1,691 | 2,331 | 1,881 |
| Sound: an echo that nobody hears is not filtered, and a ring of one sample, which six of the 25 games have, has a loop of its own. Before, everything around the filter ran for each single sample. A write near a ring asks no voice when none reads that page. The DSP went from 690 to 306 in Gradius III (frame 6000), 713 to 434 in Earthworm Jim (2400), 479 to 236 in Donkey Kong Country 3 (1000) and 411 to 130 in Super Ghouls'n Ghosts (2400) | 1,121 | 663 | 1,259 | 1,681 | 2,313 | 1,843 |
| In the same row: compiled code reads the beam and the ports of the sound unit the short way when nothing is due, which took Star Fox from 1,726 to 1,285 at frame 6000, and HDMA to `$2132` goes to the picture at once | | | | | | |
| Sound: compiled code does not stop for each byte that the main CPU writes to a port, only when it reads a port after one has arrived. Earthworm Jim writes 634 bytes in a frame, and went from 1,848 to 1,359 at frame 2400 | 1,121 | 663 | 1,262 | 1,680 | 2,304 | 1,851 |
| Picture: a line finds out which parts of VRAM it reads whenever that saved a drawing the last time. Before, it did so only after 8 to 24 drawings with the same settings, and games that move in each second or third frame never got there: of 70 lines drawn in a frame, 20 came out as they were. Star Fox (frame 1000) 1,881 to 1,410, Donkey Kong Country 2 (1000) 1,206 to 863, Yoshi's Island (1000) 2,889 to 2,372 | 1,125 | 667 | 1,262 | 1,593 | 2,300 | 1,834 |
| Picture: a background of which no pixel is seen in a line is left out before its pixels are made, which is 28% of them, and the scroll of a background that is off does not count. Gradius III (6000) 1,940 to 1,574, Donkey Kong Country 3 (1000) 1,600 to 1,365, Castlevania (2400) 1,360 to 1,257. The mean of 75 scenes (25 games at frames 1000, 2400 and 6000) went from 1,246 to 1,193 with both rows | 1,105 | 657 | 1,245 | 1,593 | 2,277 | 1,841 |
| Picture: a line that finds out what it reads also notes which of 16 groups of colors it uses, so colors that change elsewhere do not matter. Backgrounds of which nothing was seen may move as long as they stay empty. Scrolls count only as far as they have an effect. All parts of VRAM are compared once for a picture, not those of each line. Trials of Mana (6000) 2,093 to 1,335, Final Fantasy III (6000) 1,910 to 1,535, ActRaiser (2400) 1,195 to 925, Battletoads (2400) 1,029 to 786. The mean of 75 scenes went from 1,193 to 1,154 | 1,007 | 663 | 1,268 | 1,584 | 1,719 | 1,851 |
| Picture: a line that was drawn again with the settings that it had finds out what it reads in that drawing and in the next one, because knowing could have saved it. The parts of VRAM are found once for a row of tiles. Terranigma (2400) 1,304 to 1,212, Trials of Mana (6000) 1,340 to 1,225, Chrono Trigger (2400) 735 to 652, Aladdin (6000) 1,097 to 1,002. After 130 frames instead of 30 Trials of Mana gains 18%, Terranigma 13%, Donkey Kong Country 3 10%, and over 32 frames no scene loses more than 0.9%. The mean of 75 scenes went from 1,154 to 1,142, and after 130 frames from 1,152 to 1,131 | 1,014 | 661 | 1,265 | 1,573 | 1,736 | 1,857 |
| Picture: only the groups of 16 colors that have changed are converted again, not all 256 colors. Donkey Kong Country makes a gradient with one new color in each line: 1,857 to 1,651 at frame 6000, and 1,553 to 1,366 at 2400. Battletoads (6000) 902 to 828. The mean of 75 scenes went from 1,142 to 1,134 | 1,014 | 662 | 1,265 | 1,577 | 1,737 | 1,858 |
| SA-1: while the main CPU only asks for the same one or two bytes again and again, the compiled code of the SA-1 goes on by itself and compares them after each block. Before, it was started again for each look, 500 cycles for about one block. And a region in work RAM notes the bytes of the waiting loops that it goes to: Super Mario RPG waits in such loops, and half of the passes ran in compiled code. Super Mario RPG (6000) 2,776 to 1,962, at 2400 1,926 to 1,780, at 1000 1,891 to 1,768. The mean of 75 scenes went from 1,134 to 1,118. No other game has an SA-1 | 1,014 | 662 | 1,265 | 1,577 | 1,737 | 1,858 |
| A word that the CPU itself writes to VRAM is noted as a count behind the first one, and a call of its own does only that. Before, each was two entries of the log and went through all that a register can be. Castlevania (2400) 1,261 to 1,101, Super Ghouls (2400) 994 to 927, Zelda (1000) −1.3%. The worst loss is 0.5%, Earthworm Jim (1000). The mean of 75 scenes went from 1,118 to 1,113 | 1,014 | 661 | 1,265 | 1,573 | 1,736 | 1,857 |
| A loop that latches the beam and asks whether it is in a certain line is skipped to a line before that one. Star Fox runs 1,600 passes of it in a frame, seven instructions with three reads of registers each: at frame 6000 1,276 to 772. The mean of 75 scenes went from 1,113 to 1,107. No scene loses 1% | 1,015 | 661 | 1,268 | 1,582 | 1,738 | 1,854 |
| HDMA that sends the same bytes to the same registers as in the line before is not noted, if nobody else wrote them. In Final Fantasy III that is 99% of 1,475 transfers in a frame: 1,385 to 1,006 at frame 1000, 1,523 to 1,138 at 6000, 2,269 to 1,899 at 2400. Star Fox (6000) 772 to 680, Breath of Fire II (2400) 797 to 724, Yoshi's Island −3%. The only loss of more than 1% is one scene of Donkey Kong Country 2, where every line gets something else: 687 to 695, and +0.6% in all three. The mean of 75 scenes went from 1,107 to 1,084 | 1,016 | 661 | 1,269 | 1,499 | 1,700 | 1,797 |
| A byte that compiled code writes to the sound unit or to work RAM through its port takes the short way when nothing is due before it is done, as reads do. Final Fantasy III writes 550 bytes in a frame to `$2180` (−3% to −6%), Earthworm Jim 630 to `$2141` (−5%). The mean of 75 scenes went from 1,084 to 1,080 | — | — | — | — | — | — |
| HDMA that is left out: the three parts of the fixed color are told apart, as games use a channel for each. And the pattern of a transfer is a small value, not a list behind a pointer. Yoshi's Island (6000) 1,811 to 1,726, Final Fantasy III −1% to −2%. No scene loses more than 0.6%, the mean of 75 stays at 1,079 | 1,016 | 661 | 1,269 | 1,494 | 1,696 | 1,797 |
| Lines of one color that the Super FX draws, a row of eight points at a time (Star Fox at frame 2400: 1,694 to 1,634) | 1,017 | 663 | 1,266 | 1,491 | 1,692 | 1,790 |
| What the SPC700's code reaches from its base register is before the RAM, not 64 KB behind it, so an instruction can hold the distance. Going in and out took 99 estimated cycles, 141 times in a frame of F-Zero | 1,004 | 655 | 1,255 | 1,480 | 1,680 | 1,787 |
| Numbers that follow from other numbers are worked out while compiling. A word that the Super FX reads or writes at an even address is one access, not two bytes (compiled code of Star Fox 426 to 392, of Yoshi's Island 318 to 303) | 1,002 | 652 | 1,220 | 1,462 | 1,677 | 1,783 |
| Loops of the Super FX that fill memory with a word run in one call. Star Fox clears its picture so, 4,000 words in a frame: 1,381 to 1,235 at frame 1000 and 1,694 to 1,592 at 2400, both with the row before | — | — | — | — | — | — |
| What a node knows of memory is not asked twice: an address close to one that was looked up before only has to be in the same page, and a fixed place in work RAM is loaded once. Clocks of a load are multiplied with shifts and sums. Earthworm Jim −1.3% at frame 1000, eleven other scenes −0.2% to −0.7% | 1,001 | 648 | 1,217 | 1,462 | 1,678 | 1,789 |
| Calls that compiled code of the SPC700 rarely needs keep all registers, so that its regions save fewer. The table that says where the DSP reads has a mark for every four bytes of page 0, is made without loops, and a page with only addresses of sources asks no voice. Gradius III 703 to 609 at frame 1000 and 1,310 to 1,204 at 6000, Castlevania 710 to 659, F-Zero −1.6% at 6000 and more at 2400. None of 15 scenes loses | 992 | 641 | 1,209 | 1,448 | 1,644 | 1,788 |
| After a line that stays as it is, the next ones with nothing written in between only compare three numbers, instead of mixing all that they depend on into one. A line took 175 cycles, whatever it showed. Gradius III −3.6%, Star Fox (6000) and Street Fighter Alpha 2 −3.0%, six of 15 scenes 2% or more less, and none more | 979 | 620 | 1,202 | 1,425 | 1,638 | 1,792 |
| Lines of HDMA that are like the line before compared as a whole. Final Fantasy III −13% (frame 1,000), −7% (2,400); Breath of Fire II −5%; Star Fox at frame 6,000 −5%. F-Zero, where nearly every line is new, +0.3 to +0.7% | 738 / 979 | 453 / 620 | 920 / 1,197 | 1,010 / 1,373 | 1,294 / 1,646 | 1,443 / 1,763 |
| A channel of HDMA that goes on where nobody has disturbed it only compares its bytes, or notes the new ones, without finding out again what its registers mean. At frame 1000: Final Fantasy III 773 to 754, F-Zero 874 to 861, Battletoads 1,360 to 1,352. At 2400: F-Zero −1.7%, Battletoads −1.2%. No scene loses more than 0.4%. To keep a list of these channels at each write to the PPU cost Castlevania 1.4%, so they look for themselves when they send | — | — | — | — | — | — |
| SA-1: a pass of a waiting loop that changes nothing is not run again each time the main CPU lets the chip catch up, 270 times in a frame, and after a write of the main CPU one pass is enough to see that, not two. Super Mario RPG 1,668 to 1,574 at frame 1000, 1,716 to 1,656 at 2400, 1,919 to 1,896 at 6000. No other game has an SA-1 | — | — | — | — | — | — |
| Sound: a waiting loop of the SPC700 that was watched once is known again by all bytes that a pass uses, those of its code too, and skipped without running a pass. Each game waits 5 to 35 times in a frame, and one watched pass took about 3,000 cycles. At frame 1000: Super Ghouls'n Ghosts 534 to 494, Gradius III 588 to 569, Mega Man X 744 to 726, Street Fighter Alpha 2 −1.0%, Trials of Mana −0.9%. At 2400: Gradius III −8.0%, Donkey Kong Country 3 −1.3%. In Zelda the registers differ each time, which costs 0.9% | — | — | — | — | — | — |
| SPC700: at a jump back, compiled code compares the registers with those of the last time itself, and only leaves when they are the same. What is known of waiting loops is kept for eight places, not one, and a loop whose pass is too long is left alone for three times. At frame 1000: Super Mario Kart 431 to 377, Zelda 716 to 654, Earthworm Jim −3.8%, Trials of Mana −3.4%, Gradius III and F-Zero −3.2%, Terranigma −2.8%. At 2400: Zelda −7.2%, F-Zero −4.1%. None of 25 games loses. With one place, Trials of Mana lost 2.3%, and without the pause Street Fighter Alpha 2 lost 6.6% | — | — | — | — | — | — |
| Sound: an envelope that falls by a part of itself, as nearly all do after their attack, takes all its steps in one loop. Before, each step went through all phases and asked the counter anew, 150 cycles for each. At frame 1000: Earthworm Jim 2 590 to 482, Mega Man X −6.5%, Donkey Kong Country −5.4%, Super Mario RPG and Breath of Fire II −3.8%, Donkey Kong Country 3 −3.2%, Battletoads −3.2%. At 2400: Earthworm Jim 2 −8.9%, Earthworm Jim −8.3%. The worst is Gradius III at 2400 with +0.6%. The shortcut for single steps in the sustain phase gained nothing after that and is gone | — | — | — | — | — | — |
| DMA to the picture moves whole runs also when its source counts down. Castlevania fills the table of sprites like that in every frame, 544 bytes one by one: 614 to 449 at frame 1000 and 1,034 to 949 at 2400. The other games stay | — | — | — | — | — | — |
| DMA from the picture to work RAM moves whole runs: what is in VRAM, the sprites and the palette, and the product of Mode 7. Donkey Kong Country 3 reads up to 44 KB of VRAM back in one frame while it loads, about 50 times in 4,000 frames, and each byte asked the painter anew. Those frames went from 12,482 to 2,520 (frame 60). They were the slowest of any game that we know. The scenes at frame 1000 stay | — | — | — | — | — | — |
| DMA also moves whole runs of what the S-DD1 has unpacked. Street Fighter Alpha 2 unpacks up to 37 KB in one frame between fights, and each byte went through all of DMA. Frame 732, where it is 2 KB: 2,338 to 1,873. The scenes at frame 1000 stay | — | — | — | — | — | — |
| S-DD1: a bit in the middle of a run of right guesses, as nine of ten are, takes a short way, both planes of a tile look up their guesses at once, and the compressed bits come from a buffer. Unpacking 2 KB in frame 732 of Street Fighter Alpha 2 went from 1,154 to 548, and that frame from 1,873 to 1,266 | — | — | — | — | — | — |
| The fast painter also draws hi-res (Mode 5), and lines of which both screens are seen. A tile of 16 half pixels becomes one of 8 pixels for each screen. Only Trials of Mana (102,000 lines in 4,000 frames) and Donkey Kong Country 1 and 2 (8,600) use it. Trials of Mana at frame 698: 8,274 to 1,342. Donkey Kong Country 2 at frame 445: 6,738 to 1,729. At frame 1000, where no game uses it, 25 games are between 0.7% faster and 0.5% slower. To choose between the two rows of a layer where layers are combined cost up to 4.4%, so they are swapped before | — | — | — | — | — | — |
| S-DD1: a guess is one word that also says how long its runs are and which guesses follow it, the last bits of both planes are in one number, and the length of a run is found without a branch. Street Fighter Alpha 2 at frame 755, its slowest: 15,788 to 12,397, at frame 732: 1,266 to 1,176. To let the compiler put the end of a run into the loop was slower (14,112) | — | — | — | — | — | — |
| While a game sends a program or music to the SPC700, that runs compiled code: the boot program, and loops of sound programs that write the address of the next page into their own code. Each address was another version, and after four of them nothing more was compiled. ActRaiser at frame 54: 5,361 to 4,522, Terranigma at 653: 6,771 to 6,043, Zelda at 46: 5,013 to 4,427. The scenes at frame 1000 stay | — | — | — | — | — | — |
| Loops of the main CPU that only copy or fill memory, `MVN` and `MVP` among them, run all passes but the last one in one call, 8 KB at a time. Aladdin at frame 645: 302 to 282, Zelda at 300: 734 to 717, Super Ghouls'n Ghosts at 1000: 477 to 365. The addresses of the functions for compiled code are set once and not at each entry. The call keeps all registers, as rare calls of the SPC700 do. Star Fox first took 1.4% longer at frame 300, because the compiler no longer put a function of the picture into its caller; the same work written without `flatten` stays there | — | — | — | — | — | — |
| Waiting for the SPC700 to take a byte: passes of the loop are skipped by their times alone after compiled code ran one, without one in the interpreter. The clock at which the CPU sees an answer comes from a formula, not from a search by halves, and the tables of waits and of missing code spread their keys with one multiplication. Super Ghouls'n Ghosts at frame 100: 4,450 to 2,384, Star Fox at 100: 3,871 to 1,883, the mean of 24 games there: 1278 to 836, as in all games while they send a program or music | — | — | — | — | — | — |
| Super FX: an instruction with an operand behind a branch or a jump is compiled too (it takes the operand from the place where the branch goes), and a routine returns to its caller inside the same region where that is known. At frame 274, Yoshi's Island unpacks graphics: 8,945 to 3,526 with the first, to 3,053 with both. Star Fox: 3,639 to 3,626 at frame 189, −0.2% at 600. At 1000: Star Fox +0.1%, Yoshi's Island −0.3%. The other games do not have the chip | — | — | — | — | — | — |
| Super FX: `ROMB` and `RAMB` are compiled, with a table that says where each bank of the ROM is. Before, each one went back to the interpreter. Star Fox at frame 189: 3,624 to 3,277 (−9.6%), at 1000: 1,188 to 1,175. Yoshi's Island at 1000: +0.3%. A first version that called a function to change the bank gained half of that in Star Fox and lost 1% in Yoshi's Island: the call made the code around it save its registers | — | — | — | — | — | — |
| S-DD1: what was unpacked once is kept (16 MB at most), as nearly all graphics come again. The miss log notes what a game unpacks, and all of that is unpacked before the game starts, also what the players found that explore a game at its first launch: 1.8 MB in 38 ms on this computer. Street Fighter Alpha 2 while it loads graphics: 3,925 to 857 at frame 755, 4,232 to 1,173 at 1180, 3,537 to 634 at 3157, where the fight begins. Without the log, frame 755 took 3,268, and the slowest 1% of 5,000 frames became 23% shorter. At 1000: 335 to 335 | — | — | — | — | — | — |
| Loops that send the same byte to the SPC700 in every pass until it is answered are skipped too, as those that only read. The SPC700 goes ahead until it answers or clears its ports, and bytes that were sent before it did that are dropped. Castlevania at frame 1262: 4,858 to 2,024 (−58%). At 100, where many games send a program: at most +1.0% (Gradius III), at 1000 at most +0.24% (Aladdin) | — | — | — | — | — | — |
| The same for loops that use a port up to three times, store what they read, set a width that the registers have already, or go back from more than one place. Harvest Moon reads a port until it is twice the same, and then until it is right: at frame 741, 3,686 to 2,807 (−24%), at 1000, 1,172 to 1,105 (−5.8%), at 100, 148 to 151. The other games: at most +0.6% at 100 and at 1000. Such a pass in the interpreter instead, as for other waiting loops, took 2.8% longer than no skipping, because there are only eight passes in a wait | — | — | — | — | — | — |
| Color math with the fixed color: parts of 32 pixels that it changes throughout take their finished colors from a table, which is renewed when the fixed color, the way of the math or a group of 16 colors changes, and enough parts have asked for it. Pixels are made black for a window only where a window hides something. Aladdin at frame 1000: 2,018 to 1,838 (−9.0%), Zelda at 300: 703 to 666 (−5.3%), Donkey Kong Country at 1000: −2.0%. Most in the other way in 75 scenes: Terranigma at 1000, +0.96%. The same was dropped before for F-Zero, where few parts could use it | — | — | — | — | — | — |
| The DSP does not have to catch up when a program writes that no key goes on and none did before. Many programs write that all the time, and each time cost a run of all voices, the mix and the echo: 8 of 10 runs in a frame of ActRaiser. Super Mario Kart at frame 1000: 368 to 335 (−9.0%), Zelda −7.3%, Street Fighter Alpha 2 −6.5%, Terranigma −6.4%. The other games at 645 and 1000: at most +1.9%, and −3.4% for the same game at 900, because the work moves between frames. F-Zero at 1000 shows +5.1%, because a piece of sound code is compiled in one of its four frames; at 997 to 1004 it gains 1.3 to 3.1% | — | — | — | — | — | — |
| Registers of one voice, and its key, only make that voice catch up, not the whole DSP. What the voices have made waits until all are mixed, in their order, because each sum has a limit. A changed volume is kept with the sample until which it was right. Earthworm Jim, which reads envelopes: at frame 645, 518 to 432 (−16.6%), at 1000 −12.8%. Earthworm Jim 2 at 2400: −13.5%, Harvest Moon at 645: −11.4%, Super Mario Kart at 645: −9.3%, Mega Man X at 1000: −8.4%, mean of 100 scenes −1.4%. Street Fighter Alpha 2, which hardly does this, is between −0.5% and +1.4%. Scenes in which a piece of sound code happens to be compiled show more (Breath of Fire II at 2400: +5.7%, but −0.5 to −1.8% at 2390, 2404 and 2410) | — | — | — | — | — | — |
| A write to a page where voices read is first compared with 32 places at once: where each voice is, starts, loops and has its entry in the table. The headers of the sources are followed only if one of them is near enough. Games that send sound while it plays did that for each byte, at about 1,000 cycles. Star Fox at frame 2430: 1,720 to 1,610 (−6.4%), F-Zero at 645: 1,823 to 1,721 (−5.6%), Yoshi's Island at 645: −3.2%, Earthworm Jim 2 at 300: −3.0%. The other way in 100 scenes: at most +0.8% (Super Ghouls'n Ghosts at 300) | — | — | — | — | — | — |
| Compiled code of the SPC700 may end a few instructions late if it uses no port after its time, because the main CPU sees nothing else. Before, the interpreter ran those instructions each time when the main CPU looked at a port, several times for each byte that a game sends. Final Fantasy III at frame 300: 1,787 to 1,063 (−40.5%), Super Mario RPG at 645: −31.0%, Castlevania at 300: −18.2%, Terranigma at 645: 3,337 to 2,824 (−15.4%), F-Zero at 100: −14.6%. Mean of 125 scenes: 898 to 867. The other way: at most +1.0%, and three scenes in which code is looked for or compiled at another time than before (Street Fighter Alpha 2 at 645: +5.1%, Donkey Kong Country 2 at 645: +1.5%, Castlevania at 1000: +1.1%) | — | — | — | — | — | — |
| The way from the main CPU to the SPC700 and back, which games take up to seven times for each byte that they send: a write to a port goes straight to the unit when that is not on its thread, a unit without orders is not asked to do them, and the registers of the SPC700 stay where compiled code left them. In frames in which games send sound: ActRaiser at 100: 2,168 to 1,927 (−11.1%), Star Fox at 100: −11.0%, Aladdin at 300: −11.0%, Terranigma at 645: 2,824 to 2,542 (−10.0%), and 9 other games −5 to −11%. Mean of 125 scenes: 867 to 848. At most +0.75% the other way | — | — | — | — | — | — |
| Words that compiled code writes to VRAM one after the other go into a buffer with a call of their own, and whatever else comes first on the bus hands them on as one order. Some games write 1,500 to 10,000 in a frame, at about 90 cycles each before and 26 now. Castlevania at frame 2400: 891 to 728 (−18.2%), Donkey Kong Country 2 at 100: 1,165 to 970 (−16.7%), Super Ghouls'n Ghosts at 2400: −10.7%, Zelda at 1000: −2.9%. The other way in 125 scenes: at most +0.95%. Super Mario RPG at 100 and 300 differs by 2% from one run to the next | — | — | — | — | — | — |
| The number that stands for the contents of VRAM and the palette is a sum now, of each value times the number of its place, and a changed value needs one multiplication, not six. Long runs are compared eight words at a time with what is there already. The echo has a loop of its own for each way it is used; before, the compiler built it differently after each change elsewhere. Street Fighter Alpha 2 at frame 645: 662 to 570 (−13.8%), Super Ghouls'n Ghosts at 2400: −3.5%, Star Fox at 645: −3.1%. Mean of 125 scenes: 845 to 841, at most +0.14% the other way | — | — | — | — | — | — |
| Mode 7: a line that runs along one row or one column of the background, with steps of at most two pixels, takes the colors of its tiles eight at a time and then picks 16 pixels at once from them. Before, each pixel needed a place and two loads. Pictures that are only scaled have no other lines, and racing games have them while the road goes straight on. Castlevania at frame 645: 1,162 to 738 (−36.4%), Aladdin at 1000: 1,820 to 1,398 (−23.2%), F-Zero at 645: 1,694 to 1,551 (−8.4%). Mean of 125 scenes: 841 to 834, at most +0.58% the other way | — | — | — | — | — | — |
| Bytes that compiled code writes to VRAM go into the same buffer as the words: only low halves, only high ones, or both with two instructions. Writes to one half are a run for the painter now too, and it fills VRAM from that without asking anew for each byte. 12 games write 1,000 to 4,300 such bytes in a frame while they load, at about 250 cycles each before and 70 now. Trials of Mana at frame 105: 600 to 426 (−29.1%), Donkey Kong Country 3 at 100: 650 to 472 (−27.4%), Aladdin at 862: 984 to 779 (−20.8%), Chrono Trigger at 93: −10.2%, Super Ghouls'n Ghosts at 2400: −5.4%. Mean of 125 scenes: 834 to 833. The other way: at most +1.7% (Donkey Kong Country 3 at 300, with 0.46% more instructions; the rest are the same instructions in another order) | — | — | — | — | — | — |

All of this was measured with the settings that are the only ones now. What the compiler learns from running scenes (`./profile.py train`)
is on top of that, and only in `dist/`. The estimate does not see its largest gain, code without jumps in the usual case:

| What | Zelda | Mega Man X | Star Fox | Yoshi's Island | F-Zero | Battletoads |
|---|---|---|---|---|---|---|
| Without | 2,090 | 1,105 | 1,727 | 3,663 | 3,249 | 2,316 |
| Trained with these six scenes | 2,063 | 1,065 | 1,630 | 3,493 | 3,050 | 2,263 |
| Trained with Zelda, Star Fox and Battletoads only | 2,012 | 1,048 | 1,605 | 4,043 | 4,408 | 2,226 |
| Trained with the other three only | 2,096 | 1,067 | 1,664 | 3,465 | 3,361 | 3,501 |
| Trained with these six and 65 test ROMs, as it is now | 2,157 | 1,152 | 1,757 | 3,607 | 3,185 | 2,364 |

So code that no scene runs gets much slower, and the test ROMs are there to run everything. The loss in the last row is in the DSP alone: the
compiler no longer unrolls the filter of the echo. Compiling the code of a game at launch takes half of the time (Zelda: 45 s to 24 s under QEMU).

**Order of functions.** `./profile.py train` also counts how often each function runs in the six scenes, and tells the linker to put those of the
picture first, then those of the sound, then the rest, each group by number of runs. The estimate knows no caches and stays the same (all six
within 3). So this was measured with a simulation of the instruction cache of the A53 (32 KB, 2 ways, lines of 64 bytes) that got every
instruction of the four frames. Misses for each frame, without and with the order:

| What | Zelda | Mega Man X | Star Fox | Yoshi's Island | F-Zero | Battletoads |
|---|---|---|---|---|---|---|
| Thread of the picture | 3,067 → 116 | 520 → 78 | 1,638 → 168 | 2,513 → 1,112 | 4,076 → 337 | 5,625 → 922 |
| Thread of the sound | 2,246 → 2,141 | 2,362 → 2,299 | 2,530 → 2,520 | 3,277 → 3,260 | 3,300 → 3,458 | 677 → 550 |
| Main thread | 624 → 582 | 2,456 → 2,454 | 2,343 → 2,464 | 7,524 → 7,694 | 1,510 → 1,506 | 178 → 168 |
| Everything on one core | 8,492 → 5,591 | 7,369 → 6,942 | 8,842 → 7,594 | 16,846 → 15,754 | 12,830 → 9,403 | 9,072 → 4,438 |

If a miss that the second cache answers costs about 12 cycles, which nobody has measured on a device, this is 5 to 56 thousand cycles for a frame
on one core: 0.7% (Mega Man X) to 2.9% (Zelda). Not confirmed on a device.

Mode 7 alone went from 1,406 to 624, which is 31 and 14 cycles for a pixel.

The new way for tiles also takes back "a tile that is the same as the one to its left is not decoded again" from the table above. That was a branch
for each tile, and the estimate knows nothing about branches that the processor guesses wrong. Now there are none.

What did not help on the way there: doing all words of a tile before the next tile (each load waits for the one before: 45 cycles for a
tile), a table lookup for each plane (22 cycles for a tile instead of 8), and loops with a constant count, which the compiler unrolls
completely until it runs out of registers.

The DSP alone: 804 to 600, 774 to 621, 528 to 376 and 696 to 544.

All of a frame in the Zelda scene: 10,660 before the first row that has a number for sound, 6,133 after the last one.

The share of its instructions that the SPC700 spends waiting, in frames 1200 to 3000: 96% to 100% in 4 games, 40% to 84% in 11,
under 33% in 9. (Without Yoshi's Island.)

The plain PPU, which is the reference, takes more than 20,600 in the Zelda scene. The fast one takes 3,292.

Lines that stay as they are, in frames 0 to 2000 with random buttons: 40% to 89% in 19 of the 20 games that need no special chip,
17% in Zelda (31% after the last change to the search). Another 7% to 31% are drawn although nothing in them changes, 58% in Zelda.
Most of those followed a change of VRAM that they do not use. Since the last row about the picture, a line knows which parts it read.

## `Reduce slowdown` while it is off

The option (2.4 of `DESIGN.md`) must cost nothing while it is off. The first version took 1 to 5% longer, because each access to a sound port
asked whether there is a hold. Now the place of a hold is part of `share_at`, which is looked at anyway, and the clock keeps how long the refresh took
until the next one. That also saves a division at each port.

Both builds were trained as those that ship. The mean of 75 scenes, all games at frames 300, 1,000 and 2,400, went from 846 to 852 (+0.7%): 2 to 6
thousand cycles in every scene. About 2 of them are in the painter, whose code is the same as before, so that is the compiler. What is left, 0.3 to 0.5%, is too
little to see on a device.

## `Super FX speed`

Star Fox, 20 seconds of its first level from the same state (`rrc-star-fox "roms/Star Fox.sfc"`). This is the game's own pace, not that of a device.

| Speed | Pictures a second |
|---|---|
| 100% | 13.2 |
| 150% | 16.4 |
| 200% | 19.1 |

It does not double, because the game also waits for the main CPU and for vertical blank.

## Threads

What a frame takes from beginning to end with `rrc-bench` on the build server (x86, 4 cores), in ms. It shows that the
work is really shared, not how much a device gains. `RRC_THREADS=off rrc-bench ...` runs everything on one thread.
Loops with the lowest priority kept all cores at the same speed meanwhile, as they are on a device.

| What | Zelda | Star Fox | Yoshi's Island | Mega Man X |
|---|---|---|---|---|
| One thread | 0.68 | 0.91 | 1.71 | 0.39 |
| The picture and the sound have their own | 0.50 | 0.56 | 0.98 | 0.29 |
| Two for the picture, one for each second line | 0.42 | 0.59 | 1.00 | 0.27 |
| DMA to the picture as whole runs, one thread | 0.63 | 0.76 | 1.67 | 0.38 |
| The same, one thread for the picture | 0.46 | 0.51 | 0.95 | 0.27 |
| The same, two threads for the picture | 0.38 | 0.47 | 0.97 | 0.25 |

The last row is what the core does now. Both threads of the picture need all writes, so together they work more than one does.
Yoshi's Island gets nothing from the second one, because its main thread takes longest.

A thread that waits looks 40,000 times before it sleeps. With 2,000, Zelda took 0.89 ms: the thread fell asleep between every
two batches of lines. With 100,000 it takes 0.46 ms, but a core is busy for longer for nothing.

### `Picture on all cores`

The same measurement (version 0.3, 600 frames after the first 600, the median of five runs), with the option off and on. Milliseconds for a frame:

| Game | Off | On | |
|---|---|---|---|
| ActRaiser | 0.102 | 0.094 | -8% |
| Aladdin | 0.117 | 0.114 | -3% |
| Battletoads in Battlemaniacs | 0.152 | 0.136 | -11% |
| Breath of Fire II | 0.087 | 0.088 | +1% |
| Castlevania Dracula X | 0.099 | 0.093 | -6% |
| Chrono Trigger | 0.170 | 0.139 | -18% |
| Donkey Kong Country 2 | 0.122 | 0.114 | -7% |
| Donkey Kong Country 3 | 0.121 | 0.118 | -2% |
| Donkey Kong Country | 0.113 | 0.108 | -4% |
| Earthworm Jim 2 | 0.138 | 0.129 | -7% |
| Earthworm Jim | 0.147 | 0.138 | -6% |
| F-Zero | 0.132 | 0.127 | -4% |
| Final Fantasy III | 0.130 | 0.130 | 0% |
| Gradius III | 0.154 | 0.135 | -12% |
| Harvest Moon | 0.140 | 0.131 | -6% |
| Zelda | 0.108 | 0.107 | -1% |
| Mega Man X | 0.124 | 0.121 | -2% |
| Star Fox | 0.164 | 0.168 | +2% |
| Street Fighter Alpha 2 | 0.149 | 0.150 | +1% |
| Super Ghouls'n Ghosts | 0.093 | 0.092 | -1% |
| Super Mario Kart | 0.072 | 0.072 | 0% |
| Super Mario RPG | 0.229 | 0.200 | -13% |
| Yoshi's Island | 0.279 | 0.272 | -3% |
| Terranigma | 0.132 | 0.132 | 0% |
| Trials of Mana | 0.148 | 0.148 | 0% |

The mean is -4.4%. It helps where the main thread is done before the painters: in Chrono Trigger it waited 0.10 of 0.17 ms for them.
With the option off, 25 scenes take 844 thousand cycles by `profile.py`, as in 0.2.

What was slower, in six to eight games:

- **Three painters on threads of their own**, so five threads for four cores: +82% to +218%. It did not matter whether they took lines freely or had every third
  line, so the reason is that a thread that only waits keeps a core from one that has work.
- **The same, but those that wait give their core away:** still +16% with free lines and +20% with every third line.
- **Single lines instead of blocks of eight:** with two painters that take them freely +7%, with blocks +2%, against a fixed half for each.
- **The third painter on the sound thread too,** whenever that one has nothing to do: no faster than on the main thread alone.

## Tried and dropped

- **Places and weights of the samples of a voice worked out with NEON** before they are loaded. Not built, because the profile says that it cannot gain 1%:
  the loop that joins samples takes 12 cycles for one, 47 of 744 in Mega Man X, and at most 1.2 of its 9 instructions would go.
- **Keeping a row of tiles of an ordinary background** (its part of the map, and where its tiles are) for the eight lines that go through it. Zelda went
  from 1,159 to 1,152, the others by less. Most of the cost is loading the bit planes, and those are others in each line. Turning all eight lines of a row
  around at once would only pay with one thread for the picture: with two, each draws four of them.
- **A finished table for color math with the fixed color,** where the result only depends on the number of a color. Not built, because the profile says
  that it cannot gain 1%: F-Zero could take 277 of 373 parts of 32 pixels from it and has to make 11 tables in a frame, which saves about 15 of 2,360.
- **Comparing registers, sprites and place of a line one by one** instead of as one mixed number. Mega Man X went from 697 to 695, the others stayed.
- **Asking only the voices that read a page** whether a write there matters to the DSP. F-Zero went from 2,390 to 2,378, but Mega Man X from 702 to 716:
  the DSP looks at the pages more often than the program writes there.
- **Small routines compiled into the region that calls them** (at most 32 instructions, with the return address checked). Mega Man X looks up 358
  places in a frame that only the running code knows, more than any other scene. 14 fewer were left of 372, and the frame went from 701 to 699. The
  returns that are left come from three longer routines, 123 in a frame, and could not gain 1% either.
- **Reading the page table less often.** Not built, because the profile says that it cannot gain 1%: a frame of Mega Man X reads it 1,487 times,
  Yoshi's Island 638 times and the others at most 72 times, at about 5 cycles each.
- **Several `INX` or `DEY` in a row as one addition.** Mega Man X went from 702 to 701.
- **256 samples of sound at once** instead of 128. Mega Man X went from 754 to 735 and Battletoads from 2,110 to 2,065, but Yoshi's Island from 1,812 to
  1,826 and F-Zero from 2,481 to 2,742.
- **One order to the PPU for all bytes that HDMA sends to a channel in a line,** not one for each. F-Zero went from 2,535 to 2,521, and Mega Man X and
  Star Fox lost as much.
- **Cranelift's optimizer** (`opt_level=speed`). Compiled code went from 416 to 412 in Star Fox and from 315 to 322 in Yoshi's Island. No frame
  gained more than 0.3%, and it doubles the time to compile.
- **Hardware registers inside regions.** Not built, because the profile says that it cannot gain 1%: most writes in Yoshi's Island set up DMA, 146
  in a frame at about 100 cycles each. With the start of a DMA in a function of its own, so that other writes need less of the stack, it gained 0.3%.
- **Noting what a line reads while it is drawn.** It needs less code than a function that finds the same places again, but the
  addresses then had to stay in memory for the notes, not in registers: Battletoads went from 2,211 to 2,318. With 32 parts instead of 64, Zelda
  gained 3% less.
- **NEON for sprites.** Not built, because the profile says that it cannot gain 1%: sprites are drawn eight pixels at a time already, and making
  pixels of bit planes is about 14 of 59 cycles for a tile. F-Zero draws 1,048 tiles in a frame, which makes 15 of 3,244 at most.
- **Filling 32 pixels at once when all have the same color number.** That is too rare to pay for the question: Battletoads went from 3,121
  to 3,403, Yoshi's Island from 4,725 to 4,852.
- **Guessing the return address after a call.** Not built, because the profile says that it cannot gain 1%: a frame of Zelda, Mega Man X and
  Yoshi's Island looks up at most 25, 247 and 282 places that only the running code knows, at about 50 cycles each.
- **Joining the samples of a voice in a loop without NEON functions.** The compiler made no vectors of it, and noting the places first cost
  more than it saved: the DSP went from 804 to 969 in Zelda.
- **Looking up colors with one load for eight numbers and one store for four colors.** The compiler made single stores of it again. Zelda
  2,926 to 2,966, Yoshi's Island 5,421 to 5,486.
- **DMA from the RAM of the cartridge as whole runs.** None of the 25 games does that in its first 1,500 frames, other than from RAM that
  counts as plain memory already.
- **A loop of its own for voices at their original pitch,** which need the same four weights for every sample. Not built: they are 1% of all
  samples in 75 scenes.
- **Noting what a line reads in a second version of the drawing loop,** which has all addresses at hand. The compiler then no longer made
  one piece of the usual version, and the mean of 75 scenes was 1,222 instead of 1,216.
- **Noting colors only while the palette changes.** Chrono Trigger went from 651 to 735 at frame 2400, and the mean stayed.
- **Rare calls of the Super FX that keep all registers,** as those of the SPC700 do now. Star Fox took 2.5% longer at frame 2400: such a call takes
  longer than an ordinary one, and there it is not rare enough.
- **A cheaper mix of the bits of a key** for the table that finds compiled code, three shifts in place of a multiplication. A search became one
  cycle shorter, 0.06% of a frame, and with the wrong three shifts some searches became very long.
- **Conversion to RGB565 with an addition in place of a mask** at the end of a line. Aladdin went from 2,022 to 2,023.
- **Adding a voice to the mix and to the echo in one pass.** Not built, because the profile says that it cannot gain 0.5%: it
  saves a load and a multiplication for eight samples of a voice.
- **A shorter search in the table that finds compiled code.** Not built: Trials of Mana, which searches most, does it 1,672 times in a frame at about 31
  cycles, of which 3 would go.
- **The SPC700 resting at the beginning of a waiting loop** while the main CPU only reads a port, so that it need not stop in the middle of a pass each
  time. Harvest Moon went from 2,611 to 2,638 at frame 741. It first looked like 6% less, because the scene for the new version was new too, and
  knew one more place to compile: compare only scenes with the same log.
- **Colors looked up with NEON's table instructions,** 64 colors at a time. In 52 to 99% of the parts of 32 pixels all colors are in one such group. Not
  built: llvm-mca takes one cycle for an instruction with four registers, but libjpeg-turbo avoids them on the Cortex-A53 because they are slow there. With
  eight cycles for each, no scene gains more than 5%, most 1 to 3%. A device could tell.
- **Only the voices that read a byte catch up before it is written,** as for their registers. The others stay behind, so later writes meet them again, and
  the voices make many short runs: Star Fox went from 1,853 to 1,965 at frame 2600 and F-Zero from 1,823 to 1,900 at 645.
- **Exactly the bytes that voices reach, kept until one of them changes,** so that a write elsewhere needs no look at the headers. The writes come right before
  the voice, so nearly every one made it work all out again: Star Fox went from 1,546 to 2,083 at frame 2500.
- **Clocks with the refresh kept for a line, and the last loop that asked a port,** so that neither is worked out again for each byte that a game sends.
  ActRaiser went from 1,927 to 1,904 at frame 100 and the others gained as little.
- **Leaving the parts of a line alone that show the right colors already:** a sum of the numbers and levels of each 32 pixels, compared with that of the
  picture before, and longer and longer rests for lines where it does not help. Super Ghouls'n Ghosts −6.6% and Gradius III −5.9% at frame 300, where
  nobody plays. But Castlevania +4 to +8% at 645, Battletoads +2 to +3%, Chrono Trigger +2%, and the mean of 75 scenes stayed at 830.
