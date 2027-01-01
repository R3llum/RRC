/* Counts the blocks that QEMU runs, for profile.py. QEMU writes a line of its log for each of them and
 * flushes it, which takes nearly all of the time. Loaded into QEMU with LD_PRELOAD, this takes those
 * lines before they become text. The counts are in a file that both sides map, so nothing has to be
 * done at the end. */
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define PLACES (1u << 17)

/* profile.py reads this layout. */
struct place {
	uint64_t address;
	uint64_t count;
	char name[240];
};

static struct place *places;
static int started;

__attribute__((constructor)) static void open_places(void)
{
	const char *path = getenv("RRC_COUNTS");
	size_t size = PLACES * sizeof(struct place);
	int file = path ? open(path, O_RDWR | O_CREAT | O_TRUNC, 0644) : -1;

	if (file < 0 || ftruncate(file, (off_t)size) != 0)
		return;
	void *memory = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);

	close(file);
	if (memory != MAP_FAILED)
		places = memory;
}

static void count(uint64_t address, const char *name)
{
	uint32_t at = (uint32_t)((address >> 2) * 0x9e3779b1u) % PLACES;

	/* Loading the game comes before the frames, and is left out. */
	if (!started && !strstr(name, "run_frames"))
		return;
	started = 1;
	for (uint32_t tries = 0; tries < PLACES; tries++, at = (at + 1) % PLACES) {
		if (places[at].count == 0) {
			places[at].address = address;
			strncpy(places[at].name, name, sizeof(places[at].name) - 1);
		}
		if (places[at].address == address) {
			places[at].count++;
			return;
		}
	}
}

int __vfprintf_chk(FILE *file, int flag, const char *format, va_list list)
{
	(void)flag;
	if (!places || strncmp(format, "Trace %d: %p [", 14) != 0)
		return vfprintf(file, format, list);
	(void)va_arg(list, int);
	(void)va_arg(list, void *);
	(void)va_arg(list, uint64_t);
	uint64_t address = va_arg(list, uint64_t);

	(void)va_arg(list, uint32_t);
	(void)va_arg(list, uint32_t);
	count(address, va_arg(list, const char *));
	return 0;
}
