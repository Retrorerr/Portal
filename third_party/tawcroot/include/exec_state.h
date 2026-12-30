/* exec_state — the binary blob the SIGSYS handler writes to a memfd
 * before re-execing tawcroot, and that --exec-child reads back to
 * resume the guest's `execve(2)` in the new tawcroot incarnation.
 *
 * =======================================================================
 *  WHY THIS EXISTS
 * =======================================================================
 *
 * `execve(2)` resets every signal handler to SIG_DFL on success — see
 * `man 2 execve`. Our SIGSYS handler does not survive a kernel exec.
 * If we let the guest's `execve` go through, the kernel-installed
 * seccomp filter is inherited (filters do persist) but our handler
 * is gone, so the guest's first path-bearing syscall delivers SIGSYS
 * with disposition SIG_DFL → the kernel kills the guest with code 31.
 *
 * Instead the handler intercepts `execve`, validates the binary,
 * writes its own state (guest path, argv, envp) into a non-CLOEXEC
 * memfd, then re-execs tawcroot itself with `--exec-child <fd>`.
 * The new tawcroot reads the memfd, reinstalls the SIGSYS handler
 * (the seccomp filter is already inherited), and uses the manual
 * loader to map the guest binary + jump into it. From the guest's
 * perspective this is indistinguishable from a normal execve.
 *
 * =======================================================================
 *  FORMAT v1
 * =======================================================================
 *
 *   struct tawcroot_exec_state_header {
 *       uint32_t magic;        // TAWCROOT_EXEC_STATE_MAGIC
 *       uint32_t version;      // 1
 *       uint32_t string_bytes; // total bytes following header
 *       uint32_t path_off;     // offset of guest path within strings
 *       uint32_t argc;
 *       uint32_t envc;
 *       uint32_t vec_off;      // (v13) offset vector, see below
 *       ...
 *   };
 *
 * Strings follow the header back-to-back, NUL-terminated. Since v13 the
 * argv and envp string offsets (bytes from the start of the strings
 * area, argv first) form a uint32 vector at vec_off, 4-aligned after
 * the strings, so the entry count is not baked into the header.
 * path_off is a strings offset too. Reader can mmap the whole state as
 * a single region and use the offsets directly to point at
 * NUL-terminated C strings.
 *
 * The reader fills caller-provided argv_buf[] / envp_buf[] arrays of
 * (argc + 1) / (envc + 1) `const char *` (with the trailing NULL);
 * tawcroot_exec_state_counts() reports argc/envc so the caller can
 * size them.
 *
 * Endianness: same-machine fd handoff, so host endianness throughout.
 * No portability concerns — the writer and reader are the same binary
 * (re-exec'd self).
 *
 * =======================================================================
 */

#pragma once

#include <stddef.h>
#include <stdint.h>

#include "identity.h"
#include "namespace.h"
#include "path.h"

