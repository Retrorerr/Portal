/* tawcroot keeps programs that run one after another on one core. Nothing
 * of that may show: every program and every thread has the core mask it
 * would have without tawcroot. */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHAIN 40

static cpu_set_t before;
static char self[4096];
static const char *stage;

struct report {
	cpu_set_t mask;
	int core;
};

#define CHECK(condition) do { if (!(condition)) { \
	fprintf(stderr, "%s: line %d: %s (errno %d)\n", stage, __LINE__, #condition, errno); \
	exit(1); } } while (0)

static void check_mask(int line)
{
	cpu_set_t now;
	if (sched_getaffinity(0, sizeof now, &now) || !CPU_EQUAL(&now, &before)) {
		fprintf(stderr, "%s: line %d: %d cores\n", stage, line, CPU_COUNT(&now));
		exit(1);
	}
}
#define CHECK_MASK() check_mask(__LINE__)

static void report(int fd)
{
	struct report r = { .core = sched_getcpu() };
	if (sched_getaffinity(0, sizeof r.mask, &r.mask) || write(fd, &r, sizeof r) != sizeof r) _exit(1);
}

static void run(int fd, char *const more[])
{
	char number[16];
	snprintf(number, sizeof number, "%d", fd);
	char *argv[] = { self, "report", number, more ? more[0] : NULL, NULL };
	execv(self, argv);
}

static void reap(pid_t child, int code)
{
	int status = -1;
	struct rusage usage = { 0 };
	CHECK(wait4(child, &status, 0, &usage) == child);
	CHECK(WIFEXITED(status) && WEXITSTATUS(status) == code);
}

enum how { FORK, FORK_ONLY, SPAWN, VFORK };

/* As vfork() does it on aarch64. Inline: the child shares the stack, so it
 * must not return from a function its parent has yet to return from. */
static inline __attribute__((always_inline)) long vfork_clone(void)
{
	const long flags = CLONE_VM | CLONE_VFORK | SIGCHLD;
#if defined(__aarch64__)
	register long result __asm__("x0") = flags;
	register long stack __asm__("x1") = 0;
	register long number __asm__("x8") = SYS_clone;
	__asm__ volatile("svc #0" : "+r"(result) : "r"(stack), "r"(number) : "x2", "x3", "x4", "memory", "cc");
#else
	long result = SYS_clone;
	__asm__ volatile("syscall" : "+a"(result) : "D"(flags), "S"(0L) : "rdx", "rcx", "r8", "r10", "r11", "memory", "cc");
#endif
	return result;
}

/* One program of a chain. Returns whether it ran where its parent did. */
static int one(enum how how)
{
	int fd[2];
	struct report r;
	CHECK(!pipe(fd));
	const int core = sched_getcpu();
	pid_t child;
	if (how == SPAWN) {
		char number[16];
		snprintf(number, sizeof number, "%d", fd[1]);
		char *argv[] = { self, "report", number, NULL };
		CHECK(!posix_spawn(&child, self, NULL, NULL, argv, environ));
	} else if (how == VFORK) {
		/* A failed start first, as execvp does for each PATH entry. */
		child = (pid_t)vfork_clone();
		if (!child) {
			execl("/nowhere/at/all", "x", NULL);
			run(fd[1], NULL);
			_exit(1);
		}
	} else if (!(child = fork())) {
		if (how == FORK) run(fd[1], NULL);
		report(fd[1]);
		_exit(0);
	}
	CHECK(child > 0);
	CHECK_MASK();
	CHECK(read(fd[0], &r, sizeof r) == sizeof r);
	reap(child, 0);
	CHECK_MASK();
	CHECK(CPU_EQUAL(&r.mask, &before));
	close(fd[0]);
	close(fd[1]);
	return r.core == core;
}

/* Only a quick succession of programs is a chain, and not from a process
 * that had many running at once just before. */
static void quickly(void)
{
	usleep(600000);
	for (int i = 0; i < 5; i++) one(FORK_ONLY);
}

/* The child of a vfork chooses its cores. Its parent keeps all of them. */
static void chosen_in_vfork(void)
{
	int fd[2];
	struct report r;
	cpu_set_t last;
	stage = "chosen in vfork";
	quickly();
	CPU_ZERO(&last);
	CPU_SET(CPU_COUNT(&before) - 1, &last);
	CHECK(!pipe(fd));
	const pid_t child = (pid_t)vfork_clone();
	if (!child) {
		if (syscall(SYS_sched_setaffinity, 0, sizeof last, &last)) _exit(2);
		run(fd[1], NULL);
		_exit(1);
	}
	CHECK(child > 0);
	CHECK_MASK();
	CHECK(read(fd[0], &r, sizeof r) == sizeof r);
	reap(child, 0);
	CHECK(CPU_EQUAL(&r.mask, &last));
	CHECK_MASK();
	close(fd[0]);
	close(fd[1]);
}

