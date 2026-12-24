/* Removable drives.
 *
 * Android mounts a USB drive or SD card under a directory it shares with
 * every running app. Portal binds that directory (/run/portal/drives) when
 * the guest starts, so a drive plugged in later is reachable at once. Its
 * portal-udisks service then links it from /run/media/<user>/<name> and
 * writes one line per drive to /run/portal/mounts:
 *
 *   <guest mount point>\t<host mount of its device>\t<host directory>\n
 *
 * To the guest that link is a mount point: a directory in lstat, listed in
 * the mount table, and part of the name of everything on the drive. */

#ifndef TAWCROOT_DRIVES_H
#define TAWCROOT_DRIVES_H

#include <stddef.h>

#define TAWCROOT_DRIVES_BIND "run/portal/drives/"
#define TAWCROOT_DRIVES_MAX  4096

struct tawcroot_drive {
	const char *guest;         /* no leading '/' */
	const char *device_mount;  /* absolute, where the block device is mounted */
	const char *host;          /* absolute, where Portal may use it */
};

/* Read the list into `buf` (TAWCROOT_DRIVES_MAX bytes; empty without one)
 * and step through it. The strings point into `buf`. */
char *tawcroot_drives_read(char *buf);
int   tawcroot_drives_next(char **at, struct tawcroot_drive *drive);

/* 1 iff the folded guest path (no leading '/') is where a drive is linked. */
int tawcroot_drive_is_mount_point(const char *path);

/* The guest name of a file on a drive from its host path host[0..n).
 * Returns its length, or -ENOENT when it is on none. */
long tawcroot_drive_guest_abs(const char *host, size_t n, char *out, size_t cap);

#endif
