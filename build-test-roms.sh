#!/usr/bin/env bash
# Builds the test ROMs that come as source only, into ref/built. Needs ref/cc65 (setup.sh).
set -euo pipefail
cd "$(dirname "$0")"

source=$PWD/ref/snes-tests/cputest
tools=$PWD/ref/cc65/bin

# cputest NAME DEFINE [ARGUMENT]: gilyon's test of the 65816
cputest() {
	local out=$PWD/ref/built/$1
	mkdir -p "$out"
	(
		cd "$out"
		python3 -I "$source/make_cpu_tests.py" "${@:3}"
		"$tools/ca65" -D "$2" -I "$out" -I "$source" --bin-include-dir "$source" \
			-o main.o "$source/main.asm"
		"$tools/ld65" -C "$source/lorom.cfg" -o "../$1.sfc" main.o
	)
}

# Peter Lemon's tests come with a picture of the right result.
pictures() {
	local lemon=$PWD/ref/PeterLemon out=$PWD/ref/built/pictures png
	mkdir -p "$out"
	find "$lemon" -name '*.sfc' | while read -r rom; do
		for png in "${rom%.sfc}.png" "$(dirname "$rom")"/Redspace*HDMA.png; do
			[ ! -f "$png" ] || printf '%s\n%s\n' "$png" "$out/$(basename "$rom" .sfc).ppm"
		done
	done | tr '\n' '\0' | xargs -0 -n 24 -P "$(nproc)" python3 -I "$PWD/png-to-ppm.py"
}

# The program of rrc-probe. The result is part of the project, so that building needs no assembler.
probe() {
	local asm=$PWD/crates/rrc-tools/asm out=$PWD/ref/built/probe
	mkdir -p "$out"
	"$tools/ca65" -o "$out/probe.o" "$asm/probe.s"
	"$tools/ld65" -C "$asm/probe.cfg" -o "$asm/probe.bin" "$out/probe.o"
}

probe
pictures
cputest cputest-basic basic --basic
cputest cputest-full full
ls -l ref/built/*.sfc
