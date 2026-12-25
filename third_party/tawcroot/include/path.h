/* Path translation.
 *
 * Current surface, intentionally narrow: a single translator that takes
 * a guest-absolute path and yields a (base_fd, suffix) pair we can use
 * with `*at` syscalls. Bind-mount lookup, `..`/symlink clamping, and
 * fd-relative resolution all hang off the same return shape — see
 * notes/tawcroot/path-translation.md "Path translation".
 *
 * No allocations. The caller passes a stack buffer for the suffix; we
 * write the (NUL-terminated) result into it. That keeps the API
 * handler-safe.
 */

#pragma once

#include <stddef.h>

/* The CURRENT-ROOT fd kept O_PATH | O_DIRECTORY by init. Initially
 * the rootfs the supervisor opened; replaced by `tawcroot_chroot` on a
 * successful guest `chroot(2)`. Reserved into the high-fd range so the
 * guest can't close it.
 *
 * Every other piece of state in this header (rootfs_host_path, binds[],
 * the well-known-symlink memo) is co-named "current root view" and
 * updates atomically (well, in straight-line order) when chroot swaps
 * the root. See notes/tawcroot/path-translation.md §"chroot emulation". */
extern int tawcroot_rootfs_fd;

/* True iff host[0..n) equals `prefix[0..pl)` or lies under it at a
 * component boundary. A prefix of "/" (the `-r /` rootfs, or a bind of
 * host /) covers every absolute path. pl == 0 never matches. */
static inline int tawcroot_host_path_under(const char *host, size_t n,
					   const char *prefix, size_t pl)
{
	if (pl == 0 || pl > n) return 0;
	for (size_t i = 0; i < pl; i++)
		if (host[i] != prefix[i]) return 0;
	return n == pl || host[pl] == '/' || prefix[pl - 1] == '/';
}

/* Result of translating a guest path:
 *   base_fd  — caller passes this as `dirfd` to *at syscalls
 *   suffix   — caller passes this as `pathname` (relative to base_fd).
 *              Empty string means "the directory referred to by base_fd
 *              itself" (use AT_EMPTY_PATH).
 * The translator writes `suffix` into the caller-provided buffer.
 *
 * Outcomes:
 *   - Path inside rootfs view  → base_fd = rootfs_fd, suffix = path[1..]
 *   - Path is "/" (the rootfs) → base_fd = rootfs_fd, suffix = ""
 *   - Path under a bind dst    → base_fd = bind src_fd, suffix relative
 *                                to the bind src
 *   - Otherwise: -errno (we deliberately don't escape outside the view).
 */
typedef struct {
	int   base_fd;
	long  err;       /* 0 on success, -errno otherwise */
	int   ro;        /* final route landed on a read-only bind (or an
	                  * RO root view). Informational for the few
	                  * fidelity consumers (statfs ST_RDONLY, linkat's
	                  * src EXDEV) — NEVER for enforcement, which
	                  * already happened inside the translator. */
	int   sys_owner; /* 1 → resolved guest path lies in a root-owned
	                  * system tree (`/`, `/usr`, `/etc`, etc.). */
} tawcroot_path_result;

/* Resolution mode — see notes/tawcroot/path-translation.md §"Translation rules" for the
 * full semantics. The mode parameterizes how the FINAL component of a
 * path is treated; parent components are always followed. The symlink
 * walker (path_resolve.c) varies leaf handling across modes; the
 * string-level fold treats all modes alike except for the
 * well-known-symlink memoizer, which avoids rewriting a path whose
 * SOLE component is a memoized symlink under NOFOLLOW/PARENT_*.
 *
 *  - FOLLOW         : default. open without O_NOFOLLOW, stat, access,
 *                     chmod, chdir, exec target. Resolve every
 *                     component including the final.
 *  - NOFOLLOW       : lstat, readlink, openat(O_NOFOLLOW),
 *                     fstatat(...,AT_SYMLINK_NOFOLLOW), fchownat(...,
 *                     AT_SYMLINK_NOFOLLOW). Resolve parents only;
 *                     pass the final component through literally.
 *  - PARENT_CREATE  : mkdir, mknod, symlink dst, openat(O_CREAT) for
 *                     a non-existent leaf. Resolve parents; the leaf
 *                     may not exist and must not be followed.
 *  - PARENT_REMOVE  : unlink, rmdir, rename dst. Resolve parents;
 *                     preserve leaf-op kernel semantics (unlink
 *                     removes the symlink itself, etc.).
 */
