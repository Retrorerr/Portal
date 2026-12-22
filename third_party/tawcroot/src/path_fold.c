/* Lexical absolute-path canonicalizer.
 *
 * `tawcroot_path_fold_absolute` takes a guest-absolute path and produces
 * a rootfs-relative suffix with `..` clamped at root and `.` collapsed.
 * No symlink resolution, no syscalls — just a pure string fold.
 *
 * Lives in its own translation unit so unit tests (cleat orchestrator,
 * hosted glibc) can link this + `path_resolve.c` without dragging in
 * `path.c`'s raw-syscall-using code (memo / probe / bind table).
 *
 * Algorithm: scan components left-to-right and emit kept components
 * directly into `out`. A small stack records the output length before
 * each component was appended, so `..` pops by rewinding `out_len` to
 * the previous component start (clamping at root if empty). `.` is
 * dropped; ordinary components are appended with separators as needed.
 */

#include <stddef.h>
#include <stdint.h>

#include "errno_neg.h"
#include "path.h"

#define TAWC_PATH_MAX  4096
#define MAX_COMPONENTS 256

/* The components counted by `canon_depth` lie in the path's first `canon`
 * bytes, which the caller knows to be free of symlinks, so a `..` over them
 * is exact. Over any other name it is a guess (the name may be a symlink):
 * taken and reported by returning 1, or with `keep` left in the output. */
static long fold(const char *path, size_t canon, int keep, char *out,
		 size_t out_cap)
{
	if (out_cap == 0) return TAWC_ENAMETOOLONG;

	uint16_t starts[MAX_COMPONENTS];
	size_t depth = 0, canon_depth = 0;
	long   guessed = 0;

	const char *p = path;
	if (*p != '/') return TAWC_ENOENT;
	p++;                           /* skip leading '/' */

	size_t out_len = 0;
	const char *canon_end = p;
	while (canon-- > 0 && *canon_end) canon_end++;

	while (*p) {
		const char *q = p;
		while (*q && *q != '/') q++;
		size_t comp_len = (size_t)(q - p);

		if (comp_len == 0) {
			/* run of `/` — skip */
		} else if (comp_len == 1 && p[0] == '.') {
			/* skip */
		} else if (comp_len == 2 && p[0] == '.' && p[1] == '.' &&
			   (depth == canon_depth || !keep)) {
			if (depth > 0) {
				if (depth == canon_depth) canon_depth--;
				else guessed = 1;
				depth--;
				out_len = starts[depth];
			}
			/* else: clamp at root */
		} else {
			if (depth >= MAX_COMPONENTS)  return TAWC_ENAMETOOLONG;
			size_t need = out_len + (out_len ? 1 : 0) + comp_len + 1;
			if (need > out_cap || need > TAWC_PATH_MAX)
				return TAWC_ENAMETOOLONG;
			starts[depth] = (uint16_t)out_len;
			if (q <= canon_end && depth == canon_depth)
				canon_depth++;
			depth++;
			if (out_len)
				out[out_len++] = '/';
			for (size_t i = 0; i < comp_len; i++)
				out[out_len++] = p[i];
		}

		p = q;
		while (*p == '/') p++;
	}

	if (out_len >= out_cap) return TAWC_ENAMETOOLONG;
	out[out_len] = 0;
	return guessed;
}

long tawcroot_path_fold_absolute(const char *path, char *out, size_t out_cap)
{
	long r = fold(path, 0, 0, out, out_cap);
	return r < 0 ? r : 0;
}

long tawcroot_path_fold_from(const char *path, size_t canon, char *out,
			     size_t out_cap)
{
	return fold(path, canon, 0, out, out_cap);
}

long tawcroot_path_fold_for_walk(const char *path, size_t canon, char *out,
				 size_t out_cap)
{
	return fold(path, canon, 1, out, out_cap);
}
