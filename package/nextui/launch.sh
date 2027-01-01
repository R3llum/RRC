#!/bin/sh
# NextUI and NX Redux start this with the path of a game. The name of the PAK's folder, RRC, and that of the core
# decide where a game's files are: Saves/RRC and .userdata/shared/RRC-rrc.

PAK=$(cd "$(dirname "$0")" && pwd)
TAG=$(basename "$PAK" .pak)

# adopt OLD NEW: copies a folder of SAOT, the name of this core until version 0.3, when there is no new one yet.
# A copy that was interrupted is called NEW.part, and the next start makes it again. Nothing is deleted.
adopt() {
	if [ -e "$2" ] || [ ! -d "$1" ]; then return 0; fi
	echo "Copying $1 to $2"
	mkdir -p "$2.part" && cp -R "$1/." "$2.part/" || return 1
	for SETTINGS in "$2.part"/*.cfg; do
		# The core options have the name of the core in them.
		[ ! -f "$SETTINGS" ] || sed -i 's/^\(-*\)saot_/\1rrc_/' "$SETTINGS" || return 1
	done
	# What the core knows of each game, so that it does not have to look for its code again.
	[ ! -d "$2.part/saot" ] || mv "$2.part/saot" "$2.part/rrc" || return 1
	sync
	mv "$2.part" "$2"
}

adopt_all() {
	adopt "$SAVES_PATH/SAOT" "$SAVES_PATH/$TAG" &&
		adopt "$SHARED_USERDATA_PATH/SAOT-saot" "$SHARED_USERDATA_PATH/$TAG-rrc" &&
		adopt "$SHARED_USERDATA_PATH/.minui/SAOT" "$SHARED_USERDATA_PATH/.minui/$TAG" &&
		adopt "$USERDATA_PATH/SAOT-saot" "$USERDATA_PATH/$TAG-rrc"
}

play() {
	# A game that starts without its save would write a new one, and then the old one would never be copied.
	adopt_all || {
		echo "The saves of SAOT could not be copied. Is the card full?"
		return 1
	}
	mkdir -p "$SAVES_PATH/$TAG" "$BIOS_PATH/$TAG" "$CHEATS_PATH/$TAG"
	export HOME="$USERDATA_PATH"
	cd "$HOME" || return 1
	minarch.elf "$PAK/rrc_libretro.so" "$1"
}

play "$1" >"$LOGS_PATH/$TAG.txt" 2>&1