typedef enum {
	TAWCROOT_PATH_FOLLOW         = 0,
	TAWCROOT_PATH_NOFOLLOW       = 1,
	TAWCROOT_PATH_PARENT_CREATE  = 2,
	TAWCROOT_PATH_PARENT_REMOVE  = 3,
} tawcroot_path_mode;

/* Caller-declared access intent, enforced against read-only binds at
 * the single point in tawcroot_path_translate_with_ctx (after the
 * final bind route is known). Deliberately zero-defaulting to WRITE:
 * a forgotten/zero-initialized intent in future code degrades to a
 * visible -EROFS on RO binds — a testable functional break — never a
 * silent write-through. The two mutating modes (PARENT_CREATE /
 * PARENT_REMOVE) force write intent inside the translator regardless
 * of the declaration, so create/remove/rename syscalls are covered
 * even by a mislabeled call site. */
typedef enum {
	TAWCROOT_PATH_INTENT_WRITE  = 0,  /* mutates; leaf must exist */
	TAWCROOT_PATH_INTENT_READ   = 1,  /* observes only */
	TAWCROOT_PATH_INTENT_CREATE = 2,  /* mutates; may materialize the
	                                   * leaf (openat O_CREAT). Same
	                                   * refusal as WRITE; exempt from
	                                   * the missing-target ENOENT
	                                   * fidelity in translate_local —
	                                   * the kernel EROFSes a create
	                                   * before the leaf lookup. */
} tawcroot_path_intent;

/* Translate a guest path. `out_suffix` must point to a buffer of at
 * least `out_cap` bytes (PATH_MAX is sane). On success, the suffix is
 * NUL-terminated; on failure, contents are unspecified.
 *
 * Absolute paths are clamped to the rootfs view: leading `/` is
 * stripped, internal `..` components are reduced, and a `..` that
 * would escape the rootfs gets clamped at the root (proot-compatible:
 * `/foo/../../etc` becomes `etc`).
 *
 * Relative paths (no leading `/`) reverse-translate through the
 * kernel cwd, then re-run the absolute translator on the joined path.
 *
 * `mode` controls final-component handling — see `tawcroot_path_mode`.
 * `intent` declares read vs write access for the RO-bind check (see
 * `tawcroot_path_intent`); a write route into an RO bind is -EROFS. */
tawcroot_path_result tawcroot_path_translate(const char *guest_path,
					     char *out_suffix, size_t out_cap,
					     tawcroot_path_mode mode,
					     tawcroot_path_intent intent);

/* As tawcroot_path_translate, where guest_path[0..trusted_len) is a
 * guest-absolute directory the kernel resolved (from
 * tawcroot_fd_to_guest_abs_canon with *canonical set): the resolver
 * does not re-probe it for symlinks. */
tawcroot_path_result tawcroot_path_translate_trusted(const char *guest_path,
		size_t trusted_len, char *out_suffix, size_t out_cap,
		tawcroot_path_mode mode, tawcroot_path_intent intent);

/* Configure paths to the host root and to the in-rootfs `/proc` mirror
 * for reverse-translation. Set at init from main.c / rootfs_smoke.c. */
extern char tawcroot_rootfs_host_path[4096];
extern size_t tawcroot_rootfs_host_path_len;

/* Bind-mount table. One entry per `-b src:dst` on the command line.
 * Resolution: after the absolute path is folded, longest-prefix-match
 * against the bind dst paths; on match, base_fd = bind.src_fd and the
 * suffix is the bytes after bind.dst.
 *
 * Fixed size — no malloc reachable from the handler. The exec-state
 * transport uses this same limit, including nested runtime views. */
#define TAWCROOT_MAX_BINDS 256

