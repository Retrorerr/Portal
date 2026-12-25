/* The kernel as tawcroot meets it on Android: most devices can be named and
 * opened with O_PATH, but not described, changed, opened or searched. Here that goes
 * for files whose name starts with "denied-". */
#include <errno.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/syscall.h>

extern long tawcroot_raw_syscall(long, long, long, long, long, long, long);

static int denied(int fd)
{
	char link[32] = "/proc/self/fd/", name[512], digits[12];
	int i = 14, d = 0;
	for (unsigned n = (unsigned)fd; n || !d; n /= 10) digits[d++] = '0' + n % 10;
	while (d) link[i++] = digits[--d];
	link[i] = 0;
	long n = tawcroot_raw_syscall(SYS_readlinkat, AT_FDCWD, (long)link,
				      (long)name, sizeof name, 0, 0);
	while (n > 0 && name[n - 1] != '/') n--;
	const char *want = "/denied-";
	for (i = 0; want[i]; i++)
		if (n < 1 || name[n - 1 + i] != want[i]) return 0;
	return 1;
}

long denying_syscall(long nr, long a, long b, long c, long d,
				   long e, long f)
{
	const char *path = (const char *)b;
	int fd = (int)a, own = -1, nofollow = 0, refused;
	switch (nr) {
	case SYS_fstat: case SYS_fchmod: path = ""; break;
	case SYS_openat: nofollow = (int)c & O_NOFOLLOW; break;
	case SYS_newfstatat: nofollow = d & AT_SYMLINK_NOFOLLOW ? O_NOFOLLOW : 0; break;
	case SYS_statx: nofollow = c & AT_SYMLINK_NOFOLLOW ? O_NOFOLLOW : 0; break;
	case SYS_faccessat: case SYS_fchmodat: break;
	default: return tawcroot_raw_syscall(nr, a, b, c, d, e, f);
	}
	if (path && path[0] == '.' && !path[1] && fd >= 0 && denied(fd))
		return -EACCES;
	if (nr == SYS_openat && (c & O_PATH))
		return tawcroot_raw_syscall(nr, a, b, c, d, e, f);
	if (path && *path)
		fd = own = (int)tawcroot_raw_syscall(SYS_openat, a, b,
			O_PATH | O_CLOEXEC | nofollow, 0, 0, 0);
	refused = fd >= 0 && denied(fd);
	if (own >= 0) tawcroot_raw_syscall(SYS_close, own, 0, 0, 0, 0, 0);
	return refused ? -EACCES : tawcroot_raw_syscall(nr, a, b, c, d, e, f);
}
