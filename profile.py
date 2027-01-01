#!/usr/bin/env python3
"""Shows where the ARM64 core spends its work in a scene of a game. Section 8.2 of DESIGN.md.

    ./profile.py build                          builds the program that runs the scenes
    ./profile.py train                          lets the compiler learn from running all scenes
    ./profile.py flags                          shows the flags that use what it learned
    ./profile.py build learned                  builds the program with them, for PROGRAM (see below)
    ./profile.py ROM START [FRAMES] [LINES]     profiles FRAMES frames from frame START on
    ./profile.py all FOLDER                     profiles the scenes of SPEED.md, into files in FOLDER

QEMU tells which block of instructions runs, and profile-counter.c counts them. llvm-mca estimates the
cycles of each block on a Cortex-A53, which knows nothing about cache and branch misses.
"""

import collections
import concurrent.futures
import glob
import hashlib
import os
import re
import shutil
import struct
import subprocess
import sys

TARGET = "aarch64-unknown-linux-gnu"
PLAIN = f"target/profile/{TARGET}/release/rrc-scene"
# To see what the devices get: PROGRAM=target/learned/aarch64-unknown-linux-gnu/release/rrc-scene
PROGRAM = os.environ.get("PROGRAM", PLAIN)
ARRANGED = f"target/learned/{TARGET}/release/rrc-scene"
TEACHER = f"target/teacher/{TARGET}/release/rrc-scene"
HERE = "target/release/rrc-scene"
# What the compiler learns, and how it is told.
LESSONS = os.path.abspath("target/lessons.profdata")
CPU = "-Ctarget-cpu=cortex-a53"
# Without the second flag it takes loops with few passes apart into single numbers.
LEARNED = f"{CPU} -Cprofile-use={LESSONS} -Cllvm-args=-vectorizer-min-trip-count=0"
# A script for the linker that puts functions next to each other. Its name changes with what is in it,
# because cargo builds nothing again when only that has changed.
ORDER = "target/order-{}.ld"
LIBRARIES = "ref/arm64-libc/usr/aarch64-linux-gnu"
# Without the CPU, the C library copies memory with an instruction that a Cortex-A53 does not have.
QEMU = ["setarch", "-R", "qemu-aarch64", "-cpu", "cortex-a53", "-L", LIBRARIES]
COUNTER = "target/profile-counter.so"
# An entry of the counter: address, count, name of the function.
PLACE = struct.Struct("QQ240s")
PASSES = 20
# QEMU loads the program somewhere above.
PROGRAM_START = 0x7000_0000_0000
MODEL = os.environ.get("MODEL", "cortex-a53")
ATOMIC = re.compile(r"^(cas|swp|ld(add|clr|eor|set|apur|iapp)|st(add|clr|eor|set|lur|ilp)|ldapr)\S*\s.*")
BLOCKS_AT_ONCE = 500
SCENES = {
    "zelda": ("roms/Legend of Zelda, The - A Link to the Past.sfc", 3000),
    "megaman": ("roms/Mega Man X.sfc", 1500),
    "starfox": ("roms/Star Fox.sfc", 1500),
    "yoshi": ("roms/Super Mario World 2 - Yoshi's Island.sfc", 1500),
    "fzero": ("roms/F-Zero.sfc", 1600),
    "battletoads": ("roms/Battletoads in Battlemaniacs.sfc", 500),
}
# Code that no lesson runs gets slower, by half in a mode of the PPU. These run everything that games do.
TEST_ROMS = ["ref/PeterLemon/PPU", "ref/PeterLemon/SPC700", "ref/PeterLemon/CHIP/GSU/4BPP"]
TEST_START = 100
# The compiler is slower under QEMU with more cores than this, because its threads wait for each other.
CORES = 2


def build_number():
    """Changes with everything that compiled code depends on: all of the core but the PPU, DMA and most of the DSP."""
    files = [path for path in glob.glob("crates/rrc-core/**/*.rs", recursive=True) if not re.search("/ppu/|/bus/dma|/apu/dsp/(?!fast/reach)", path)]
    digest = hashlib.sha256(" ".join(QEMU).encode())
    for path in [*sorted(files), "Cargo.lock"]:
        with open(path, "rb") as file:
            digest.update(path.encode() + file.read())
    return digest.hexdigest()[:16]