struct tawcroot_bind {
	int    src_fd;               /* O_PATH directory anchor */
	char   leaf[256];            /* empty for directories; otherwise src_fd
	                              * is the parent of this file/socket */
	int    read_only;            /* 1 → write-intent translations into
	                              * this bind refuse with -EROFS (checked
	                              * centrally in path_orchestrate.c).
	                              * Survives chroot re-anchoring (structs
	                              * are edited in place). */
	int    pinned;               /* 1 → the link store's view (see
	                              * tawcroot_path_pin_store_bind): fixed
	                              * at /.tawcroot-link, untouched by
	                              * chroot, pivot_root, mount, umount.   */
	int    active;               /* 0 → ignored by every iterator; the
	                              * bind has been re-anchored out of the
	                              * current root view by chroot. The
	                              * src_fd stays reserved (un-closeable
	                              * by guest) but routes nothing.         */
	size_t dst_len;              /* length of `dst`, excluding NUL        */
	char   dst[256];             /* current-root-relative dst (NO leading
	                              * '/'). Re-anchored on chroot.          */
	size_t src_len;              /* length of `src`, excluding NUL. 0 ⇒
	                              * src not populated (test fixtures);
	                              * dirfd_to_guest_abs skips such binds.  */
	char   src[256];             /* canonicalized host src path (kernel
	                              * view via /proc/self/fd of src_fd at
	                              * add-bind time) — used by
	                              * dirfd_to_guest_abs for reverse-
	                              * translating bind-src dirfds, and
	                              * ferried through to --exec-child so
	                              * the new tawcroot can re-open it.
	                              * Stable across chroot — host fs doesn't
	                              * move.                                 */
	/* A directory borrowed from another process's open fd can be usable
	 * even when its canonical pathname cannot be reopened (Android storage
	 * mount namespaces). Keep the canonical src for reverse translation,
	 * but retain the peer fd path across exec. Never retain /proc/self/fd:
	 * a child may legitimately close those before its next exec. */
	char   exec_src[64];
	/* 1 → src_fd is this entry's own reserved, exec-inheritable
	 * (non-CLOEXEC) anchor: --exec-child adopts it by number instead
	 * of re-opening src (exec_state v15). 0 for the shared pseudo
	 * root and for a bind retired before an exec (its fd is then
	 * CLOEXEC, so it never reaches the next image). */
	int    inherit;
};

extern struct tawcroot_bind tawcroot_binds[TAWCROOT_MAX_BINDS];
extern size_t               tawcroot_n_binds;

/* Read-only bit for the CURRENT root view itself. 0 at init (the
 * rootfs is always writable); set by the chroot handler when the guest
 * chroots INTO an RO bind dst — after that swap the whole root view IS
 * the bind src, but routing goes through tawcroot_rootfs_fd rather
 * than the bind table, so the flag must live beside the other
 * current-root-view globals. Ferried through exec_state (root_ro)
 * because a guest can exec after chrooting. */
extern int tawcroot_root_ro;

/* Add a bind. `dst` is normalized through the lexical fold (leading
 * '/' optional; trailing '/', '//' runs, and '.'/'..' components are
 * collapsed) so it matches folded suffixes at lookup time. Returns 0
 * on success, -errno on failure (no slot left, src open failed, dst
 * too long or empty after folding). Must be called BEFORE the seccomp
 * filter is installed; the call opens the src dir via raw `openat`.
 * The new bind is added with `active = 1`. Non-zero `read_only` marks
 * the bind RO (write-intent translations into it are -EROFS). */
/* As tawcroot_path_add_bind, for a source string that is already the
 * kernel's canonical path of a directory (kind 1) or a file (kind 2) —
 * a parent's bind table across exec: skips re-reading the /proc link
 * and, for a file, opening the file itself. Kind 0 is add_bind. */
long tawcroot_path_add_bind_known(const char *src_host, const char *dst_guest,
				  int read_only, int kind);
long tawcroot_path_add_bind(const char *src_host, const char *dst_guest,
                            int read_only);
/* As add_bind_known, adopting `fd` — the previous image's inherited
 * anchor of the same canonical source — instead of opening the source.
 * Falls back to add_bind_known when `fd` is not an open, inheritable
 * descriptor in the reserved zone. */
long tawcroot_path_adopt_bind(const char *src_host, const char *dst_guest,
			      int read_only, int kind, int fd);
/* Before an exec: retired (inactive) binds that own an inheritable
 * anchor no active bind shares get FD_CLOEXEC, so only the binds the
 * exec state lists cross into the new image. Once per bind. */
