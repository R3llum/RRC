#!/usr/bin/env bash
# Runs the launch script of the PAK on a card made for it, with BusyBox as on the devices: the files of SAOT are
# copied once, whatever they hold, and stay where they are.
set -euo pipefail
cd "$(dirname "$0")"

card=$(mktemp -d)
trap 'rm -rf "$card"' EXIT
export SAVES_PATH=$card/Saves BIOS_PATH=$card/Bios CHEATS_PATH=$card/Cheats LOGS_PATH=$card/logs
export USERDATA_PATH=$card/.userdata/tg5040 SHARED_USERDATA_PATH=$card/.userdata/shared
pak=$card/Emus/tg5040/RRC.pak
old=("$SAVES_PATH/SAOT" "$SHARED_USERDATA_PATH/SAOT-saot" "$SHARED_USERDATA_PATH/.minui/SAOT" "$USERDATA_PATH/SAOT-saot")
new=("$SAVES_PATH/RRC" "$SHARED_USERDATA_PATH/RRC-rrc" "$SHARED_USERDATA_PATH/.minui/RRC" "$USERDATA_PATH/RRC-rrc")

fail() {
	echo "The launch script: $1" >&2
	cat "$LOGS_PATH/RRC.txt" >&2
	exit 1
}

launch() {
	PATH=$card/bin:$PATH busybox sh "$pak/launch.sh" "$card/Roms/Super Nintendo (RRC)/A game's name.sfc"
}

mkdir -p "$pak" "$LOGS_PATH" "$card/bin" "${old[@]}"
cp package/nextui/launch.sh "$pak/"
printf '#!/bin/sh\nprintf "%%s\\n" "$@" >"%s/started"\n' "$card" >"$card/bin/minarch.elf"
chmod +x "$card/bin/minarch.elf"
for folder in "${old[@]}"; do echo "1 $folder" >"$folder/A game's name.sfc.sav"; done
printf 'saot_threads = off\n-saot_recompiler = on\nbind A = A\n' >"$USERDATA_PATH/SAOT-saot/minarch.cfg"
mkdir "$SAVES_PATH/SAOT/saot"
echo places >"$SAVES_PATH/SAOT/saot/1.miss"
before=$(cd "$card" && find . -path '*SAOT*' -type f -exec sha256sum {} + | sort)

# A card that is full, or cannot be written: no game without its saves.
: >"${new[0]}.part"
if launch; then fail "goes on without the saves"; fi
[ ! -e "$card/started" ] || fail "starts a game without its saves"
rm "${new[0]}.part"

# A copy that was interrupted.
mkdir "${new[0]}.part"
echo half >"${new[0]}.part/A game's name.sfc.sav"
launch || fail "fails"
[ "$(cat "$card/started")" = "$pak/rrc_libretro.so
$card/Roms/Super Nintendo (RRC)/A game's name.sfc" ] || fail "starts something else"
for number in "${!old[@]}"; do
	cmp "${old[number]}/A game's name.sfc.sav" "${new[number]}/A game's name.sfc.sav" || fail "loses a file"
	[ ! -e "${new[number]}.part" ] || fail "leaves ${new[number]}.part"
done
[ "$(cat "${new[0]}/rrc/1.miss")" = places ] || fail "forgets where the code is"
[ "$(cat "${new[3]}/minarch.cfg")" = "rrc_threads = off
-rrc_recompiler = on
bind A = A" ] || fail "loses the settings"

# What is there now stays.
echo 2 >"${new[0]}/A game's name.sfc.sav"
launch || fail "fails the second time"
[ "$(cat "${new[0]}/A game's name.sfc.sav")" = 2 ] || fail "writes over a new save"
[ "$(cd "$card" && find . -path '*SAOT*' -type f -exec sha256sum {} + | sort)" = "$before" ] || fail "changes the files of SAOT"

# Without any files of SAOT.
rm -rf "${old[@]}" "${new[@]}"
launch || fail "fails on a new card"
[ -d "${new[0]}" ] || fail "makes no folder for the saves"
echo "The launch script: ok"
