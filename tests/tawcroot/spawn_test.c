/* Runs inside tawcroot (see tests/tawcroot_spawn.rs). Starting programs must
 * not leave memory mappings behind in the program that starts them, and each
 * started program must see exactly the command line and environment it was
 * given, also when the starting process is over its own memory limit. */
#include <errno.h>
#include <pthread.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

#define SPAWNS 64
#define THREADS 4
/* Room for what libc maps on its own; a leak adds at least one per spawn. */
#define SLACK 16

static char *self;

static void fail(const char *what, long a, long b)
{
	fprintf(stderr, "%s: %ld, expected %ld\n", what, a, b);
	exit(1);
}

static int mappings(void)
{
	FILE *f = fopen("/proc/self/maps", "r");
	int c, n = 0;
	if (!f) fail("open maps", -1, 0);
	while ((c = getc(f)) != EOF) n += c == '\n';
	fclose(f);
	return n;
}

static int run(char **argv, char **envp)
{
	pid_t pid;
	int status = 0;
	int rc = posix_spawn(&pid, argv[0], NULL, NULL, argv, envp);
	if (rc) return rc;
	if (waitpid(pid, &status, 0) != pid) return -1;
	return status ? -1 : 0;
}

/* As image loaders do it: the child limits its memory, then starts the
 * program. The limit is for that program; what the parent holds, and the
 * child with it, may be far more. */
static int run_limited(char **argv, char **envp, int shared)
{
	const struct rlimit limit = { 512 << 20, 512 << 20 };
	int status = 0;
	pid_t pid = shared ? vfork() : fork();
	if (!pid) {
		if (!setrlimit(RLIMIT_AS, &limit)) execve(argv[0], argv, envp);
		_exit(errno);
	}
	if (pid < 0 || waitpid(pid, &status, 0) != pid) return -1;
	return status;
}

static void *spawn_limited(void *unused)
{
	char *argv[] = { self, "quit", NULL };
	char *envp[] = { "A=1", NULL };
	(void)unused;
	for (int i = 0; i < SPAWNS; i++)
		if (run_limited(argv, envp, i & 1)) fail("limited spawn", i, 0);
	return NULL;
}