void tawcroot_path_retire_inactive_bind_fds(void);

/* Pseudo-object fd-bind anchor: the reserved, non-CLOEXEC O_PATH fd of
 * the KERNEL root backing /proc/self/fd/N file binds. ensure() opens
 * it lazily (returns the reserved fd or -errno); get() returns it for
 * exec_state packing (-1 = absent); adopt() installs the number the
 * previous image stashed in exec_state and re-records it reserved.
 * adopt() is a no-op when the anchor already exists. */
long tawcroot_pseudo_root_ensure(void);
int  tawcroot_pseudo_root_get(void);
void tawcroot_pseudo_root_adopt(int fd);

/* O_PATH fd to a translated (base_fd, suffix); see path.c. */
long tawcroot_path_open_opath(int base_fd, const char *suffix, int flags);

/* mount(2) emulation, process-local: no kernel mount or namespace is
 * created. bind_guest binds a guest source (recursive: its submounts
 * too); bind_host a host path (procfs, tmpfs dirs). A new mount covers
 * the binds at or below its target. bind_set_ro is a bind remount
 * (recursive: mount_setattr's AT_RECURSIVE, the binds below too);
 * unmount deactivates the bind at `dst` (no leading '/'), detach also
 * those below. bind_unlink_guard moves an unlinked bind source aside
 * (1 = done; the caller skips its unlink). */
long tawcroot_path_bind_guest(const char *source, const char *target,
			      int recursive);
long tawcroot_path_bind_host(const char *src_host, const char *target,
			     int read_only);
long tawcroot_path_bind_set_ro(const char *target, int read_only,
			       int recursive);
void tawcroot_path_unmount(const char *dst, int detach);
int  tawcroot_path_bind_unlink_guard(int dirfd, const char *name);

/* Re-anchor every bind in `binds[0..n_binds]` for a chroot to
 * `new_root_host`.
 *
 * For each currently-active bind, compute its host path as
 * `<cur_root_host>/<dst>`. After the chroot:
 *   - host path equals `new_root_host` (component-boundary check)
 *     — the bind WAS the new root. Mark inactive (the rootfs_fd
 *     swap covers the path; the bind is now redundant).
 *   - host path starts with `new_root_host + "/"` — strip the
 *     prefix; remainder is the new dst. Stays active.
 *   - otherwise — bind sits outside the new view. Mark inactive.
 *
 * Pure on bind state — no syscalls, no globals. Caller passes the
 * array (production hands `tawcroot_binds`, tests build their own).
 *
 * `cur_root_host` and `new_root_host` are NUL-terminated absolute
 * paths. Returns 0 on success, -ENAMETOOLONG if any surviving bind's
 * stripped dst would overflow the dst buffer (in which case that
 * bind is marked inactive too — other binds keep being processed,
 * one bad bind doesn't fail the whole call; the return value just
 * surfaces the worst case for caller-side visibility). */
long tawcroot_path_binds_reanchor(struct tawcroot_bind *binds, size_t n_binds,
                                  const char *cur_root_host, size_t cur_root_host_len,
                                  const char *new_root_host, size_t new_root_host_len);

/* Initialize the well-known-symlink memoization cache. Reads symlinks
 * for `lib`, `lib64`, `bin`, `sbin`, `var/run`, etc. from the rootfs
 * and stores their targets in a small fixed-size table. After this
 * runs, path translation will rewrite a guest path whose first
 * component matches a memoized symlink to the target form before
 * resolving against the rootfs fd.
 *
 * No-op for prefixes that aren't symlinks. Call after rootfs_fd is
 * set up and before the seccomp filter is installed. */
void tawcroot_path_memoize_well_known(void);

/* Lexical absolute-path canonicalizer (no symlink resolution; just `.`
 * and `..` folding with root-clamp). Input must start with '/' and be
 * NUL-terminated; output is rootfs-relative (no leading '/') in the
 * caller-supplied buffer. Returns 0 on success, -errno on failure
 * (-ENAMETOOLONG on overflow, -ENOENT on caller misuse). Public so
 * `path_resolve.c` can re-fold after splicing a symlink target. */
long tawcroot_path_fold_absolute(const char *path, char *out, size_t out_cap);