def build_scene(folder, rustflags):
    flags = dict(os.environ, RRC_BUILD_AS=build_number(), CARGO_PROFILE_RELEASE_STRIP="none", RUSTFLAGS=rustflags)
    arm = ["cargo", "zigbuild", "--quiet", "--release", "--target-dir", folder, "--target", TARGET + ".2.28"]
    subprocess.run([*arm, "-p", "rrc-tools", "--bin", "rrc-scene"], check=True, env=flags)


def build_tools():
    subprocess.run(["cargo", "build", "--quiet", "--release", "-p", "rrc-tools", "--bin", "rrc-scene"], check=True)
    # Without the last flag, the function that it replaces would call itself.
    subprocess.run(["cc", "-shared", "-fPIC", "-O2", "-Wall", "-Wextra", "-Werror", "-U_FORTIFY_SOURCE", "-o", COUNTER, "profile-counter.c"], check=True)


def build():
    build_tools()
    build_scene("target/profile", CPU)


def learn(numbered):
    """Runs one scene in the program that takes notes."""
    number, (rom, start) = numbered
    # Counts for this thread and the programs that it starts.
    os.sched_setaffinity(0, {(number + core) % os.cpu_count() for core in range(CORES)})
    folder = prepare(rom, start, 4)
    notes = f"target/lessons/{number}.profraw"
    subprocess.run([*QEMU, TEACHER, "run", rom, folder, "60"], check=True, env=dict(os.environ, LLVM_PROFILE_FILE=notes))
    return notes


def train():
    """Lets the compiler see how often each part of the code runs in all scenes, and writes it to LESSONS."""
    shutil.rmtree("target/lessons", ignore_errors=True)
    with concurrent.futures.ThreadPoolExecutor() as pool:
        teacher = pool.submit(build_scene, "target/teacher", f"{CPU} -Cprofile-generate")
        build()
        teacher.result()
    scenes = owned_scenes()
    for folder in TEST_ROMS:
        scenes += [(rom, TEST_START) for rom in sorted(glob.glob(folder + "/**/*.sfc", recursive=True))]
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        notes = list(pool.map(learn, enumerate(scenes)))
    root = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True, check=True).stdout.strip()
    [merge] = glob.glob(root + "/lib/rustlib/*/bin/llvm-profdata")
    subprocess.run([merge, "merge", "-o", LESSONS, *notes], check=True)
    arrange()


def flags():
    """How the core for the devices is built."""
    return " ".join([LEARNED, *(f"-Clink-arg=-Wl,-T,{os.path.abspath(path)}" for path in glob.glob(ORDER.format("*")))])


def owned_scenes():
    return [scene for scene in SCENES.values() if os.path.exists(scene[0])]


def arrange():
    """Puts the functions of each thread next to each other, those that run most often first. Then they
    fit the instruction cache, and do not push each other out of it."""
    for path in glob.glob(ORDER.format("*")):
        os.remove(path)
    build_scene("target/learned", flags())
    runs = collections.Counter()
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for counts, _, names in pool.map(lambda scene: run_counted(scene[0], prepare(*scene, 4), 4, ARRANGED), owned_scenes()):
            for at, count in counts.items():
                runs[names[at]] += count
    human = readable([name for name in runs if name.startswith("_R")])
    threads = {"picture": 0, "DSP": 1, "SPC700": 1}
    script = order_script(sorted(human, key=lambda name: (threads.get(part_of(human[name]), 2), -runs[name])))
    with open(ORDER.format(hashlib.sha256(script.encode()).hexdigest()[:8]), "w", encoding="utf-8") as file:
        file.write(script)


def order_script(functions):
    """Tells the linker to put these functions first, in this order."""
    # The name of a crate and of a copy that LLVM made have a number that is not always the same.
    names = dict.fromkeys(re.sub(r"Cs[0-9a-zA-Z]+_", "Cs*_", name.split(".")[0]) for name in functions)
    # What the lessons call hot or unlikely has that word in the name of its section.
    lines = [f"*(.text.{name}* .text.hot.{name}* .text.unlikely.{name}*)" for name in names]
    return "SECTIONS { .text.often : {\n" + "\n".join(lines) + "\n} } INSERT BEFORE .text;\n"


