/* Manual symlink-aware path canonicalization.
 *
 * See `include/path_resolve.h` for the WHY and the HOW-TO-DROP block.
 *
 * Algorithm: walk the suffix component-by-component left-to-right. For
 * each non-leaf component (or all components in FOLLOW mode), ask the
 * oracle "is this prefix a symlink?" via readlink. If yes, splice the
 * target into the path, re-fold to collapse any `..`/`.` from the
 * target, and restart the walk from the beginning. If no, continue.
 * A `..` after a name the walk has not verified yet stays in the path
 * and is taken when the walk reaches it.
 *
 * Restarting after each splice is O(N²) in the path-length sense but
 * N is tiny (PATH_MAX = 4096 with usually <10 components), and the
 * well-known-symlink memo skips the typical hot-path libraries before
 * we ever get here. The hop counter caps the total symlink walks at
 * SYMLOOP_MAX, matching Linux's own bound.
 *
 * Freestanding: no libc, no allocation. The readlink target and splice
 * scratch buffers come from path_scratch.c so this resolver can run from
 * a SIGSYS handler on a tiny guest stack.
 */

#include <stddef.h>

#include "errno_neg.h"
#include "fakeown.h"
#include "io.h"
#include "linkstore.h"
#include "path.h"
#include "path_oracle.h"
#include "path_resolve.h"
#include "path_scratch.h"
#include "tawc_string.h"

/* Linux's SYMLOOP_MAX is 40. Match it so an in-rootfs chain of
 * symlinks fails identically to a no-tawcroot equivalent. */
#define TAWC_SYMLOOP_MAX 40

static size_t rstrlen(const char *s)
{
	const char *p = s;
	while (*p) p++;
	return (size_t)(p - s);
}

/* Splice a symlink target into `suf` at component [comp_start..comp_end).
 *
 * Output is written to `tmp` with a leading '/' so the caller can pass
 * it straight to `tawcroot_path_fold_absolute`. Two cases:
 *
 *   - Absolute target (target[0] == '/'): replaces the entire prefix
 *     up through comp_end. Path becomes "/<target><remainder>".
 *
 *   - Relative target: keeps the prefix up to comp_start, replaces the
 *     component, keeps the remainder. Path becomes
 *     "/<prefix>/<target><remainder>".
 *
 * Returns 0 on success, -ENAMETOOLONG on overflow.
 */
static long splice_target(const char *suf, size_t suf_len,
			  size_t comp_start, size_t comp_end,
			  const char *target, size_t target_len,
			  char *tmp, size_t tmp_cap)
{
	if (tmp_cap < 2) return TAWC_ENAMETOOLONG;

	size_t ti = 0;
	int    absolute = (target_len > 0 && target[0] == '/');

	tmp[ti++] = '/';

	if (!absolute) {
		/* Keep the prefix up to (but not including) the component
		 * being replaced. Strip any trailing '/' so we don't double
		 * up below. */
		size_t copy_len = comp_start;
		while (copy_len > 0 && suf[copy_len - 1] == '/') copy_len--;
		for (size_t k = 0; k < copy_len; k++) {
			if (ti >= tmp_cap - 1) return TAWC_ENAMETOOLONG;
			tmp[ti++] = suf[k];
		}
		if (ti > 1) {
			if (ti >= tmp_cap - 1) return TAWC_ENAMETOOLONG;
			tmp[ti++] = '/';
		}
	}

	/* Append target. For an absolute target, skip the leading '/'
	 * since the loop above already wrote one. */
	size_t target_off = absolute ? 1 : 0;
	while (target_off < target_len && target[target_off] == '/') target_off++;
	for (size_t k = target_off; k < target_len; k++) {
		if (ti >= tmp_cap - 1) return TAWC_ENAMETOOLONG;
		tmp[ti++] = target[k];
	}

	/* Append remainder of suf from comp_end. Insert a '/' separator
	 * if the remainder doesn't already start with one. */
	if (comp_end < suf_len) {
		if (suf[comp_end] != '/') {
			if (ti >= tmp_cap - 1) return TAWC_ENAMETOOLONG;
			tmp[ti++] = '/';
		}
		for (size_t k = comp_end; k < suf_len; k++) {
			if (ti >= tmp_cap - 1) return TAWC_ENAMETOOLONG;
			tmp[ti++] = suf[k];
		}
	}

	tmp[ti] = 0;
	return 0;
}

/* PRoot's --link2symlink stores a hard link as a symlink to
 * <rootfs host path>/.proot.l2s/.proot.l2s.<name>, an absolute HOST path.
 * Files installed under PRoot keep them (Flatpak repo objects and every
 * deployment checked out from them). Outside a sandbox the rootfs's
 * data/data/<pkg>/files/<rootfs> -> / alias resolves them; inside one
 * (bwrap pivots onto a tmpfs) nothing does. Rebase them onto
 * /.proot.l2s, which tawcroot_path_pin_l2s_bind keeps visible in every
 * view. Returns the new length. */
