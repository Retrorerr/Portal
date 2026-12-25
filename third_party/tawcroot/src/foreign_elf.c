/* Programs for another machine, and what runs them. See loader_exec.h. */

#include <stddef.h>
#include <stdint.h>

#include "io.h"
#include "loader_elf.h"
#include "loader_exec.h"
#include "raw_sys.h"

/* From rescue.h, which the host cannot compile for tests/tawcroot. */
extern long tawcroot_rescue_open_in_view(const char *guest_path);

const char *tawcroot_foreign_elf_interp(int fd)
{
#if defined(__aarch64__)
	/* Portal's own Box64 comes first. Every workspace has it, so a program
	 * runs the same in all of them, and it carries the fixes in
	 * patches/box64. Portal used to install the distribution's build along
	 * with Steam, so one in /usr/bin does not mean that the user chose it.
	 * It is also the only one known to run 32-bit programs: a Box64 built
	 * without that hands the program back to execve, and so to itself. */
	static const char *const box64[] = {
		"/usr/local/lib/portal/box64/box64",
		/* Where earlier releases put it, until it has been moved. */
		"/usr/share/steam/compatibilitytools.d/portal-box64/box64",
		"/usr/bin/box64",
	};
	uint8_t eh[20];
	if (tawc_pread64(fd, eh, sizeof eh, 0) != (long)sizeof eh) return 0;
	if (eh[0] != 0x7f || eh[1] != 'E' || eh[2] != 'L' || eh[3] != 'F' ||
	    eh[5] != 1 /* LSB */)
		return 0;
	const unsigned class = eh[4];
	const unsigned type = eh[16] | (unsigned)eh[17] << 8;
	const unsigned machine = eh[18] | (unsigned)eh[19] << 8;
	if (type != TAWC_ET_EXEC && type != TAWC_ET_DYN) return 0;
	size_t usable;
	if (class == 2 /* ELFCLASS64 */ && machine == TAWC_EM_X86_64)
		usable = sizeof box64 / sizeof box64[0];
	else if (class == 1 /* ELFCLASS32 */ && machine == TAWC_EM_386)
		usable = 1;
	else
		return 0;
	for (size_t i = 0; i < usable; i++) {
		long found = tawcroot_rescue_open_in_view(box64[i]);
		if (found < 0) continue;
		tawc_close((int)found);
		return box64[i];
	}
	return 0;
#else
	(void)fd;
	return 0;
#endif
}
