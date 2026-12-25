/* Which Box64 tawcroot starts an x86 program with.
 * Built and started by tests/tawcroot_foreign_elf.rs. */
#include <string.h>

#include "errno_neg.h"
#include "loader_exec.h"
#include "raw_sys.h"

#define PORTAL "/usr/local/lib/portal/box64/box64"
#define STEAM  "/usr/share/steam/compatibilitytools.d/portal-box64/box64"
#define DISTRO "/usr/bin/box64"

enum { X86_64 = 62, I386 = 3, AARCH64 = 183, ARM = 40, EXEC = 2, DYN = 3 };

static uint8_t file[64];
static long file_size;
static const char *installed[3];
static int opened;

/* The program is fd 3, an opened Box64 is fd 4. */
long tawcroot_raw_syscall(long nr, long a, long b, long c, long d, long e, long f)
{
	(void)e; (void)f;
	if (nr == TAWC_SYS_pread64 && a == 3 && !d) {
		const long n = c < file_size ? c : file_size;
		memcpy((void *)b, file, (size_t)n);
		return n;
	}
	if (nr == TAWC_SYS_close && a == 4) {
		opened--;
		return 0;
	}
	fprintf(stderr, "unexpected syscall %ld\n", nr);
	exit(1);
}

long tawcroot_rescue_open_in_view(const char *path)
{
	for (int i = 0; i < 3; i++) {
		if (installed[i] && !strcmp(installed[i], path)) {
			opened++;
			return 4;
		}
	}
	return TAWC_ENOENT;
}

static void program(int bits, int machine, int type)
{
	static const uint8_t ident[16] = { 0x7f, 'E', 'L', 'F', 0, 1, 1 };
	memset(file, 0, sizeof file);
	memcpy(file, ident, sizeof ident);
	file[4] = bits == 64 ? 2 : 1;
	file[16] = (uint8_t)type;
	file[18] = (uint8_t)machine;
	file_size = bits == 64 ? 64 : 52;
}

static void expect(int line, const char *want)
{
	const char *got = tawcroot_foreign_elf_interp(3);
	if ((!want != !got) || (want && strcmp(want, got))) {
		fprintf(stderr, "line %d: got %s, expected %s\n", line,
			got ? got : "none", want ? want : "none");
		exit(1);
	}
	if (opened) {
		fprintf(stderr, "line %d: left a file open\n", line);
		exit(1);
	}
}
#define EXPECT(want) expect(__LINE__, want)

int main(void)
{
	/* A system without any keeps the kernel's answer. */
	program(64, X86_64, DYN); EXPECT(NULL);
	program(32, I386, EXEC); EXPECT(NULL);

	/* The distribution's build may not run 32-bit programs. */
	installed[2] = DISTRO;
	program(64, X86_64, DYN); EXPECT(DISTRO);
	program(32, I386, EXEC); EXPECT(NULL);

	installed[1] = STEAM;
	program(64, X86_64, DYN); EXPECT(STEAM);
	program(32, I386, EXEC); EXPECT(NULL);

	installed[0] = PORTAL;
	program(64, X86_64, DYN); EXPECT(PORTAL);
	program(64, X86_64, EXEC); EXPECT(PORTAL);
	program(32, I386, DYN); EXPECT(PORTAL);
	program(32, I386, EXEC); EXPECT(PORTAL);

	/* An AppImage writes its type into the padding. */
	program(64, X86_64, DYN);
	memcpy(file + 8, "AI\2", 3);
	EXPECT(PORTAL);

	/* Everything else is not Box64's: the system's own programs, 32-bit
	 * ARM, x32, object files, big-endian and cut-off files, text. */
	program(64, AARCH64, DYN); EXPECT(NULL);
	program(32, ARM, EXEC); EXPECT(NULL);
	program(32, X86_64, EXEC); EXPECT(NULL);
	program(64, I386, EXEC); EXPECT(NULL);
	program(64, X86_64, 1); EXPECT(NULL);
	program(64, X86_64, DYN); file[5] = 2; EXPECT(NULL);
	program(64, X86_64, DYN); file_size = 19; EXPECT(NULL);
	file_size = 0; EXPECT(NULL);
	memcpy(file, "#!/bin/sh\necho hello, world\n", 28);
	file_size = 28; EXPECT(NULL);
	return 0;
}
