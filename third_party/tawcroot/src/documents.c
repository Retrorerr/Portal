/* Files a user picked for a sandboxed app — see documents.h. */

#include <stddef.h>
#include <stdint.h>

#include "documents.h"
#include "errno_neg.h"
#include "io.h"
#include "path.h"
#include "path_scratch.h"
#include "raw_sys.h"
#include "tawc_string.h"
#include "tawc_uapi.h"

#define SHOWN "/run/portal/documents"
#define FILES "/run/portal/document-files"
#define TEMPORARY ".xdp-"

/* Where SHOWN ends in the bind's source, or 0 when it is another bind. */
static size_t shown_end(const struct tawcroot_bind *b)
{
	const size_t len = sizeof SHOWN - 1;
	/* Every one is mounted as ".../doc"; most binds are ruled out here. */
	if (b->dst_len < 4 || memcmp(b->dst + b->dst_len - 4, "/doc", 4) != 0)
		return 0;
	for (size_t i = 0; i + len <= b->src_len; i++)
		if (memcmp(b->src + i, SHOWN, len) == 0 &&
		    (!b->src[i + len] || b->src[i + len] == '/'))
			return i + len;
	return 0;
}

int tawcroot_documents_bound(const struct tawcroot_bind *b)
{
	return shown_end(b) != 0;
}

/* The directory of links behind the bind, "<rootfs>FILES/[by-app/<app>]". */
static long files_directory(const struct tawcroot_bind *b, char *out, size_t cap,
			    size_t *pos)
{
	size_t end = shown_end(b);
	size_t root = end - (sizeof SHOWN - 1);
	if (!end || root + 1 > cap) return TAWC_ENAMETOOLONG;
	memcpy(out, b->src, root);
	out[root] = 0;
	*pos = root;
	long e = tawc_str_append(out, cap, pos, FILES);
	return e ? e : tawc_str_append(out, cap, pos, b->src + end);
}

/* Cut the first component off `path`. */
static char *next_component(char **path)
{
	char *start = *path;
	while (*start == '/') start++;
	char *p = start;
	while (*p && *p != '/') p++;
	if (*p) *p++ = 0;
	*path = p;
	return start;
}

static const char *base_name(const char *path)
{
	const char *base = path;
	for (; *path; path++) if (*path == '/') base = path + 1;
	return base;
}

/* Read a document's link. Returns its host path, or NULL. */
static char *read_link(int dirfd, const char *link, char *buf, size_t cap)
{
	long n = tawc_readlinkat(dirfd, link, buf, cap - 1);
	if (n < 5 || (size_t)n >= cap - 1) return 0;
	buf[n] = 0;
	return buf[2] == ':' && buf[3] == '/' ? buf + 3 : 0;
}

int tawcroot_documents_resolve(const struct tawcroot_bind *b, char *path,
			       size_t cap, int *read_only)
{
	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	char *link = scratch->buf[0], *rest = scratch->buf[1];
	size_t n = 0;
	*read_only = 1;
	if (tawc_str_copy(rest, TAWCROOT_PATH_SCRATCH_SIZE, path) < 0 ||
	    files_directory(b, link, TAWCROOT_PATH_SCRATCH_SIZE, &n))
		return 0;
	char *id = next_component(&rest);
	/* The whole tree, not one app's: by-app/<app>/<id>. */
	if (tawc_streq(id, "by-app") && !b->src[shown_end(b)]) {
		char *app = next_component(&rest);
		if (tawc_str_append(link, TAWCROOT_PATH_SCRATCH_SIZE, &n, "/by-app/") ||
		    tawc_str_append(link, TAWCROOT_PATH_SCRATCH_SIZE, &n, app))
			return 0;
		id = next_component(&rest);
	}
	char *name = next_component(&rest);
	if (!*id || !*name ||
	    tawc_str_append(link, TAWCROOT_PATH_SCRATCH_SIZE, &n, "/") ||
	    tawc_str_append(link, TAWCROOT_PATH_SCRATCH_SIZE, &n, id))
		return 0;
	char *target = scratch->buf[2];
	char *host = read_link(AT_FDCWD, link, target, TAWCROOT_PATH_SCRATCH_SIZE);
	if (!host) return 0;

	const char *base = base_name(host);
	n = tawc_strlen(host);
	if (!tawc_streq(name, base)) {
		if (target[1] != 'f') return 0;
		n = (size_t)(base - host);
		host[n] = 0;
		if (tawc_str_append(host, TAWCROOT_PATH_SCRATCH_SIZE - 3, &n, TEMPORARY) ||
		    tawc_str_append(host, TAWCROOT_PATH_SCRATCH_SIZE - 3, &n, name))
			return 0;
	}
	if (*rest &&
	    (tawc_str_append(host, TAWCROOT_PATH_SCRATCH_SIZE - 3, &n, "/") ||
	     tawc_str_append(host, TAWCROOT_PATH_SCRATCH_SIZE - 3, &n, rest)))
		return 0;
	if (n >= cap) return 0;
	/* The whole tree is for looking at: a clean-up of the directory it
	 * is mounted in must not reach the files. */
	*read_only = target[0] != 'w' || !b->src[shown_end(b)];
	memcpy(path, host, n + 1);
	return 1;
}

