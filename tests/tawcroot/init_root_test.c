/* /proc/1/root is the guest's own root, though the real process 1 is none of
 * the guest's and Android hides it. The root holds only-in-guest/below. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(ok) do { \
	if (!(ok)) { \
		fprintf(stderr, "line %d: %s: %m\n", __LINE__, #ok); \
		_exit(1); \
	} \
} while (0)

/* What systemd's running_in_chroot() asks, in the ways it has asked it. */
static int same(const char *a, const char *b)
{
	struct stat one, two;
	struct statx x;
	if (stat(a, &one) || stat(b, &two)) return 0;
	int is = one.st_ino == two.st_ino && one.st_dev == two.st_dev;
	int fd = open(a, O_PATH | O_CLOEXEC);
	CHECK(fd >= 0 && fstat(fd, &one) == 0);
	CHECK(is == (one.st_ino == two.st_ino && one.st_dev == two.st_dev));
	close(fd);
	CHECK(statx(AT_FDCWD, a, 0, STATX_INO, &x) == 0 && x.stx_ino == one.st_ino);
	return is;
}

static void finished(pid_t child)
{
	int status;
	CHECK(child > 0 && waitpid(child, &status, 0) == child);
	if (status) _exit(1);
}

int main(int argc, char **argv)
{
	if (argc > 1) {  /* started inside only-in-guest */
		CHECK(!same("/proc/1/root", "/"));
		return 0;
	}
	CHECK(same("/proc/1/root", "/"));
	CHECK(same("/proc/1/root/only-in-guest/below", "/only-in-guest/below"));
	CHECK(same("/proc/1/root/usr", "/usr"));
	CHECK(same("/proc/1/root/../..", "/proc/self/root/../.."));
	int proc = open("/proc", O_PATH | O_DIRECTORY | O_CLOEXEC);
	CHECK(faccessat(proc, "1/root/only-in-guest", F_OK, 0) == 0);

	pid_t child = fork();
	if (!child) {
		CHECK(chroot("/") == 0 && same("/proc/1/root", "/"));
		CHECK(chroot("/only-in-guest") == 0 && chdir("/") == 0);
		CHECK(access("/below", F_OK) == 0);
		CHECK(!same("/proc/1/root", "/"));
		execl(argv[0], argv[0], "chrooted", NULL);
		CHECK(!"exec");
	}
	finished(child);

	/* A sandbox has a process 1 of its own. */
	child = (pid_t)syscall(SYS_clone, CLONE_NEWUSER | CLONE_NEWPID | SIGCHLD, 0, 0, 0, 0);
	if (!child) {
		CHECK(chroot("/only-in-guest") == 0 && chdir("/") == 0);
		CHECK(same("/proc/1/root", "/") && access("/proc/1/root/below", F_OK) == 0);
		child = fork();
		if (!child) {
			CHECK(same("/proc/1/root", "/"));
			CHECK(chroot("/below") == 0 && !same("/proc/1/root", "/"));
			_exit(0);
		}
		finished(child);
		_exit(0);
	}
	finished(child);
	puts("ok");
	return 0;
}