def prepare(rom, start, frames):
    """A folder with the state and the compiled code of a scene. Only makes what would be new."""
    folder = f"target/scenes/{re.sub('[^A-Za-z0-9]', '', os.path.basename(rom))}-{start}-{frames}"
    os.makedirs(folder, exist_ok=True)
    if not os.path.exists(folder + "/state") or not os.path.getsize(folder + "/state"):
        subprocess.run([HERE, "save", rom, folder, str(start), str(frames)], check=True)
    with open(folder + "/log", "rb") as file:
        key, note = build_number() + hashlib.sha256(file.read()).hexdigest(), folder + "/key"
    if os.path.exists(note) and os.path.exists(folder + "/code"):
        with open(note, encoding="utf-8") as file:
            if file.read() == key:
                return folder
    cores = ",".join(str(core) for core in sorted(os.sched_getaffinity(0))[:CORES])
    subprocess.run(["taskset", "-c", cores, *QEMU, PROGRAM, "compile", rom, folder], check=True)
    with open(note, "w", encoding="utf-8") as file:
        file.write(key)
    return folder


def run_counted(rom, folder, frames, program=PROGRAM):
    """How often each block ran, and the code and the function of each."""
    log, table = folder + "/blocks", folder + "/counts"
    environment = dict(os.environ, LD_PRELOAD=os.path.abspath(COUNTER), RRC_COUNTS=table)
    command = [*QEMU, "-U", "LD_PRELOAD", "-d", "in_asm,exec,nochain", "-D", log, program, "run", rom, folder, str(frames)]
    subprocess.run(command, check=True, env=environment)
    code, parts = {}, []
    with open(log, encoding="utf-8", errors="replace") as lines:
        for line in lines:
            if line.startswith("OBJD-T:"):
                parts.append(line[8:].strip())
            elif line.startswith("0x"):
                parts = code[int(line.split(":")[0], 16)] = []
    with open(table, "rb") as file:
        places = [place for place in PLACE.iter_unpack(file.read()) if place[1]]
    counts = {address: count for address, count, _ in places}
    names = {address: name.rstrip(b"\0").decode() for address, _, name in places}
    code = {at: "".join(parts) for at, parts in code.items()}
    name_library(code, names)
    return counts, code, names


def name_library(code, names):
    """QEMU knows no names in the C library, nor in code that was compiled for the game."""
    with open(LIBRARIES + "/lib/libc.so.6", "rb") as file:
        library = file.read()
    # Long blocks say where the library is. Short ones may look the same as others.
    long = [(at, bytes.fromhex(code[at])) for at, name in names.items() if not name and len(code.get(at, "")) >= 6 * 8]
    starts = collections.Counter(at - library.find(block) for at, block in long if block in library)
    [(start, _)] = starts.most_common(1) or [(0, 0)]
    for at, name in names.items():
        # The program itself is far above. What has no name there leads to the library.
        if not name and (start <= at < start + len(library) or at >= PROGRAM_START):
            names[at] = "(C library)"


