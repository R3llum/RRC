#!/bin/sh
# Measures every game in "Roms/Super Nintendo (RRC)" with RRC and with the SNES cores that are
# on the device. Writes rrc-bench.txt to the top of the card. Takes one to two minutes for each
# game: RRC looks for code before its first start, and compiles what is new before the next two.

PAK=$(cd "$(dirname "$0")" && pwd)
RESULT="$SDCARD_PATH/rrc-bench.txt"
FILES="$PAK/files"
OURS="$PAK/../../../Emus/$PLATFORM/RRC.pak/rrc_libretro.so"

{
	date
	echo "$PLATFORM ${DEVICE:-}"
	cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor
} >"$RESULT" 2>&1

mkdir -p "$FILES"
for ROM in "$SDCARD_PATH/Roms/Super Nintendo (RRC)"/*.s?c; do
	for CORE in "$OURS" "$OURS" "$OURS" "$CORES_PATH"/snes9x*_libretro.so "$CORES_PATH"/*supafaust_libretro.so; do
		if [ -f "$CORE" ] && [ -f "$ROM" ]; then
			"$PAK/rrc-bench" "$CORE" "$ROM" "$FILES" >>"$RESULT" 2>&1
		fi
	done
	rm -rf "$FILES/rrc"
done
sync
