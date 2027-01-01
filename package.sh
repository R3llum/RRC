#!/usr/bin/env bash
# Builds the files in dist/ and checks their layout. Section 10 of DESIGN.md.
# First the compiler learns from running games, see profile.py. `./package.sh untrained` leaves that out,
# for check.sh. Its files are slower and go to target/dist-untrained.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$PWD/.venv/bin:$HOME/.cargo/bin:$PATH"

target=aarch64-unknown-linux-gnu
dist=dist
folder=target
if [ "${1:-}" = untrained ]; then
	dist=target/dist-untrained
else
	./profile.py train
	folder=target/learned
	RUSTFLAGS=$(./profile.py flags)
	export RUSTFLAGS
fi
core=$folder/$target/release/librrc_libretro.so

cargo zigbuild --quiet --release --target-dir "$folder" --target "$target.2.28" \
	-p rrc-libretro -p rrc-tools --lib --bin rrc-core --bin rrc-bench --bin rrc-lockstep

# Only the C library may be needed at run time, and no newer one than the devices have.
check_libraries() {
	local newest
	if readelf -d "$1" | grep NEEDED | grep -vE '\[(libc|libm|libdl|libpthread|librt|ld-linux-aarch64)\.so'; then
		echo "$1 needs a library that the devices may not have." >&2
		exit 1
	fi
	newest=$(readelf --version-info "$1" | grep -oE 'GLIBC_2\.[0-9]+' | sort -uV | tail -1)
	[ "$(printf '%s\nGLIBC_2.28\n' "$newest" | sort -V | tail -1)" = GLIBC_2.28 ] || {
		echo "$1 needs $newest." >&2
		exit 1
	}
}

# What is given to others must not tell where it was built.
check_paths() {
	if strings -a "$1" | grep -F -e "$HOME/" -e "$PWD/"; then
		echo "$1 holds the names of folders on this computer." >&2
		exit 1
	fi
}

package_nextui() {
	local card=$dist/nextui pak=Emus/tg5040/RRC.pak bench="Tools/tg5040/RRC Bench.pak"
	mkdir -p "$card/$pak" "$card/$bench" "$card/Roms/Super Nintendo (RRC)"
	cp "$core" "$card/$pak/rrc_libretro.so"
	cp package/nextui/default.cfg "$card/$pak/"
	install -m 755 package/nextui/launch.sh "$card/$pak/launch.sh"
	install -m 755 package/bench/launch.sh "$card/$bench/launch.sh"
	install -m 755 "${core%/*}/rrc-bench" "$card/$bench/"
	cp LICENSE CREDITS.md THIRD-PARTY.txt "$card/$pak/"
	(cd "$card" && zip --quiet --recurse-paths ../RRC-NextUI.zip Emus Tools Roms)
}

package_zyperos() {
	mkdir -p "$dist"/zyperos/ZyperOS/cores "$dist/zyperos/RRC"
	cp "$core" "$dist"/zyperos/ZyperOS/cores/snes9x_libretro.so
	cp LICENSE CREDITS.md THIRD-PARTY.txt "$dist/zyperos/RRC/"
	(cd "$dist"/zyperos && zip --quiet --recurse-paths ../RRC-ZyperOS.zip ZyperOS RRC)
}

check_layout() {
	local name listing
	listing=$(unzip -Z1 "$dist/RRC-NextUI.zip"; unzip -Z1 "$dist/RRC-ZyperOS.zip")
	for name in {Emus/tg5040/RRC.pak,RRC}/{LICENSE,CREDITS.md,THIRD-PARTY.txt} \
		Emus/tg5040/RRC.pak/{launch.sh,default.cfg,rrc_libretro.so} \
		"Tools/tg5040/RRC Bench.pak/"{launch.sh,rrc-bench} \
		"Roms/Super Nintendo (RRC)/" ZyperOS/cores/snes9x_libretro.so; do
		grep -qxF "$name" <<<"$listing" || { echo "Missing in the packages: $name" >&2; exit 1; }
	done
}

check_libraries "$core"
check_libraries "${core%/*}/rrc-bench"
check_paths "$core"
check_paths "${core%/*}/rrc-bench"
rm -rf "$dist"
mkdir "$dist"
package_nextui
package_zyperos
check_layout
ls -l "$dist"/*.zip