def disassemble(blocks):
    """The instructions of each block as text."""
    words = [" ".join("0x" + code[at:at + 2] for at in range(0, len(code), 2)) for code in blocks]
    # The standard library also has code for newer processors, which must not get lost here.
    command = ["llvm-mc", "--disassemble", "--triple=aarch64", "--mattr=+all"]
    result = subprocess.run(command, input="\n".join(words), capture_output=True, text=True, check=False)
    lines = [line.strip() for line in result.stdout.splitlines() if line.startswith("\t") and ".text" not in line]
    if len(lines) != sum(len(code) // 8 for code in blocks):
        sys.exit(f"Not all instructions are known: {result.stderr[:500]}")
    texts = []
    for code in blocks:
        length = len(code) // 8
        texts.append(lines[:length])
        del lines[:length]
    return texts


def estimate_some(blocks):
    """Cycles for one pass of each block."""
    # llvm-mca takes 100 cycles for a call. What is called has blocks of its own, so it is a plain branch.
    # It gives up at an instruction that a Cortex-A53 does not have. All of those are atomic.
    texts = [[re.sub(r"^bl(r?)\b", r"b\1", ATOMIC.sub("ldaxr x0, [x1]", line)) for line in text] for text in disassemble(blocks)]
    source = "".join(f"# LLVM-MCA-BEGIN b{at}\n" + "\n".join(text) + f"\n# LLVM-MCA-END b{at}\n" for at, text in enumerate(texts))
    command = ["llvm-mca", "--mtriple=aarch64", f"-mcpu={MODEL}", f"-iterations={PASSES}", "--resource-pressure=false", "--instruction-info=false"]
    result = subprocess.run(command, input=source, capture_output=True, text=True, check=False)
    found = {int(at): int(count) / PASSES for at, count in re.findall(r"- b(\d+)\n\nIterations.*?Total Cycles:\s+(\d+)", result.stdout, re.S)}
    if len(found) != len(texts):
        sys.exit(f"llvm-mca did not estimate all blocks: {result.stderr[:500]}")
    return [found[at] for at in range(len(texts))]


def estimate(blocks):
    """The same for any number of blocks, on all cores."""
    parts = [blocks[start:start + BLOCKS_AT_ONCE] for start in range(0, len(blocks), BLOCKS_AT_ONCE)]
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        return [cycles for part in pool.map(estimate_some, parts) for cycles in part]


def readable(names):
    result = subprocess.run(["llvm-cxxfilt"], input="\n".join(names), capture_output=True, text=True, check=True)
    return dict(zip(names, (re.sub(r"\[[0-9a-f]+\]|rrc_core::", "", name) for name in result.stdout.splitlines())))


def part_of(name):
    for part, words in [
        ("compiled code", ["(compiled)"]),
        ("C library", ["(C library)"]),
        ("Super FX", ["chips::gsu"]),
        # With the interpreter that runs its program.
        ("SA-1", ["chips::sa1", "chips::Memories"]),
        ("DSP", ["apu::dsp"]),
        ("SPC700", ["apu::"]),
        ("picture", ["ppu::"]),
        ("interpreter", ["interp::", "decode::"]),
        ("bus, DMA, machine", ["bus::", "machine::", "recomp::", "cart::", "chips::"]),
    ]:
        if any(word in name for word in words):
            return part
    return "other"


def show(title, table, frames, lines):
    print(f"\n{title}: thousand instructions and estimated cycles for each frame")
    for name, (instructions, cycles) in sorted(table.items(), key=lambda item: -item[1][1])[:lines]:
        print(f"{instructions / frames / 1000:9.1f} {cycles / frames / 1000:9.1f}  {name[:150]}")


def profile_all(folder):
    """All scenes at the same time, each on its own cores."""
    os.makedirs(folder, exist_ok=True)
    running = []
    for at, (name, (rom, start)) in enumerate(SCENES.items()):
        cores = ",".join(str((at * CORES + core) % os.cpu_count()) for core in range(CORES))
        with open(f"{folder}/{name}.txt", "w", encoding="utf-8") as output:
            command = ["taskset", "-c", cores, sys.executable, __file__, rom, str(start), "4", "60"]
            running.append((name, subprocess.Popen(command, stdout=output)))
    for name, process in running:
        if process.wait() != 0:
            sys.exit(f"{name} failed")
        with open(f"{folder}/{name}.txt", encoding="utf-8") as output:
            print(f"\n{name}:{output.read().split('Functions')[0].rstrip()}")


def main():
    if sys.argv[1:] == ["build"]:
        return build()
    if sys.argv[1:] == ["train"]:
        return train()
    if sys.argv[1:] == ["build", "learned"]:
        return build_scene("target/learned", flags())
    if sys.argv[1:] == ["flags"]:
        return print(flags())
    if sys.argv[1] == "all":
        return profile_all(sys.argv[2])
    rom, start = sys.argv[1], int(sys.argv[2])
    frames = int(sys.argv[3]) if len(sys.argv) > 3 else 4
    lines = int(sys.argv[4]) if len(sys.argv) > 4 else 25
    folder = prepare(rom, start, frames)
    counts, code, names = run_counted(rom, folder, frames)
    blocks = [at for at in counts if code.get(at)]
    human = readable(sorted({names[at] or "(compiled)" for at in blocks}))
    functions, parts = {}, {}
    for at, cycles in zip(blocks, estimate([code[at] for at in blocks])):
        name = human[names[at] or "(compiled)"]
        for table, key in (functions, name), (parts, part_of(name)), (parts, "all"):
            before = table.get(key, (0, 0))
            table[key] = (before[0] + counts[at] * len(code[at]) // 8, before[1] + counts[at] * cycles)
    if parts.get("interpreter", (0, 0))[0] > parts["compiled code"][0]:
        sys.exit("The code of this scene was not used: build again, or delete its folder.")
    show("Parts", parts, frames, lines)
    show("Functions", functions, frames, lines)
    return None


if __name__ == "__main__":
    main()
