/* tawcroot starts a program's main thread on the fastest cores, here the first
 * two. The kernel's own files say so; the program must not find out. */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define FAST 3UL

static char self[4096];
static cpu_set_t all;

#define CHECK(condition) do { if (!(condition)) { \
	fprintf(stderr, "line %d: %s (errno %d, cores %lx)\n", __LINE__, #condition, errno, cores()); \
	exit(1); } } while (0)

/* The mask the kernel has for a thread. */
static unsigned long cores_of(int thread)
{
	char path[64], line[256];
	unsigned long mask = 0;
	snprintf(path, sizeof path, "/proc/%d/status", thread);
	FILE *file = fopen(path, "r");
	while (file && fgets(line, sizeof line, file)) {
		if (strncmp(line, "Cpus_allowed:", 13)) continue;
		/* Groups of 32 bits. The last ones are the first cores. */
		char *last = strrchr(line, ',');
		mask = strtoul(last ? last + 1 : line + 13, NULL, 16);
	}
	if (file) fclose(file);
	return mask;
}

static unsigned long cores(void)
{
	return cores_of((int)syscall(SYS_gettid));
}

static double seconds(clockid_t clock)
{
	struct timespec now;
	clock_gettime(clock, &now);
	return (double)now.tv_sec + (double)now.tv_nsec / 1e9;
}

/* Work as a start does, with a call that traps now and then. */
static void work(double cpu)
{
	const double end = seconds(CLOCK_THREAD_CPUTIME_ID) + cpu;
	while (seconds(CLOCK_THREAD_CPUTIME_ID) < end) access("/none", F_OK);
}

static int sees_all(void)
{
	cpu_set_t now;
	return !sched_getaffinity(0, sizeof now, &now) && CPU_EQUAL(&now, &all);
}

static void *thread(void *unused)
{
	(void)unused;
	return (void *)cores();
}

static void ended(pid_t child)
{
	int status = -1;
	CHECK(waitpid(child, &status, 0) == child);
	CHECK(WIFEXITED(status) && !WEXITSTATUS(status));
}

static void start(const char *what)
{
	extern char **environ;
	char *arguments[] = { self, (char *)what, NULL };
	pid_t child;
	CHECK(!posix_spawn(&child, self, NULL, NULL, arguments, environ));
	ended(child);
}

int main(int argc, char **argv)
{
	CHECK(readlink("/proc/self/exe", self, sizeof self - 1) > 0);
	if (argc < 2) {
		/* The engine sees starts from the second program on. */
		char *arguments[] = { self, "start", NULL };
		execv(self, arguments);
		return 1;
	}
	if (!strcmp(argv[1], "small")) {
		/* It ends before it is worth a fast core. */
		CHECK(cores() != FAST);
		return 0;
	}
	if (!strcmp(argv[1], "second")) {
		/* There is one place, and its parent has it. */
		work(0.05);
		CHECK(cores() != FAST);
		return 0;
	}
	if (!strcmp(argv[1], "sleeps")) {
		work(0.05);
		CHECK(cores() == FAST);
		pause();
	}
	if (!strcmp(argv[1], "script")) {
		/* One that starts others belongs to them. */
		work(0.05);
		CHECK(cores() == FAST);
		for (int i = 0; i < 3; i++) start("small");
		CHECK(cores() != FAST);
		return 0;
	}
	if (!strcmp(argv[1], "chooses")) {
		/* What a program asks for itself stays. */
		work(0.05);
		CHECK(cores() == FAST);
		CPU_ZERO(&all);
		CPU_SET(1, &all);
		CHECK(!sched_setaffinity(0, sizeof all, &all));
		work(0.7);
		CHECK(cores() == 2 && sees_all());
		return 0;
	}
	const unsigned long every = cores();
	work(0.02);
	CHECK(cores() == FAST);
	CHECK(!sched_getaffinity(0, sizeof all, &all) && CPU_COUNT(&all) > 2);
	CHECK(sees_all() && sysconf(_SC_NPROCESSORS_ONLN) > 2);
	CHECK(cores() == FAST);

	pthread_t other;
	void *theirs;
	CHECK(!pthread_create(&other, NULL, thread, NULL));
	CHECK(!pthread_join(other, &theirs) && (unsigned long)theirs == every);
	CHECK(cores() == FAST);

	pid_t child = fork();
	if (!child) _exit(cores() == every && sees_all() ? 0 : 1);
	ended(child);
	CHECK(cores() == FAST);

	/* Two programs so far, so not a script yet. */
	start("second");
	CHECK(cores() == FAST);

	/* Half a second, and all is as it was. */
	const double end = seconds(CLOCK_MONOTONIC) + 0.6;
	while (seconds(CLOCK_MONOTONIC) < end) usleep(1000);
	(void)cores();
	CHECK(cores() == every && sees_all());

	/* One that sleeps from its start on is freed by the next. */
	char *arguments[] = { self, "sleeps", NULL };
	extern char **environ;
	CHECK(!posix_spawn(&child, self, NULL, NULL, arguments, environ));
	usleep(700000);
	CHECK(cores_of(child) == FAST);
	start("chooses");
	CHECK(cores_of(child) == every);
	kill(child, SIGKILL);
	waitpid(child, NULL, 0);

	start("small");
	start("script");
	puts("ok");
	return 0;
}
