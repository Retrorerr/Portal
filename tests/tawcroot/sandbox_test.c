/* Binds /dev/dri into a sandbox the way bubblewrap does and checks what comes
 * along. argv[1] is the sandbox's empty root, argv[2] "adreno" when the host's
 * /dev has the Adreno node. */
#define _GNU_SOURCE
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <unistd.h>

static int failures;

static void expect(const char *path, int there)
{
	if ((access(path, F_OK) == 0) == there) return;
	fprintf(stderr, "%s: %s\n", path, there ? "missing" : "unexpected");
	failures++;
}

int main(int argc, char **argv)
{
	if (argc != 3 || chdir(argv[1])) return 2;
	int adreno = !strcmp(argv[2], "adreno");
	if (mkdir("dev", 0755) || mkdir("dev/dri", 0755) || mkdir("dev/shm", 0755))
		return 2;

	if (mount("/dev/shm", "dev/shm", NULL, MS_BIND | MS_REC, NULL)) return 3;
	expect("dev/kgsl-3d0", 0);

	if (mount("/dev/dri", "dev/dri", NULL, MS_BIND | MS_REC, NULL)) return 3;
	expect("dev/dri/renderD128", 1);
	expect("dev/kgsl-3d0", adreno);
	expect("dev/dma_heap/system", adreno);
	expect("dev/ion", 0);

	/* A sandbox inside the sandbox. */
	if (mkdir("inner", 0755) || mkdir("inner/dev", 0755) ||
	    mkdir("inner/dev/dri", 0755))
		return 2;
	if (mount("dev/dri", "inner/dev/dri", NULL, MS_BIND | MS_REC, NULL))
		return 3;
	expect("inner/dev/dri/renderD128", 1);
	expect("inner/dev/kgsl-3d0", adreno);
	expect("inner/dev/dma_heap/system", adreno);

	if (failures) return 1;
	puts("ok");
	return 0;
}