/* What a document calls host[0..n) below <id>/, or -ENOENT. */
static long name_in(const char *target, const char *file, const char *host,
		    size_t n, char *out, size_t cap, size_t *pos)
{
	const char *base = base_name(file);
	size_t len = tawc_strlen(file), dir = (size_t)(base - file);
	const size_t mark = sizeof TEMPORARY - 1;
	size_t from;
	if (n >= len && memcmp(host, file, len) == 0 &&
	    (n == len || (host[len] == '/' && target[1] == 'd')))
		from = dir;
	else if (target[1] == 'f' && n > dir + mark && memcmp(host, file, dir) == 0 &&
		 memcmp(host + dir, TEMPORARY, mark) == 0)
		from = dir + mark;
	else
		return TAWC_ENOENT;
	if (*pos + (n - from) + 1 > cap) return TAWC_ENAMETOOLONG;
	memcpy(out + *pos, host + from, n - from);
	*pos += n - from;
	out[*pos] = 0;
	return (long)*pos;
}

long tawcroot_documents_guest_abs(const char *host, size_t n, char *out, size_t cap)
{
	const struct tawcroot_bind *b = 0;
	for (size_t i = 0; i < tawcroot_n_binds && !b; i++)
		if (tawcroot_binds[i].active && shown_end(&tawcroot_binds[i]))
			b = &tawcroot_binds[i];
	if (!b) return TAWC_ENOENT;

	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	char *entries = scratch->buf[0], *target = scratch->buf[1];
	size_t pos = 0;
	long found = files_directory(b, target, TAWCROOT_PATH_SCRATCH_SIZE, &pos);
	if (found) return found;
	long dir = tawc_openat(AT_FDCWD, target, O_RDONLY | O_DIRECTORY | O_CLOEXEC, 0);
	if (dir < 0) return TAWC_ENOENT;
	found = TAWC_ENOENT;
	long got;
	while (found == TAWC_ENOENT &&
	       (got = tawc_getdents64((int)dir, entries, TAWCROOT_PATH_SCRATCH_SIZE)) > 0) {
		/* linux_dirent64: d_reclen u16 at +16, d_name at +19. */
		for (long at = 0; at + 19 < got && found == TAWC_ENOENT;) {
			unsigned short len;
			memcpy(&len, entries + at + 16, sizeof len);
			if (len < 20 || at + len > got) break;
			const char *id = entries + at + 19;
			at += len;
			const char *file = read_link((int)dir, id, target,
						     TAWCROOT_PATH_SCRATCH_SIZE);
			if (!file) continue;
			pos = 0;
			if (tawc_str_append(out, cap, &pos, "/") ||
			    tawc_str_append(out, cap, &pos, b->dst) ||
			    tawc_str_append(out, cap, &pos, "/") ||
			    tawc_str_append(out, cap, &pos, id) ||
			    tawc_str_append(out, cap, &pos, "/"))
				found = TAWC_ENAMETOOLONG;
			else
				found = name_in(target, file, host, n, out, cap, &pos);
		}
	}
	tawc_close((int)dir);
	return found;
}