#ifdef __cplusplus
extern "C" {
#endif

#define TAWCROOT_EXEC_STATE_MAGIC   0x4358454Cu  /* 'LEXC' = "Loader EXeC" */
/* Version 3: adds the /dev/shm name table (n_shm + shm_name_off[] +
 * shm_fd[]) so the in-handler memfd-backed `/dev/shm` survives the
 * --exec-child dance. The internal memfds are non-CLOEXEC and survive
 * the execveat; we ferry their (name, fd_int) pairs through here so
 * the new tawcroot incarnation can re-register them. v2 readers don't
 * exist outside the tree — both ends are the same binary — so we
 * don't maintain back-compat.
 * Version 4: adds the virtual identity snapshot (has_identity +
 * identity) so a guest that dropped privileges keeps its tracked
 * uid/gid across execve.
 * Version 5: adds the hardlink-emulation store path (store_host_off,
 * linkstore.h). Ferried explicitly — NOT re-derived from rootfs_host,
 * which after a guest chroot is the chrooted root, not the store's
 * sibling.
 * Version 6: adds per-bind read-only flags (bind_ro[]) and the
 * root-view RO bit (root_ro, set when the guest chrooted into an RO
 * bind dst) so RO enforcement survives a guest execve.
 * Version 7: adds the proctitle string (proctitle_off) — the space-
 * joined guest cmdline (plus slack for shebang expansion) that commit()
 * passes as argv[0] of the execveat-into-self, sizing the new process's
 * kernel arg region so the loader can later overwrite it in place with
 * the real NUL-joined argv (see proctitle.h). Without it every guest
 * process's /proc/<pid>/cmdline reads "tawcroot --exec-child <fd>" and
 * pgrep/pkill/ps can't identify anything by name. */
/* v8: namespace startup metadata, independent of guest environment. */
/* v9: pinned executable descriptor survives the internal re-exec. */
/* v10: transport the complete runtime bind table instead of truncating at 16. */
/* v12: 256 binds (a Flatpak sandbox mounts ~80 over the session's). */
/* v13: argv/envp offsets move out of fixed header arrays into a vector
 * after the strings (vec_off), so entry counts are bounded by the
 * kernel's byte budget instead of 4096 args / 1024 env strings. */
/* v14: bind_ro[] bytes carry the source kind too (TAWCROOT_BIND_FLAG_*),
 * so the child re-adds a bind from its parent's canonical source
 * without re-reading the source's /proc link or retrying a file as a
 * directory. */
/* v15: bind_fd_plus_one[] — a bind's reserved anchor descriptor is
 * exec-inheritable (path.c), so the child adopts it by number instead
 * of re-opening every bind source on every guest exec (an openat, a
 * dup into the reserved zone and a close per bind: ~150 syscalls per
 * exec in a desktop session's ~50 binds). 0 = re-open by path. */
/* v17: title_bytes replaces v7's proctitle string. Only its length ever
 * mattered, and reading the string back at commit left a mapping in the
 * parent of every posix_spawn child. */
/* v18: the fast-core page (lane.h), the mask to give back when the parent
 * image kept this program on a fast core for the exec, and whether the
 * program is part of work in parallel. */
/* v19: whether the program left the session's root (namespace.h). */
#define TAWCROOT_EXEC_STATE_VERSION 19

/* bind_ro[] byte layout (exec state and supervisor args). */
#define TAWCROOT_BIND_FLAG_RO        0x1
/* The source string is the parent's canonical directory / file path
 * (the kernel's own resolution, not a borrowed /proc fd). */
#define TAWCROOT_BIND_FLAG_CANON_DIR  0x2
#define TAWCROOT_BIND_FLAG_CANON_FILE 0x4
/* Linux bounds execve by bytes, not entries: strings plus one pointer
 * each against min(RLIMIT_STACK / 4, 6 MiB). An entry costs at least
 * 9 bytes (an empty string's NUL + its pointer), so no execve the
 * kernel accepts has more entries than this. Glob expansions (`cp
 * *.jpg dst/` over thousands of files), linker and `ar` invocations
 * and xargs batches sized from ARG_MAX all rely on it. */
#define TAWCROOT_EXEC_MAX_ENTRIES   ((6 * 1024 * 1024) / 9)
#define TAWCROOT_EXEC_STATE_MAX_ARGS TAWCROOT_EXEC_MAX_ENTRIES
#define TAWCROOT_EXEC_STATE_MAX_ENV  TAWCROOT_EXEC_MAX_ENTRIES
#define TAWCROOT_EXEC_STATE_MAX_BINDS TAWCROOT_MAX_BINDS
#define TAWCROOT_EXEC_STATE_MAX_SHM   64

typedef struct {
	uint32_t magic;
	uint32_t version;
	uint32_t string_bytes;
	uint32_t path_off;
	uint32_t argc;
	uint32_t envc;
	/* v13: byte offset from the buffer start of a uint32 vector of
	 * argc + envc string offsets (argv first), 4-aligned, after the
	 * strings. */
	uint32_t vec_off;
	/* Phase 2g: tawcroot per-process state to re-establish in
	 * --exec-child. A 0 offset means "absent" (no rootfs view active /
	 * no guest_exe stash). Bind specs are paired src/dst pointers
	 * indexed by [0..n_binds). When n_binds == 0, the bind arrays are
	 * meaningless. */
	uint32_t rootfs_host_off;
	uint32_t guest_exe_off;
	uint32_t store_host_off;   /* hardlink-emulation store; 0 = absent */
	uint32_t n_binds;
	uint32_t bind_src_off[TAWCROOT_EXEC_STATE_MAX_BINDS];
	uint32_t bind_dst_off[TAWCROOT_EXEC_STATE_MAX_BINDS];
	/* v6: per-bind read-only flags (parallel to bind_*_off) and the
	 * root-view RO bit (path.h tawcroot_root_ro). */
	uint8_t  bind_ro[TAWCROOT_EXEC_STATE_MAX_BINDS];
	uint32_t root_ro;
	/* v15: the parent's inherited anchor fd + 1 per bind; 0 = absent. */
	uint32_t bind_fd_plus_one[TAWCROOT_EXEC_STATE_MAX_BINDS];
	/* /dev/shm name table. fd numbers are inherited verbatim because
	 * the internal memfds are non-CLOEXEC and survive execveat. */
	uint32_t n_shm;
	uint32_t shm_name_off[TAWCROOT_EXEC_STATE_MAX_SHM];
	uint32_t shm_fd[TAWCROOT_EXEC_STATE_MAX_SHM];
	/* Virtual identity snapshot (identity.c). Fixed-size value, not
	 * strings — embedded directly. has_identity == 0 means "absent"
	 * (restore keeps the register-time root defaults). */
	uint32_t      has_identity;
	tawc_identity identity;
	struct tawc_namespace namespaces;
	/* v17: bytes commit() reserves in the new process's arg region
	 * (see version note). Must stay right before
	 * executable_fd_plus_one and lane_mask: commit() reads them at
	 * once, so no padding may come between them. */
	_Alignas(8) uint32_t title_bytes;
	/* v9: pinned executable fd + 1; zero means open by path. */
	uint32_t executable_fd_plus_one;
	/* v18: affinity mask to restore; zero means none was changed. */
	uint64_t lane_mask;
	uint32_t lane_fd_plus_one;
	uint32_t lane_parallel;
	/* v11: pseudo-fd-bind anchor — the O_PATH fd of the KERNEL root
	 * backing /proc/self/fd/N file binds (path.c). The fd itself is
	 * non-CLOEXEC and inherited verbatim through the execveat, same
	 * contract as the shm fds; the number travels here because the
	 * child's fresh image cannot re-derive it (the seccomp filter is
	 * already active, and an anchored open would be translated).
	 * fd+1; zero = absent. */
	uint32_t kern_root_fd_plus_one;
} tawcroot_exec_state_header;

/* Where the offset vector starts for a given string-pool size. */
static inline size_t tawcroot_exec_state_vec_off(size_t string_bytes)
{ return (sizeof(tawcroot_exec_state_header) + string_bytes + 3u) & ~(size_t)3u; }

/* Total memfd bytes: header + strings + offset vector. */
static inline size_t tawcroot_exec_state_total_bytes(size_t string_bytes,
						     size_t n_entries)
{ return tawcroot_exec_state_vec_off(string_bytes) + n_entries * sizeof(uint32_t); }

/* The validated argv+envp offset vector of a mapped state, or NULL when
 * `size` cannot hold it. Strings are NOT checked here. */
static inline const uint32_t *tawcroot_exec_state_vec(
	const tawcroot_exec_state_header *h, size_t size)
{
	size_t n = (size_t)h->argc + (size_t)h->envc;
	if (h->vec_off & 3u) return (const uint32_t *)0;
	if ((size_t)h->vec_off < sizeof *h + (size_t)h->string_bytes)
		return (const uint32_t *)0;
	if ((size_t)h->vec_off > size ||
	    n > (size - (size_t)h->vec_off) / sizeof(uint32_t))
		return (const uint32_t *)0;
	return (const uint32_t *)((const char *)h + h->vec_off);
}

/* Result of unpacking. Strings live in an opaque buffer the caller
 * owns (typically the mmap'd memfd region); argv/envp are arrays of
 * pointers into that buffer.  These pointers are only valid as long
 * as `strings` is mapped/alive.
 *
 * argv has argc + 1 entries (NULL-terminated); envp has envc + 1. */
typedef struct {
	const char  *path;
	uint32_t     argc;
	uint32_t     envc;
	const char **argv;       /* size argc + 1 */
	const char **envp;       /* size envc + 1 */

	/* Phase 2g: per-process state. NULL when absent (--exec-via-handler
	 * test path doesn't carry a rootfs view; production -r mode does). */
	const char  *rootfs_host;       /* may be NULL */
	const char  *guest_exe;         /* may be NULL */
	const char  *store_host;        /* may be NULL */
	uint32_t     n_binds;
	const char  *bind_src[TAWCROOT_EXEC_STATE_MAX_BINDS];
	const char  *bind_dst[TAWCROOT_EXEC_STATE_MAX_BINDS];
	unsigned char bind_ro[TAWCROOT_EXEC_STATE_MAX_BINDS];
	uint32_t     bind_fd_plus_one[TAWCROOT_EXEC_STATE_MAX_BINDS];
	uint32_t     root_ro;
	uint32_t     n_shm;
	const char  *shm_name[TAWCROOT_EXEC_STATE_MAX_SHM];
	int          shm_fd[TAWCROOT_EXEC_STATE_MAX_SHM];
	int           has_identity;
	tawc_identity identity;      /* valid iff has_identity */
	struct tawc_namespace namespaces;
	uint32_t executable_fd_plus_one;
	uint32_t kern_root_fd_plus_one;
	uint64_t lane_mask;
	uint32_t lane_fd_plus_one;
	uint32_t lane_parallel;
} tawcroot_exec_state;

/* Optional inputs for the writer — may all be NULL/0 to indicate "no
 * tawcroot per-process state to carry". */
typedef struct {
	const char        *rootfs_host;     /* may be NULL */
	const char        *guest_exe;       /* may be NULL */
	const char        *store_host;      /* may be NULL */
	uint32_t           n_binds;
	const char *const *bind_src;        /* size n_binds */
	const char *const *bind_dst;        /* size n_binds */
	const unsigned char *bind_ro;       /* size n_binds; NULL = all RW */
	const uint32_t    *bind_fd_plus_one; /* size n_binds; NULL = re-open all */
	uint32_t           root_ro;
	uint32_t           n_shm;
	const char *const *shm_name;        /* size n_shm */
	const int         *shm_fd;          /* size n_shm */
	const tawc_identity *identity;      /* may be NULL */
	const struct tawc_namespace *namespaces;
	uint32_t           title_bytes;     /* arg-region bytes to reserve */
	uint32_t executable_fd_plus_one;
	uint32_t kern_root_fd_plus_one;
	uint64_t lane_mask;
	uint32_t lane_fd_plus_one;
	uint32_t lane_parallel;
} tawcroot_exec_state_extras;

/* ---- Writer (handler side) ----
 *
 * Serialize a guest exec request into a buffer. Writes the header
 * followed by all strings. Returns the total bytes written, or
 * -errno on error:
 *   -E2BIG   argc > MAX_ARGS or envc > MAX_ENV
 *   -ENOSPC  buf_cap too small
 *
 * Caller-supplied `buf_cap` should be sized via
 * tawcroot_exec_state_estimate_bytes before allocation, or the call
 * can be made twice (once with a probe buf to learn the size).
 *
 * envp must be NULL-terminated; argv must be NULL-terminated (with
 * argv[argc] = NULL). The caller knows argc; envc is computed by
 * walking until NULL.
 */
long tawcroot_exec_state_write(void *buf, size_t buf_cap,
                               const char *path,
                               int argc, const char *const *argv,
                               const char *const *envp,
                               const tawcroot_exec_state_extras *extras);

/* Compute exact bytes needed for serializing the given exec request. */
size_t tawcroot_exec_state_estimate_bytes(const char *path,
                                          int argc, const char *const *argv,
                                          const char *const *envp,
                                          const tawcroot_exec_state_extras *extras);

/* ---- Reader (--exec-child side) ----
 *
 * Parse a serialized exec_state out of `buf` (the mmap'd memfd
 * contents). On success, fills `out` with pointers into `buf` plus
 * argv/envp pointer arrays (which the caller provides backing
 * storage for via `argv_buf` / `envp_buf` — sized to MAX_ARGS+1 /
 * MAX_ENV+1 respectively).
 *
 * Returns 0 on success, -EINVAL on bad magic / version / sizes /
 * out-of-range offsets.
 */
/* Validated argc/envc of a mapped state (magic, version, vector bounds),
 * for sizing tawcroot_exec_state_read's arrays. 0 or -EINVAL. */
long tawcroot_exec_state_counts(const void *buf, size_t buf_size,
                                uint32_t *argc, uint32_t *envc);

long tawcroot_exec_state_read(const void *buf, size_t buf_size,
                              const char **argv_buf, /* argc+1 */
                              const char **envp_buf, /* envc+1 */
                              tawcroot_exec_state *out);

#ifdef __cplusplus
}
#endif