/* The same fold, told that the path's first `canon` bytes (after the leading
 * '/') hold no symlink. Returns 1 when a `..` stepped back over a name beyond
 * them, where the lexical answer is wrong if that name is a symlink. */
long tawcroot_path_fold_from(const char *path, size_t canon, char *out,
			     size_t out_cap);

/* The same fold, but a `..` after a name beyond `canon` stays in the output
 * for tawcroot_path_resolve_symlinks* to take from the real directory. */
long tawcroot_path_fold_for_walk(const char *path, size_t canon, char *out,
				 size_t out_cap);

/* Read the canonical kernel-side host path of `fd` via /proc/self/fd/<fd>.
 * Writes a NUL-terminated string into `out`, strips trailing slashes
 * (matches the supervisor's invariant), and returns the length on
 * success. -EINVAL if the readlink yields an empty / non-absolute
 * result (typically /proc not mounted), -ENAMETOOLONG if `out_cap` is
 * too small. Used at chroot, fd-relative path-translation, and rootfs
 * init. */
long tawcroot_proc_fd_to_host_path(int fd, char *out, size_t out_cap);

/* Reverse-translate an fd visible to the guest into a guest-absolute path.
 * The fd may point into the rootfs or an active bind source. Output starts
 * with "/" and is NUL-terminated. */
long tawcroot_fd_to_guest_abs(int fd, char *out, size_t out_cap);
/* Same; *canonical is set when the answer is the kernel's own
 * resolution of the fd (its /proc link), not a remembered name, so
 * tawcroot_path_translate_trusted may skip re-probing it. */
long tawcroot_fd_to_guest_abs_canon(int fd, char *out, size_t out_cap,
				    int *canonical);
/* Same, for a caller that already read the fd's host path (its
 * /proc/self/fd link, as tawcroot_proc_fd_to_host_path returns it):
 * saves the second readlink. */
long tawcroot_fd_to_guest_abs_host(int fd, const char *host, size_t n,
				   char *out, size_t out_cap);
/* Remember the guest name `fd` was opened by (see path.c). `dir_fallback`
 * marks an O_PATH fd handed out for a read-only open of a directory the
 * host lets us search but not list (syscalls_fs.c handle_openat). */
void tawcroot_fd_name_note(int fd, const char *guest_abs, int dir_fallback);
/* Describe a /dev node whose stat Android refuses (syscalls_fs.c). 0 when
 * `path` under `fd` ("" for `fd` itself) isn't one. */
struct stat;
int tawcroot_stat_denied_device(int fd, const char *path, int flags,
				struct stat *st);
/* Whether `fd` is still such a stand-in (same inode as when noted). */
int tawcroot_fd_is_dir_fallback(int fd);
/* Open a listing of the bind children beneath the unreadable guest
 * directory `guest_abs` (folded, absolute) in place of the directory
 * itself (see path.c). -ENOENT when there is none to show. */
long tawcroot_bind_listing_open(const char *guest_abs, int flags);
/* That name, while it still holds for `fd`; 0 if none. */
long tawcroot_fd_name_lookup(int fd, char *out, size_t out_cap);

/* Resolve a guest name without exposing a hardlink's store object. */
long tawcroot_path_guest_name(const char *path, char *out, size_t out_cap);
/* Keep the selected guest route; reverse host lookup is ambiguous with aliases. */
long tawcroot_path_route_to_guest(int base_fd, const char *suffix,
                                char *out, size_t out_cap);

/* Reverse-translate a host path `host[0..n)` into a guest-absolute path
 * by longest-prefix match against the rootfs host path and the active
 * bind srcs. Output starts with "/" and is NUL-terminated; returns the
 * written length, -ENOENT when the host path is outside the view,
 * -ENAMETOOLONG on overflow. Shared by fd reverse-translation (dirfds),
 * getcwd, and relative-path cwd resolution so all three agree on what
 * "inside the view" means — getcwd previously matched only the rootfs
 * prefix, so a chdir into a bind dst broke every relative path. */
/* Bind the hardlink store's link objects read-only at /.tawcroot-link
 * (once; an inherited bind is re-pinned). An fd on an emulated
 * hardlink names its link object, and /proc/self/fd/<n> must read back
 * as a guest path every view can open (bubblewrap realpaths it, then
 * reopens it from its pivoted root). */