static void chain(const char *name, enum how how, int stay)
{
	int stayed = 0;
	stage = name;
	for (int i = 0; i < CHAIN; i++) stayed += one(how);
	/* The kernel by itself starts them on other, idle cores. */
	if (stay && stayed < CHAIN / 4) {
		fprintf(stderr, "%s: %d of %d stayed\n", name, stayed, CHAIN);
		exit(1);
	}
}

static void *chains(void *unused)
{
	for (int i = 0; i < CHAIN; i++) one(i % 4);
	return unused;
}

static int signals;
static jmp_buf out;
static void count(int number) { (void)number; signals++; }
static void leave(int number) { (void)number; siglongjmp(out, 1); }

static pid_t sleeper(void)
{
	quickly();
	const pid_t child = fork();
	CHECK(child >= 0);
	if (!child) {
		usleep(300000);
		_exit(7);
	}
	return child;
}

/* A sleeping wait behaves as the kernel's, whatever a signal does to it. */
static void interrupted(void)
{
	struct sigaction action = { .sa_handler = count, .sa_flags = SA_RESTART };
	stage = "restarted";
	CHECK(!sigaction(SIGALRM, &action, NULL));
	pid_t child = sleeper();
	ualarm(50000, 0);
	reap(child, 7);
	CHECK(signals == 1);
	CHECK_MASK();

	stage = "interrupted";
	action.sa_flags = 0;
	CHECK(!sigaction(SIGALRM, &action, NULL));
	child = sleeper();
	ualarm(50000, 0);
	CHECK(waitpid(child, NULL, 0) == -1 && errno == EINTR);
	CHECK_MASK();
	reap(child, 7);
	CHECK_MASK();

	/* Others see a sleeping shell's own mask, and may change it. */
	for (int choose = 0; choose < 2; choose++) {
		cpu_set_t seen;
		int status = -1;
		stage = choose ? "chosen asleep" : "seen asleep";
		quickly();
		child = fork();
		if (!child) {
			usleep(100000);
			if (sched_getaffinity(getppid(), sizeof seen, &seen) || !CPU_EQUAL(&seen, &before)) _exit(1);
			CPU_ZERO(&seen);
			CPU_SET(CPU_COUNT(&before) - 1, &seen);
			_exit(choose && sched_setaffinity(getppid(), sizeof seen, &seen));
		}
		CHECK(waitpid(child, &status, 0) == child && !status);
		if (!choose) continue;
		CHECK(!sched_getaffinity(0, sizeof seen, &seen) && CPU_COUNT(&seen) == 1);
		CHECK(CPU_ISSET(CPU_COUNT(&before) - 1, &seen));
		CHECK(!sched_setaffinity(0, sizeof before, &before));
	}
	CHECK_MASK();

	stage = "jumped out";
	action.sa_handler = leave;
	CHECK(!sigaction(SIGALRM, &action, NULL));
	child = sleeper();
	if (!sigsetjmp(out, 1)) {
		ualarm(50000, 0);
		waitpid(child, NULL, 0);
		CHECK(!"left the wait");
	}
	CHECK_MASK();
	reap(child, 7);
}

int main(int argc, char **argv)
{
	if (argc > 2) {
		report(atoi(argv[2]));
		return 0;
	}
	stage = "start";
	const ssize_t length = readlink("/proc/self/exe", self, sizeof self - 1);
	CHECK(length > 0);
	CHECK(!sched_getaffinity(0, sizeof before, &before));
	const int stay = CPU_COUNT(&before) > 1 && CPU_COUNT(&before) == sysconf(_SC_NPROCESSORS_CONF);

	chain("fork", FORK_ONLY, stay);
	chain("fork and exec", FORK, stay);
	chain("posix_spawn", SPAWN, stay);
	chain("vfork", VFORK, stay);
	chosen_in_vfork();
	interrupted();

	stage = "threads";
	pthread_t thread[6];
	for (int count = 2; count <= 6; count++) {
		quickly();
		for (int i = 0; i < count; i++) CHECK(!pthread_create(&thread[i], NULL, chains, NULL));
		for (int i = 0; i < count; i++) CHECK(!pthread_join(thread[i], NULL));
		CHECK_MASK();
	}

	/* More at once than any core has room for. */
	stage = "parallel";
	pid_t child[32];
	for (int i = 0; i < 32; i++)
		if (!(child[i] = fork())) {
			for (int k = 0; k < 5; k++) one(k % 4);
			_exit(i);
		}
	for (int i = 0; i < 32; i++) reap(child[i], i);
	CHECK_MASK();

	/* The user's own choice stays. */
	if (stay) {
		quickly();
		const int core = sched_getcpu();
		CPU_ZERO(&before);
		CPU_SET(core, &before);
		CHECK(!sched_setaffinity(0, sizeof before, &before));
		chain("chosen core", FORK, 0);
		chain("chosen core, posix_spawn", SPAWN, 0);
		chain("chosen core, vfork", VFORK, 0);
	}
	puts("ok");
	return 0;
}