static void check_limited(void)
{
	static const size_t lengths[] = { 0, 5, 4096, 100000 };
	void *held = mmap(NULL, (size_t)4 << 30, PROT_NONE,
			  MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
	pthread_t t[THREADS];
	if (held == MAP_FAILED) fail("reserve", -1, 0);
	int before = mappings();
	for (size_t i = 0; i < 2 * (sizeof lengths / sizeof *lengths); i++) {
		size_t length = lengths[i / 2];
		char *arg = malloc(length + 1);
		char *argv[] = { self, "check", arg, "", "last", NULL };
		char *envp[] = { "FIRST=1", "EMPTY=", "LAST=two words", NULL };
		memset(arg, 'x', length);
		arg[length] = 0;
		/* Past 84 KiB only the arguments themselves are complete. */
		if (length > 80000) argv[1] = "quit";
		if (run_limited(argv, envp, i & 1)) fail("limited, length", (long)length, 0);
		free(arg);
	}
	/* The stack limit decides how much room arguments get. */
	struct rlimit stack, small;
	getrlimit(RLIMIT_STACK, &stack);
	small = stack;
	for (int mib = 1; mib <= 9; mib++) {
		small.rlim_cur = (rlim_t)mib << 20;
		if (setrlimit(RLIMIT_STACK, &small)) fail("stack limit", mib, 0);
		spawn_limited(NULL);
	}
	setrlimit(RLIMIT_STACK, &stack);
	/* No single argument may exceed 32 pages, memory or not. */
	size_t big = 33 * (size_t)sysconf(_SC_PAGESIZE);
	char *arg = malloc(big + 1);
	char *argv[] = { self, "quit", arg, NULL };
	char *envp[] = { NULL };
	memset(arg, 'x', big);
	arg[big] = 0;
	for (int i = 0; i < 2; i++) {
		int status = run_limited(argv, envp, i);
		if (WEXITSTATUS(status) != E2BIG) fail("long argument", status, E2BIG);
	}
	free(arg);
	for (int i = 0; i < THREADS; i++)
		if (pthread_create(&t[i], NULL, spawn_limited, NULL)) fail("thread", i, 0);
	for (int i = 0; i < THREADS; i++) pthread_join(t[i], NULL);
	if (mappings() > before + SLACK) fail("mappings after limited", mappings(), before);
	munmap(held, (size_t)4 << 30);
}

static void *spawn_many(void *unused)
{
	char *argv[] = { self, "quit", NULL };
	char *envp[] = { "A=1", NULL };
	(void)unused;
	for (int i = 0; i < SPAWNS; i++) {
		int rc = run(argv, envp);
		if (rc) fail("spawn", rc, 0);
	}
	return NULL;
}

static void spawn_threads(void)
{
	pthread_t t[THREADS];
	for (int i = 0; i < THREADS; i++)
		if (pthread_create(&t[i], NULL, spawn_many, NULL)) fail("thread", i, 0);
	for (int i = 0; i < THREADS; i++) pthread_join(t[i], NULL);
}

/* The file must hold the strings back to back; only NULs may follow. */
static void check_file(const char *path, char **strings)
{
	static char buf[1 << 20];
	FILE *f = fopen(path, "r");
	size_t n = f ? fread(buf, 1, sizeof buf, f) : 0, at = 0;
	for (; *strings; strings++) {
		size_t len = strlen(*strings) + 1;
		if (at + len > n || memcmp(buf + at, *strings, len)) fail(path, (long)n, (long)(at + len));
		at += len;
	}
	for (; at < n; at++)
		if (buf[at]) fail(path, (long)n, (long)at);
}

static void check_command_line(size_t length)
{
	char *arg = malloc(length + 1);
	char *argv[] = { self, "check", arg, "", "last", NULL };
	char *envp[] = { "FIRST=1", "EMPTY=", "LAST=two words", NULL };
	memset(arg, 'x', length);
	arg[length] = 0;
	int rc = run(argv, envp);
	if (rc) fail("command line of length", (long)length, rc);
	free(arg);
}

int main(int argc, char **argv, char **envp)
{
	self = argv[0];
	if (argc > 1 && !strcmp(argv[1], "quit")) return 0;
	if (argc > 1 && !strcmp(argv[1], "check")) {
		if (argc != 5 || !envp[2] || envp[3]) fail("arguments", argc, 5);
		check_file("/proc/self/cmdline", argv);
		check_file("/proc/self/environ", envp);
		return 0;
	}

	spawn_threads(); /* lets libc settle */
	int before = mappings();
	spawn_many(NULL);
	if (mappings() > before + SLACK) fail("mappings after spawning", mappings(), before);
	spawn_threads();
	if (mappings() > before + SLACK) fail("mappings after threads", mappings(), before);

	char *missing[] = { "/nonexistent/program", NULL };
	for (int i = 0; i < SPAWNS; i++)
		if (run(missing, envp) != 2 /* ENOENT */) fail("missing program", i, 2);
	if (mappings() > before + SLACK) fail("mappings after failures", mappings(), before);

	/* Around the 4096-byte filler, then up to and past the 84 KiB limit. */
	for (size_t n = 4000; n < 4200; n++) check_command_line(n);
	size_t lengths[] = { 0, 1, 5, 100, 8191, 8192, 8193, 40000, 80000 };
	for (size_t i = 0; i < sizeof lengths / sizeof *lengths; i++) check_command_line(lengths[i]);
	char *big = malloc(120001);
	memset(big, 'x', 120000);
	big[120000] = 0;
	char *huge[] = { self, "quit", big, NULL };
	if (run(huge, envp)) fail("very long command line", 120000, 0);
	check_limited();
	puts("ok");
	return 0;
}
