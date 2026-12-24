/* Removable drives — see drives.h. */

#include <stddef.h>
#include <stdint.h>

#include "drives.h"
#include "errno_neg.h"
#include "io.h"
#include "path.h"
#include "path_scratch.h"
#include "raw_sys.h"
#include "tawc_string.h"
#include "tawc_uapi.h"

char *tawcroot_drives_read(char *buf)
{
	long n = 0;
	long fd = tawc_openat(tawcroot_rootfs_fd, "run/portal/mounts",
			      O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0);
	if (fd >= 0) {
		n = tawc_read((int)fd, buf, TAWCROOT_DRIVES_MAX - 1);
		tawc_close((int)fd);
	}
	buf[n > 0 ? n : 0] = 0;
	return buf;
}

int tawcroot_drives_next(char **at, struct tawcroot_drive *drive)
{
	for (char *p = *at; *p;) {
		char *field[3] = { p, 0, 0 };
		int fields = 1;
		for (; *p && *p != '\n'; p++) {
			if (*p != '\t') continue;
			*p = 0;
			if (fields < 3) field[fields] = p + 1;
			fields++;
		}
		if (!*p) break;  /* cut off: not a whole line */
		*p++ = 0;
		if (fields != 3 || field[0][0] != '/' || !field[0][1] ||
		    field[1][0] != '/' || field[2][0] != '/')
			continue;
		drive->guest = field[0] + 1;
		drive->device_mount = field[1];
		drive->host = field[2];
		*at = p;
		return 1;
	}
	return 0;
}

int tawcroot_drive_is_mount_point(const char *path)
{
	if (!tawc_starts_with(path, "run/media/")) return 0;
	int slashes = 0;
	for (; *path; path++) slashes += *path == '/';
	return slashes == 3;
}

long tawcroot_drive_guest_abs(const char *host, size_t n, char *out, size_t cap)
{
	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	struct tawcroot_drive d;
	for (char *at = tawcroot_drives_read(scratch->buf[0]);
	     tawcroot_drives_next(&at, &d);) {
		size_t len = tawc_strlen(d.host);
		if (len > n || memcmp(host, d.host, len) != 0 ||
		    (len < n && host[len] != '/'))
			continue;
		size_t guest = tawc_strlen(d.guest);
		if (1 + guest + (n - len) + 1 > cap) return TAWC_ENAMETOOLONG;
		out[0] = '/';
		memcpy(out + 1, d.guest, guest);
		memcpy(out + 1 + guest, host + len, n - len);
		out[1 + guest + n - len] = 0;
		return (long)(1 + guest + n - len);
	}
	return TAWC_ENOENT;
}
