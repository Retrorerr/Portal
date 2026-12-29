/* Devices Android refuses to describe look like root's: there, but closed.
 * argv[1] holds denied-node, denied-folder, an empty sandbox/ and locked/,
 * a folder of the user's own with something in it and no permissions. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

static int failures;

#define CHECK(ok) do { \
	errno = 0; \
	if (!(ok)) { \
		fprintf(stderr, "line %d: %s: %m\n", __LINE__, #ok); \
		failures++; \
	} \
} while (0)

/* Every way to ask agrees. */
static void described(const char *path, mode_t type)
{
	struct stat st, by_fd;
	struct statx stx;
	fprintf(stderr, "%s\n", path);
	CHECK(stat(path, &st) == 0 && (st.st_mode & S_IFMT) == type);
	CHECK(st.st_uid == 0 && !(st.st_mode & 077));
	CHECK(lstat(path, &st) == 0 && (st.st_mode & S_IFMT) == type);
	CHECK(statx(AT_FDCWD, path, 0, STATX_BASIC_STATS, &stx) == 0 &&
	      (stx.stx_mode & S_IFMT) == type && stx.stx_ino == st.st_ino);
	CHECK(access(path, F_OK) == 0);
	int fd = open(path, O_PATH | O_CLOEXEC);
	CHECK(fd >= 0);
	/* systemd takes no answer without the mount. */
	CHECK(statx(fd, "", AT_EMPTY_PATH, STATX_MNT_ID, &stx) == 0 &&
	      stx.stx_mask & STATX_MNT_ID &&
	      stx.stx_attributes_mask & STATX_ATTR_MOUNT_ROOT);
	CHECK(statx(AT_FDCWD, path, 0, STATX_MNT_ID, &stx) == 0 &&
	      stx.stx_mask & STATX_MNT_ID &&
	      stx.stx_attributes_mask & STATX_ATTR_MOUNT_ROOT);
	CHECK(fstat(fd, &by_fd) == 0 && by_fd.st_mode == st.st_mode &&
	      by_fd.st_ino == st.st_ino);
	CHECK(fstatat(fd, "", &by_fd, AT_EMPTY_PATH) == 0 &&
	      by_fd.st_ino == st.st_ino);
	close(fd);
}

/* Package installs set these up as root, by name and by descriptor. */
static void set_up_by_root(const char *path)
{
	int fd = open(path, O_PATH | O_CLOEXEC);
	CHECK(chmod(path, 0666) == 0);
	CHECK(chown(path, 0, 6) == 0);
	CHECK(fchownat(fd, "", 0, 6, AT_EMPTY_PATH) == 0);
	CHECK(syscall(452 /* fchmodat2 */, fd, "", 0666, AT_EMPTY_PATH) == 0);
	CHECK(syscall(452, AT_FDCWD, path, 0666, 0) == 0);
	CHECK(syscall(452, AT_FDCWD, path, 0666, AT_SYMLINK_NOFOLLOW) == 0);
	close(fd);
	CHECK(chown("missing", 0, 6) == -1 && errno == ENOENT);
}

/* Listing one finds nothing; it is no error a program could trip over. */
static void lists_empty(const char *path)
{
	int fd = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC), entries = 0;
	CHECK(fd >= 0);
	CHECK(!(fcntl(fd, F_GETFL) & O_PATH));
	close(fd);
	/* Without saying that it is a directory. */
	fd = open(path, O_RDONLY | O_CLOEXEC);
	CHECK(fd >= 0);
	CHECK(!(fcntl(fd, F_GETFL) & O_PATH));
	CHECK(fcntl(fd, F_GETFD) == FD_CLOEXEC);
	DIR *by_fd = fdopendir(fd);
	CHECK(by_fd != NULL && readdir(by_fd) == NULL);
	if (by_fd) closedir(by_fd);
	DIR *dir = opendir(path);
	CHECK(dir != NULL);
	if (!dir) return;
	errno = 0;
	while (readdir(dir)) entries++;
	if (errno || entries) {
		fprintf(stderr, "%s: %d entries, %m\n", path, entries);
		failures++;
	}
	closedir(dir);
}

/* Never empty: a user is refused, root sees what is there. */
static void locked(const char *path)
{
	int entries = 0;
	errno = 0;
	DIR *dir = opendir(path);
	if (!dir) {
		int refused = errno == EACCES;
		CHECK(refused);
		return;
	}
	while (readdir(dir)) entries++;
	closedir(dir);
	CHECK(entries == 3);
}

int main(int argc, char **argv)
{
	struct stat st;
	if (argc != 2 || chdir(argv[1])) return 2;
	char node[512], folder[512];
	snprintf(node, sizeof node, "%s/denied-node", argv[1]);
	snprintf(folder, sizeof folder, "%s/denied-folder", argv[1]);

	described(node, S_IFCHR);
	described(folder, S_IFDIR);
	described("denied-node", S_IFCHR);
	CHECK(geteuid() == 0);
	set_up_by_root(node);
	set_up_by_root(folder);
	CHECK(access(node, R_OK) == -1 && errno == EACCES);
	CHECK(open(node, O_RDONLY) == -1 && errno == EACCES);
	CHECK(open(node, O_RDWR) == -1 && errno == EACCES);
	CHECK(stat("missing", &st) == -1 && errno == ENOENT);
	CHECK(access("missing", F_OK) == -1 && errno == ENOENT);
	lists_empty(folder);
	locked("locked");

	/* bubblewrap's --dev-bind-try. */
	if (mkdir("sandbox/folder", 0755) || mkdir("sandbox/locked", 0755))
		return 2;
	int file = open("sandbox/node", O_CREAT | O_WRONLY, 0644);
	if (file < 0) return 2;
	close(file);
	CHECK(mount(node, "sandbox/node", NULL, MS_BIND | MS_REC, NULL) == 0);
	CHECK(mount(folder, "sandbox/folder", NULL, MS_BIND | MS_REC, NULL) == 0);
	described("sandbox/node", S_IFCHR);
	described("sandbox/folder", S_IFDIR);
	set_up_by_root("sandbox/node");
	set_up_by_root("sandbox/folder");
	lists_empty("sandbox/folder");
	CHECK(mount("locked", "sandbox/locked", NULL, MS_BIND | MS_REC, NULL) == 0);
	locked("sandbox/locked");

	if (failures) return 1;
	puts("ok");
	return 0;
}