long tawcroot_proot_l2s_rebase(char *target, long n)
{
	static const char mark[] = "/.proot.l2s/.proot.l2s.";
	const size_t ml = sizeof mark - 1;
	if (target[0] != '/') return n;
	for (long i = 1; i + (long)ml < n; i++) {
		if (target[i] != '/') continue;
		size_t k = 0;
		while (k < ml && target[i + k] == mark[k]) k++;
		if (k < ml) continue;
		for (long j = i + (long)ml; j < n; j++)
			if (target[j] == '/') return n;
		long m = n - i;
		for (long j = 0; j < m; j++) target[j] = target[i + j];
		target[m] = 0;
		return m;
	}
	return n;
}

long tawcroot_path_resolve_symlinks(char *suf, size_t cap,
				    tawcroot_path_mode mode,
				    const struct tawcroot_path_oracle *oracle)
{
	return tawcroot_path_resolve_symlinks_tok(suf, cap, mode, oracle, 0);
}

static int is_dotdot(const char *s, size_t len)
{
	return len == 2 && s[0] == '.' && s[1] == '.';
}

static int has_dotdot(const char *s)
{
	while (*s) {
		while (*s == '/') s++;
		const char *e = s;
		while (*e && *e != '/') e++;
		if (is_dotdot(s, (size_t)(e - s))) return 1;
		s = e;
	}
	return 0;
}

/* Length of the longest component-boundary prefix `suf` shares with
 * `trusted` (both in folded form, no leading '/'). */
static size_t trusted_prefix(const char *suf, size_t suf_len,
			     const char *trusted, size_t tlen)
{
	if (!trusted || tlen == 0) return 0;
	size_t k = 0;
	while (k < suf_len && k < tlen && suf[k] == trusted[k]) k++;
	while (k > 0 &&
	       !((k == suf_len || suf[k] == '/') &&
		 (k == tlen || trusted[k] == '/')))
		k--;
	return k;
}

long tawcroot_path_resolve_symlinks_tok(char *suf, size_t cap,
					tawcroot_path_mode mode,
					const struct tawcroot_path_oracle *oracle,
					int *token_hit)
{
	return tawcroot_path_resolve_symlinks_trusted(suf, cap, mode, oracle,
						      token_hit, 0, 0);
}

