#!/usr/bin/env bash
# shellcheck disable=SC2317  # The parts are called by name, which shellcheck cannot see.
# The only gate: every commit passes it. The parts do not depend on each other and run together.
# With names of parts, it runs only those: ./check.sh lints tests arm64
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$PWD/.venv/bin:$HOME/.cargo/bin:$PATH"

# Runs commands at the same time, and shows what those wrote that failed.
together() {
	local command log failed=0
	local -A running
	for command in "$@"; do
		# shellcheck disable=SC2086  # A command is several words.
		(set -e; $command) >"target/check-${command##* }.log" 2>&1 &
		running[$command]=$!
	done
	for command in "$@"; do
		log=target/check-${command##* }.log
		if wait "${running[$command]}"; then
			echo "$command: passed"
		else
			echo "$command: FAILED"
			tail -60 "$log"
			failed=1
		fi
	done
	return "$failed"
}

# Each part has its own target folder, or they would wait for each other's lock.
lints() {
	cargo fmt --all --check
	cargo clippy --quiet --workspace --all-targets --target-dir target/lints -- -D warnings
	shellcheck ./*.sh package/*/*.sh
	./test-launch.sh
	./third-party.py check
}

# Most of the time goes into a few programs, so all of them run together. The first one takes longest and
# goes ahead of the others.
tests() {
	local file commands=("cargo test --quiet --workspace --lib --bins" "cargo test --quiet --workspace --doc")
	cargo test --quiet --workspace --no-run
	for file in crates/*/tests/*.rs; do
		commands+=("nice -n 5 cargo test --quiet --workspace --test $(basename "$file" .rs)")
	done
	together "${commands[@]}"
}

# The core for the devices must show the same as the one for this computer, and its compiled code
# must do the same as its interpreter.
arm64() {
	local rom=ref/built/cputest-full.sfc built=target/aarch64-unknown-linux-gnu/release
	local small=ref/PeterLemon/CPUTest/CPU/MSC/CPUMSC.sfc log folder
	local arm=(qemu-aarch64 -L ref/arm64-libc/usr/aarch64-linux-gnu)
	cargo build --quiet --release -p rrc-libretro -p rrc-tools --lib --bin rrc-core
	./package.sh untrained
	# An empty miss log stands for a first launch without exploring, which takes 20 seconds. The first
	# start fills it, and the second one runs what was compiled.
	log=rrc/$(sha256sum "$small" | cut -d " " -f 1)
	for folder in target/files-here target/files-arm64; do
		rm -rf "$folder"
		mkdir -p "$folder/rrc"
		: >"$folder/$log.miss"
	done
	target/release/rrc-core target/release/librrc_libretro.so "$small" 60 target/here.ppm target/files-here
	for _ in 1 2; do
		"${arm[@]}" "$built/rrc-core" "$built/librrc_libretro.so" "$small" 60 target/arm64.ppm target/files-arm64
		cmp target/here.ppm target/arm64.ppm
	done
	[ -s "target/files-arm64/$log.miss" ]
	[ -s "target/files-arm64/$log.cache" ]
	neon &
	"${arm[@]}" "$built/rrc-lockstep" 20 1 "$rom"
	wait "$!"
}

# Loops that are written for NEON must do the same as their plain twins. All tests of the core take
# 6 minutes under QEMU, so they run before a release.
neon() {
	local tests
	tests=$(cargo zigbuild --quiet --release --target aarch64-unknown-linux-gnu.2.28 -p rrc-core --lib --tests --message-format=json |
		grep -o '"executable":"[^"]*"' | cut -d '"' -f 4)
	qemu-aarch64 -L ref/arm64-libc/usr/aarch64-linux-gnu "$tests" neon_ | tee target/neon.log
	grep -q "ok. [1-9]" target/neon.log
}

parts=("$@")
[ $# -gt 0 ] || parts=(lints tests arm64)
mkdir -p target
together "${parts[@]}"
