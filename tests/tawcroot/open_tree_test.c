/* open_tree() must name what the other calls name: "/only-in-guest" exists
 * in the guest's root and nowhere on the host. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>

#define NR_OPEN_TREE 428 /* on every architecture */

static int failures;

static int open_tree_at(int fd, const char *path, unsigned flags)
{
	return (int)syscall(NR_OPEN_TREE, fd, path, flags | O_CLOEXEC);
}

static void same(const char *what, int fd, const char *path, int follow)
{
	struct stat got, want;
	if (fd >= 0 && !fstat(fd, &got) &&
	    !fstatat(AT_FDCWD, path, &want, follow ? 0 : AT_SYMLINK_NOFOLLOW) &&
	    got.st_dev == want.st_dev && got.st_ino == want.st_ino)
		return;
	fprintf(stderr, "%s: not %s (fd %d, errno %d)\n", what, path, fd, errno);
	failures++;
}

int main(void)
{
	int root = open_tree_at(AT_FDCWD, "/", 0);
	same("root", root, "/", 1);
	int dir = open_tree_at(root, "only-in-guest", AT_SYMLINK_NOFOLLOW);
	same("below root", dir, "/only-in-guest", 1);
	same("below that", open_tree_at(dir, "below", 0), "/only-in-guest/below", 1);
	same("link", open_tree_at(root, "link", AT_SYMLINK_NOFOLLOW), "/link", 0);
	same("followed link", open_tree_at(root, "link", 0), "/only-in-guest", 1);
	same("empty path", open_tree_at(dir, "", AT_EMPTY_PATH), "/only-in-guest", 1);
	if (mkdirat(root, "only-in-guest", 0755) != -1 || errno != EEXIST) {
		fprintf(stderr, "mkdirat: errno %d\n", errno);
		failures++;
	}
	if (open_tree_at(root, "missing", 0) != -1 || errno != ENOENT) {
		fprintf(stderr, "missing: errno %d\n", errno);
		failures++;
	}
	if (failures) return 1;
	puts("ok");
	return 0;
}