long tawcroot_path_resolve_symlinks_trusted(char *suf, size_t cap,
					tawcroot_path_mode mode,
					const struct tawcroot_path_oracle *oracle,
					int *token_hit,
					const char *trusted,
					size_t trusted_len)
{
	if (!oracle || !oracle->readlink) return TAWC_EINVAL;
	TAWCROOT_PATH_SCRATCH_AUTO(scratch);

	/* The pass after the last allowed hop may still find nothing left to
	 * follow; only a symlink too many is ELOOP. */
	for (int hops = 0; hops <= TAWC_SYMLOOP_MAX; hops++) {
		size_t suf_len = rstrlen(suf);
		if (suf_len == 0) return 0;        /* root, nothing to resolve */

		size_t i = 0;
		int    walked_symlink = 0;
		/* Recomputed per pass: a splice may have replaced the
		 * prefix, and only what still matches stays trusted. */
		size_t trusted_end = trusted_prefix(suf, suf_len, trusted,
						    trusted_len);

		while (i < suf_len) {
			while (i < suf_len && suf[i] == '/') i++;
			if (i >= suf_len) break;

			size_t comp_start = i;
			while (i < suf_len && suf[i] != '/') i++;
			size_t comp_end = i;

			/* Everything before a `..` has been walked, so what
			 * it leaves is the real parent. "<dir>/." asks
			 * whether that is a directory at all. */
			if (is_dotdot(suf + comp_start, comp_end - comp_start)) {
				char *target = scratch->buf[0];
				suf[comp_start + 1] = 0;
				long n = comp_start == 0 ? TAWC_EINVAL
					: oracle->readlink(oracle->ctx, suf, target,
							   TAWCROOT_PATH_SCRATCH_SIZE);
				suf[comp_start + 1] = '.';
				if (n < 0 && n != TAWC_EINVAL) return n;
				size_t parent = comp_start;
				while (parent > 0 && suf[parent - 1] == '/') parent--;
				while (parent > 0 && suf[parent - 1] != '/') parent--;
				size_t rest = comp_end;
				while (suf[rest] == '/') rest++;
				size_t k = 0;
				do suf[parent + k] = suf[rest + k];
				while (suf[rest + k++]);
				suf_len = parent + k - 1;
				if (suf_len == parent)
					while (suf_len > 0 && suf[suf_len - 1] == '/')
						suf[--suf_len] = 0;
				trusted_end = 0;
				i = parent < suf_len ? parent : suf_len;
				continue;
			}

			int is_leaf = (comp_end >= suf_len);
			if (is_leaf && mode != TAWCROOT_PATH_FOLLOW) {
				/* NOFOLLOW / PARENT_*: don't readlink the leaf;
				 * caller's syscall takes the leaf as-is. */
				break;
			}

			/* Inside the kernel-resolved prefix: a real
			 * directory, nothing to splice. */
			if (comp_end <= trusted_end) continue;

			/* Probe: readlink suf[0..comp_end). Temporarily
			 * NUL-terminate at comp_end so we don't allocate. */
			char saved = suf[comp_end];
			suf[comp_end] = 0;

			char *target = scratch->buf[0];
			/* Pass full buffer (not cap-1) so we can detect
			 * truncation: when readlink returns the full cap,
			 * the kernel had more bytes to write but ran out
			 * of room. cap-1 form silently mistakes a truncated
			 * target for an exact-fit one. */
			long n = oracle->readlink(oracle->ctx, suf,
						  target,
						  TAWCROOT_PATH_SCRATCH_SIZE);

			suf[comp_end] = saved;

			if (n == TAWC_EINVAL) {
				/* Not a symlink. Walk into next component. */
				continue;
			}
			if (n == TAWC_ENOENT) {
				/* Component missing: stop with the resolved
				 * prefix; the downstream syscall produces the
				 * kernel-native error. */
				return has_dotdot(suf + comp_end) ? TAWC_ENOENT : 0;
			}
			if (n < 0) {
				/* Any other errno (-EACCES, -EIO, ...) is fatal:
				 * propagate so the caller's syscall returns it
				 * to the guest verbatim. Folding these into
				 * "not a symlink, continue" leaks a partially-
				 * translated path the kernel might serve under
				 * different rules than readlinkat used. */
				return n;
			}
			if ((size_t)n == TAWCROOT_PATH_SCRATCH_SIZE) {
				/* Saturation: target is at least sizeof(target)
				 * bytes, so we can neither NUL-terminate it nor
				 * be sure the bytes we have are the whole target.
				 * Refuse rather than silently use a truncated
				 * target the kernel won't agree with. */
				return TAWC_ENAMETOOLONG;
			}
			if (n == 0) {
				/* Zero-length symlink target. Linux refuses to
				 * create empty symlinks; if we see one, treat
				 * it like the kernel does for an empty-target
				 * dereference: -ENOENT. Splicing nothing into
				 * the path would silently delete the component,
				 * causing the syscall to land on the parent
				 * directory or the next sibling. (Review B9.) */
				return TAWC_ENOENT;
			}
			target[n] = 0;
			n = tawcroot_proot_l2s_rebase(target, n);

			/* Hardlink-emulation token: the target is an opaque
			 * literal, never a path. If the object is itself a
			 * symlink (hardlink-of-a-symlink), splice ITS target
			 * here and keep walking the guest view — a relative
			 * object target resolves against the NAME's parent
			 * directory, exactly like a real hardlinked symlink.
			 * Otherwise rewrite the walked prefix to the bare
			 * token (plus any trailing components — a mid-path
			 * token names a file used as a directory and must
			 * ENOTDIR downstream) and hand the re-basing to the
			 * orchestrator. */
			if (token_hit) {
				const char *tok;
				if (tawcroot_link_target_is_token(target,
								  &tok)) {
					char *st = scratch->buf[2];
					long sn = oracle->readlink_store
						? oracle->readlink_store(
							oracle->ctx, tok, st,
							TAWCROOT_PATH_SCRATCH_SIZE)
						: TAWC_EINVAL;
					if (sn > 0 &&
					    (size_t)sn <
					    TAWCROOT_PATH_SCRATCH_SIZE) {
						char *tmp = scratch->buf[1];
						long sr = splice_target(
							suf, suf_len,
							comp_start, comp_end,
							st, (size_t)sn, tmp,
							TAWCROOT_PATH_SCRATCH_SIZE);
						if (sr < 0) return sr;
						long fr2 = tawcroot_path_fold_for_walk(
							tmp, st[0] == '/' ? 0 : comp_start,
							suf, cap);
						if (fr2 < 0) return fr2;
						walked_symlink = 1;
						break;
					}
					char *tmp = scratch->buf[1];
					size_t pos = 0;
					long te = tawc_str_append(
						tmp,
						TAWCROOT_PATH_SCRATCH_SIZE,
						&pos, tok);
					if (!te && comp_end < suf_len)
						te = tawc_str_append(
							tmp,
							TAWCROOT_PATH_SCRATCH_SIZE,
							&pos, suf + comp_end);
					if (te) return te;
					int sys_tok = tawcroot_fakeown_rel_is_system(suf);
					long ce = tawc_str_copy(suf, cap, tmp);
					if (ce < 0) return ce;
					*token_hit = sys_tok ? 2 : 1;
					return 0;
				}
			}

			char *tmp = scratch->buf[1];
			long sr = splice_target(suf, suf_len,
						comp_start, comp_end,
						target, (size_t)n,
						tmp,
						TAWCROOT_PATH_SCRATCH_SIZE);
			if (sr < 0) return sr;

			long fr = tawcroot_path_fold_for_walk(
				tmp, target[0] == '/' ? 0 : comp_start, suf, cap);
			if (fr < 0) return fr;

			walked_symlink = 1;
			break;   /* restart the outer loop on the new suf */
		}

		if (!walked_symlink) return 0;
	}

	return TAWC_ELOOP;
}
