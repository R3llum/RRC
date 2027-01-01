#!/usr/bin/env bash
# One-time setup on Ubuntu 24.04. Run as your normal user; it asks for the sudo password once.
set -euo pipefail
cd "$(dirname "$0")"

[ "$(id -u)" -ne 0 ] || { echo "Run this as a normal user, not root." >&2; exit 1; }

install_packages() {
	sudo apt-get update
	sudo apt-get install -y build-essential git curl tmux jq zip unzip busybox cmake pkg-config \
		python3-venv qemu-user shellcheck llvm binutils-aarch64-linux-gnu
}

install_rust() {
	export PATH="$HOME/.cargo/bin:$PATH"
	command -v rustup >/dev/null || curl -fsSL https://sh.rustup.rs | sh -s -- -y
	rustup toolchain install stable --profile minimal -c rustfmt -c clippy -c llvm-tools
	rustup target add aarch64-unknown-linux-gnu
}

install_zig() {
	[ -d .venv ] || python3 -m venv .venv
	.venv/bin/pip install --quiet ziglang cargo-zigbuild
}

# fetch NAME URL [FOLDER...]: a shallow copy, of the named folders alone if any are given
fetch() {
	local name=$1 url=$2
	shift 2
	[ -d "ref/$name/.git" ] && return
	echo "Fetching $name"
	rm -rf "ref/$name"
	git clone --quiet --depth 1 --filter=blob:none --no-checkout "$url" "ref/$name"
	if [ $# -gt 0 ]; then git -C "ref/$name" sparse-checkout set "$@"; fi
	git -C "ref/$name" checkout --quiet
}

fetch_references() {
	mkdir -p ref
	fetch ares https://github.com/ares-emulator/ares.git ares/sfc ares/component/processor
	fetch NextUI https://github.com/LoveRetro/NextUI.git
	fetch nx-handheld https://github.com/nx-redux/nx-handheld.git .dev skeleton workspace/all/minarch
	fetch ZyperOS https://github.com/tarikbc/ZyperOS.git sdk docs diatom
	fetch tests-65816 https://github.com/SingleStepTests/65816.git
	fetch tests-spc700 https://github.com/SingleStepTests/spc700.git
	fetch snes-tests https://github.com/gilyon/snes-tests.git
	fetch PeterLemon https://github.com/PeterLemon/SNES.git
	fetch bsnes-libretro https://github.com/libretro/bsnes-libretro.git
	fetch cc65 https://github.com/cc65/cc65.git
}

# The ARM64 C library, for running our ARM64 programs under qemu-aarch64. Needs no root.
fetch_arm64_libc() {
	[ -d ref/arm64-libc/usr ] && return
	mkdir -p ref/arm64-libc
	(cd ref/arm64-libc && apt-get download libc6-arm64-cross && dpkg-deb -x ./*.deb . && rm ./*.deb)
}

build_test_roms() {
	make --silent --jobs="$(nproc)" -C ref/cc65/src ca65 ld65 >/dev/null
	./build-test-roms.sh >/dev/null
}

# Another SNES core, which `rrc-versus` runs beside ours.
build_reference_core() {
	[ -f ref/bsnes-libretro/bsnes/out/bsnes_libretro.so ] && return
	make --silent --jobs="$(nproc)" -C ref/bsnes-libretro/bsnes target=libretro binary=library >/dev/null
}

write_project_files() {
	mkdir -p roms bench logs
	[ -f device.env ] || printf '%s\n' \
		'# Optional. Example: DEVICE_SSH=root@device.local (sign-in must work with a key)' \
		'DEVICE_SSH=' >device.env
}

install_packages
install_rust
install_zig
fetch_references
fetch_arm64_libc
build_test_roms
build_reference_core
write_project_files
echo "Ready. Put your ROMs in roms/, if you have any, and run ./check.sh"