void tawcroot_path_pin_store_bind(void);
void tawcroot_path_pin_l2s_bind(void);
/* Rebase a PRoot link2symlink target (absolute host path) onto
 * /.proot.l2s in place; returns the new length. */
long tawcroot_proot_l2s_rebase(char *target, long n);

long tawcroot_host_path_to_guest_abs(const char *host, size_t n,
				     char *out, size_t out_cap);

/* True iff the HOST path `host[0..n)` lies (by longest-prefix match
 * against the rootfs host path and active bind srcs) in a read-only
 * part of the view: an RO bind src, or the rootfs itself while
 * tawcroot_root_ro is set. Nested RW-under-RO wins by longest prefix,
 * same as translation. Outside-view paths are 0 (not ours to police).
 * Stateless ground truth for the fd-based metadata residue (stage 2):
 * callers feed it the /proc/self/fd readlink of the fd in question —
 * no taint table, nothing to propagate, works for inherited and
 * SCM_RIGHTS-passed fds. */
int tawcroot_host_path_in_ro_bind(const char *host, size_t n);

/* Fast gate for the stage-2 RO checks: any RO surface in the current
 * view at all (an RO bind, or tawcroot_root_ro)? Lets the per-call
 * kernel probes be skipped for the all-RW configuration. */
int tawcroot_view_has_ro(void);

/* Reverse-translate the kernel cwd into a guest-absolute path.
 * Returns the written length, -ENOENT when the cwd is outside the
 * view. Shared by the getcwd handler and relative-path translation. */
long tawcroot_cwd_to_guest_abs(char *out, size_t out_cap);

/* Open a guest path read-only through the current root view (host-fs
 * fallback when no rootfs is configured). Returns an O_RDONLY|O_CLOEXEC
 * fd or -errno; -EISDIR when the path names the rootfs/bind dir itself. */
long tawcroot_open_in_view(const char *guest_path);

/* `/proc/self/exe` synthesis (phase 2e).
 *
 * After manual-load the kernel's view of /proc/self/exe is the
 * libtawcroot binary, not the path the guest asked us to exec.
 * Programs that resolve $ORIGIN, parse argv[0] sanity-checking against
 * /proc/self/exe, or symlink-resolve to find their installed prefix
 * (Firefox, glibc dlopen) need the guest-visible path back. We stash
 * it here at production init and the readlinkat handler returns it
 * when the guest queries /proc/self/exe or /proc/<our-pid>/exe.
 *
 * Set BEFORE the seccomp filter is installed (or before the loader
 * jumps); read from the SIGSYS handler. The buffer is fixed-size and
 * immutable post-init — handler-safe per notes/tawcroot/sigsys-handler.md
 * "Threading and `vfork` invariants". */
extern char   tawcroot_guest_exe_path[4096];
extern size_t tawcroot_guest_exe_path_len;

/* Set the guest exe path. Called by production main / loader after
 * the guest's requested binary path is known. Truncates silently if
 * the path is longer than the buffer. */
void tawcroot_set_guest_exe_path(const char *path);

/* Host-side view of /proc/self/exe at production init: the absolute
 * filesystem path of `libtawcroot.so` itself (the loader binary).
 * Stashed once so the readlink handlers can substitute the guest exe
 * path whenever a query routes through `/proc/self/fd/<n>` and lands
 * on the loader's own host path — the bypass that breaks Firefox's
 * XPCOM lookup via glibc `realpath("/proc/self/exe")`. Empty if the
 * init readlink failed; in that case the substitution is skipped and
 * callers see the raw host path (the pre-fix behaviour). */
extern char   tawcroot_self_host_path[4096];
extern size_t tawcroot_self_host_path_len;

/* Read /proc/self/exe and stash it in `tawcroot_self_host_path`.
 * Called from `tawcroot_main` (production entry, after
 * `prod_rootfs_init` and before `tawcroot_loader_exec`) and from
 * `tawcroot_loader_exec_child` (post-execveat re-init, since execve
 * clears our globals and the fresh incarnation needs the path
 * re-stashed). Idempotent. */
void tawcroot_init_self_host_path(void);
