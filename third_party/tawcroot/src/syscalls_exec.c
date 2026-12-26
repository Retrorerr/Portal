/* SIGSYS dispatch handlers for `execve` / `execveat`.
 *
 * Wires the guest's exec syscalls into exec_handler.h's prepare
 * (build an exec_state memfd) + commit (re-exec tawcroot with
 * --exec-child) pair. Each call owns its staging buffers.
 *
 * The handlers themselves are small adapters: they pull pointers and
 * argv/envp arrays out of the guest's saved registers, copy strings
 * via usercopy (so a wild guest pointer returns -EFAULT instead of
 * faulting the supervisor), and forward to the perform routine.
 *
 * Strings share Linux's stack-derived argument budget, and so do the
 * entry counts: each entry costs at least its NUL plus a pointer, so
 * the pointer tables are sized from the budget, like the kernel's.
 *
 */

#include <stddef.h>
#include <stdint.h>

#include "arch.h"
#include "dispatch.h"
#include "errno_neg.h"
#include "exec_handler.h"
#include "exec_state.h"
#include "io.h"
#include "loader_exec.h"
#include "loader_map.h"
#include "path.h"
#include "raw_sys.h"
#include "rescue.h"
#include "syscalls_exec.h"
#include "tawc_uapi.h"
#include "usercopy.h"

#define EXEC_PATH_CAP (16 * 1024)

/* Guest-memory reads for argv/envp collection. A session-wide
 * environment is ~100 strings, and one process_vm_readv (plus a gettid)
 * per pointer and per string made each exec pay several hundred
 * syscalls before tawcroot even re-executed. Pointers are read a batch
 * at a time and strings through a window, each bounded so a read never
 * starts a new 4 KiB page the old per-item reads would not have touched
 * (page sizes are multiples of 4 KiB, so this never crosses a real page
 * the guest did not hand us). Results are byte-for-byte what the
 * per-item reads returned: a short read is a fault, exactly as before. */
#define COLLECT_WIN    4096
#define COLLECT_PTRS   64

struct collect_reader {
	long      task;
	long      full;  /* error when the buffers can't take it all */
	/* Pointer batch: guest_arr[pbase .. pbase + pcount). */
	uintptr_t pbatch[COLLECT_PTRS];
	int       pbase, pcount;
	/* String window: guest bytes [wlo, wlo + wlen). */
	uintptr_t wlo;
	size_t    wlen;
	char      win[COLLECT_WIN];
};

static size_t to_4k_end(uintptr_t a)
{
	return 4096 - (size_t)(a & 4095);
}

static long reader_ptr(struct collect_reader *r, char *const *guest_arr,
                       int i, uintptr_t *out)
{
	if (i < r->pbase || i >= r->pbase + r->pcount) {
		uintptr_t a = (uintptr_t)&guest_arr[i];
		size_t span = to_4k_end(a) / sizeof(uintptr_t);
		if (span > COLLECT_PTRS) span = COLLECT_PTRS;
		if (span == 0) span = 1;  /* misaligned entry straddling 4 KiB */
		long got = tawc_read_guest_task(r->task, r->pbatch,
		                                span * sizeof(uintptr_t),
		                                (const void *)a);
		if (got < (long)sizeof(uintptr_t)) return TAWC_EFAULT;
		r->pbase = i;
		r->pcount = (int)((size_t)got / sizeof(uintptr_t));
	}
	*out = r->pbatch[i - r->pbase];
	return 0;
}

/* Copy the NUL-terminated guest string at p into dst (at most `want`
 * bytes including the NUL). Same contract as tawc_copy_string_from_guest:
 * length on success, -EFAULT, or -ENAMETOOLONG when no NUL fits. */
static long reader_string(struct collect_reader *r, char *dst, size_t want,
                          uintptr_t p)
{
	if (!p) return TAWC_EFAULT;
	if (!(p >= r->wlo && p < r->wlo + r->wlen)) {
		size_t span = to_4k_end(p);
		long got = tawc_read_guest_task(r->task, r->win, span,
		                                (const void *)p);
		if (got <= 0) {
			r->wlen = 0;
			return TAWC_EFAULT;
		}
		r->wlo = p;
		r->wlen = (size_t)got;
	}
	size_t off = (size_t)(p - r->wlo);
	size_t have = r->wlen - off;
	size_t lim = have < want ? have : want;
	for (size_t k = 0; k < lim; k++) {
		if (r->win[off + k] == 0) {
			for (size_t c = 0; c <= k; c++) dst[c] = r->win[off + c];
			return (long)k;
		}
	}
	if (have >= want) return TAWC_ENAMETOOLONG;
	/* The string runs past the window (next page, or longer than the
	 * window): the general chunked copy settles it, faults included. */
	return tawc_copy_string_from_guest(dst, want, (const char *)p);
}

/* Walk a guest pointer-array (argv or envp), copying each pointed-to
 * NUL-terminated string into a packed buffer and returning a parallel
 * array of pointers into that buffer.
 *
 *   guest_arr:    guest pointer to array of (char *) pointers
 *   strings:      caller-owned packed-string buffer (sized strings_cap)
 *   ptrs:         caller-owned array of (const char *) pointers
 *                 (sized cap+1 for NULL terminator)
 *   cap:          max number of array entries we'll accept
 *   strings_cap:  total bytes available in `strings`
 *
 * Returns the entry count (excluding NULL terminator) on success, or
 * -errno on failure (-E2BIG if too many entries or the packed buffer
 * is exhausted or a string exceeds MAX_ARG_STRLEN, -EFAULT
 * for bad guest pointers). A NULL guest array is treated as an empty
 * list, matching the kernel (Linux permits execve(path, NULL, NULL)). */
static long collect_array(struct collect_reader *rd, char *const *guest_arr,
                          char *strings, size_t strings_cap,
                          const char **ptrs, int cap,
                          size_t max_string, size_t *used)
{
	if (!guest_arr) {
		/* Kernel-compatible: a NULL argv/envp is an empty list. */
		ptrs[0] = (const char *)0;
		*used = 0;
		return 0;
	}

	rd->pbase = 0;
	rd->pcount = 0;
	size_t off = 0;
	int i = 0;
	for (;;) {
		uintptr_t p = 0;
		long rc = reader_ptr(rd, guest_arr, i, &p);
		if (rc < 0) return rc;
		if (p == 0) {
			ptrs[i] = (const char *)0;
			*used = off;
			return i;
		}
		/* `ptrs` holds cap+1 slots: exactly `cap` entries plus the
		 * NULL terminator fit; only a non-NULL entry at index cap
		 * overflows. */
		if (i >= cap) return rd->full;

		/* Copy the string at p. */
		size_t avail = strings_cap > off ? strings_cap - off : 0;
		if (avail == 0) return rd->full;
		size_t want = avail > max_string ? max_string : avail;
		long n = reader_string(rd, strings + off, want, p);
		if (n < 0) {
			/* A single oversized argv/env string is -E2BIG to the
			 * kernel (MAX_ARG_STRLEN), not the -ENAMETOOLONG our
			 * string copy returns for a too-long path. Reshape it
			 * so the guest sees the errno execve(2) really gives. */
			if (n == TAWC_ENAMETOOLONG)
				return want < max_string ? rd->full : TAWC_E2BIG;
			return n;
		}
		ptrs[i] = strings + off;
		off += (size_t)n + 1;  /* +1 for the NUL */
		i++;
	}
}

/* Private mappings keep the signal stack small without a global lock
 * that a concurrent fork could inherit permanently locked. They also
 * isolate staging for CLONE_VM / posix_spawn children. */
struct exec_scratch {
	char path[EXEC_PATH_CAP];
	char resolved[EXEC_PATH_CAP];
	char suffix[EXEC_PATH_CAP];
	struct collect_reader reader;
};

/* Common path: parse arg0 = path pointer, arg1 = argv, arg2 = envp;
 * collect strings; call prepare. Returns the serialized exec_state
 * memfd (>= 0) for the caller to commit after freeing staging, or -errno
 * to write back to the guest as the syscall return. */
static long do_exec_path(struct exec_scratch *scratch, const char *path,
                         char *const *guest_argv, char *const *guest_envp)
{
	if (!path) return TAWC_EFAULT;

	/* Linux bprm_stack_limits: min(soft stack / 4, 6 MiB), with a
	 * 32-page floor. Query the kernel without libc from SIGSYS. */
	uint64_t stack_limit[2];
	long rc = TAWC_RAW(TAWC_SYS_prlimit64, 0, 3 /* RLIMIT_STACK */,
	                    0, (long)stack_limit, 0, 0);
	if (rc < 0) return rc;
	size_t max_string = 32 * tawcroot_loader_page_size();
	uint64_t limit = stack_limit[0] / 4;
	if (limit > 6 * 1024 * 1024) limit = 6 * 1024 * 1024;
	if (limit < max_string) limit = max_string;
	size_t budget = (size_t)limit;
	size_t max_entries, table_bytes;
	long mapping, table;
	long full = TAWC_E2BIG;
	for (;;) {
		/* Every entry costs at least 9 bytes of the budget (an empty
		 * string's NUL plus its pointer), so this many fit at most;
		 * the table pages are only touched as entries arrive. */
		max_entries = budget / 9;
		if (max_entries > TAWCROOT_EXEC_MAX_ENTRIES)
			max_entries = TAWCROOT_EXEC_MAX_ENTRIES;
		table_bytes = (max_entries + 2) * sizeof(const char *);
		mapping = tawcroot_exec_alloc(budget);
		int failed = tawc_loader_mmap_is_err((uintptr_t)mapping);
		table = failed ? mapping : tawcroot_exec_alloc(table_bytes);
		int table_failed = tawc_loader_mmap_is_err((uintptr_t)table);
		int reserve = table == TAWC_ENOMEM ||
			(!failed && tawcroot_exec_is_reserve((void *)mapping)) ||
			(!table_failed && tawcroot_exec_is_reserve((void *)table));
		int retry = reserve && budget > TAWCROOT_EXEC_RESERVE_ARGS;
		if (!table_failed && !retry) break;
		if (!table_failed) tawcroot_exec_free((void *)table, table_bytes);
		if (!failed) tawcroot_exec_free((void *)mapping, budget);
		if (!retry) return table;
		budget = TAWCROOT_EXEC_RESERVE_ARGS;
		full = TAWC_ENOMEM;
	}
	char *strings = (char *)(uintptr_t)mapping;
	size_t argv_bytes = 0, env_bytes = 0;
	const char **argv_ptrs = (const char **)(uintptr_t)table;
	const char **envp_ptrs = argv_ptrs;
	struct collect_reader *rd = &scratch->reader;
	rd->task = tawc_usercopy_task();
	rd->full = full;
	rd->wlo = 0;
	rd->wlen = 0;
	long argc = collect_array(rd, guest_argv, strings, budget,
	                          argv_ptrs, (int)max_entries, max_string,
	                          &argv_bytes);
	if (argc < 0) { rc = argc; goto done; }
	envp_ptrs = argv_ptrs + argc + 1;
	long envc = collect_array(rd, guest_envp, strings + argv_bytes,
	                          budget - argv_bytes, envp_ptrs,
	                          (int)(max_entries - (size_t)argc),
	                          max_string, &env_bytes);
	if (envc < 0) { rc = envc; goto done; }
	/* Include the pointer charge and AT_EXECFN string, as Linux does. */
	size_t pointer_bytes = ((size_t)(argc ? argc : 1) + (size_t)envc)
	                       * sizeof(char *);
	if (argv_bytes + env_bytes + pointer_bytes + tawc_strlen(path) + 1 > budget) {
		rc = full;
		goto done;
	}
	rc = tawcroot_exec_handler_prepare(path, (int)argc, argv_ptrs, envp_ptrs);
done:
	tawcroot_exec_free((void *)(uintptr_t)table, table_bytes);
	tawcroot_exec_free(strings, budget);
	return rc;
}

static long do_exec(struct exec_scratch *scratch, const void *guest_path,
                    char *const *guest_argv, char *const *guest_envp)
{
	if (!guest_path) return TAWC_EFAULT;

	char *path_buf = scratch->path;
	long pn = tawc_copy_string_from_guest(path_buf, sizeof scratch->path,
	                                      (const char *)guest_path);
	if (pn < 0) return pn;
	return do_exec_path(scratch, path_buf, guest_argv, guest_envp);
}

/* execve(path, argv, envp). Both x86_64 (NR 59) and aarch64 (NR 221)
 * have this syscall. The earlier "aarch64 has no execve, glibc uses
 * execveat" claim was wrong — aarch64 does have execve(2), and glibc
 * uses it for plain execve() without dirfd. Validated empirically on
 * Android 14 / kernel 5.4: bash's `exec /bin/true` goes through NR 221
 * (execve), not NR 281 (execveat), so untrapped execve was getting
 * killed by Android's stacked filter while we sat there waiting for
 * an execveat trap that would never come. */
static long handle_execve(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	long mapping = tawcroot_exec_alloc(sizeof(struct exec_scratch));
	if (tawc_loader_mmap_is_err((uintptr_t)mapping)) return mapping;
	struct exec_scratch *scratch = (void *)(uintptr_t)mapping;
	long r = do_exec(scratch, (const void *)args->a, (char *const *)args->b,
	                 (char *const *)args->c);
	tawcroot_exec_free(scratch, sizeof *scratch);
	if (r < 0) return r;
	/* commit() returns only on failure; on success it execveats away —
	 * past the rescue wrapper, which would then never put back a mode
	 * it widened to get the binary open (a 4111 sudo). Restore first;
	 * no-op when nothing was widened. */
	tawcroot_rescue_restore();
	return tawcroot_exec_handler_commit((int)r, (const char *const *)args->c);
}

/* execveat(dirfd, path, argv, envp, flags). Handles the common fexecve(3)
 * shape: execveat(fd, "", argv, envp, AT_EMPTY_PATH), plus dirfd-relative
 * non-empty paths that can be reverse-translated into the rootfs view. */
static long execveat_path(struct exec_scratch *scratch, const char *path, const tawcroot_syscall_args *args)
{
	if ((int)args->e & AT_SYMLINK_NOFOLLOW) {
		char *suffix = scratch->suffix;
		tawcroot_path_result r = tawcroot_path_translate(path, suffix,
			sizeof scratch->suffix, TAWCROOT_PATH_NOFOLLOW, TAWCROOT_PATH_INTENT_READ);
		if (r.err) return r.err;
		char target;
		long n = tawc_readlinkat(r.base_fd, suffix[0] ? suffix : ".", &target, 1);
		if (n >= 0) return TAWC_ELOOP;
		if (n != TAWC_EINVAL) return n;
	}
	return do_exec_path(scratch, path, (char *const *)args->c, (char *const *)args->d);
}

static long do_execveat(struct exec_scratch *scratch, const tawcroot_syscall_args *args)
{
	int dirfd = (int)args->a;
	int flags = (int)args->e;

	if (flags & ~(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW)) return TAWC_EINVAL;

	char *guest_path = scratch->path;
	long pn = tawc_copy_string_from_guest(guest_path, sizeof scratch->path,
	                                      (const char *)args->b);
	if (pn < 0) return pn;

	if (guest_path[0] == '/' || (dirfd == AT_FDCWD && guest_path[0])) {
		return execveat_path(scratch, guest_path, args);
	}

	if (guest_path[0] == 0 && !(flags & AT_EMPTY_PATH))
		return TAWC_ENOENT;

	char *resolved = scratch->resolved;
	long rn = tawcroot_fd_to_guest_abs(dirfd, resolved, sizeof scratch->resolved);
	if (rn < 0) return rn;

	if (guest_path[0] != 0) {
		size_t len = (size_t)rn;
		long ar = 0;
		if (len == 0) return TAWC_EINVAL;
		if (resolved[len - 1] != '/')
			ar = tawc_str_append(resolved, sizeof scratch->resolved,
			                     &len, "/");
		if (!ar) ar = tawc_str_append(resolved, sizeof scratch->resolved,
		                              &len, guest_path);
		if (ar < 0) return ar;
	}

	return execveat_path(scratch, resolved, args);
}

static long handle_execveat(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	long mapping = tawcroot_exec_alloc(sizeof(struct exec_scratch));
	if (tawc_loader_mmap_is_err((uintptr_t)mapping)) return mapping;
	struct exec_scratch *scratch = (void *)(uintptr_t)mapping;
	long r = do_execveat(scratch, args);
	tawcroot_exec_free(scratch, sizeof *scratch);
	if (r < 0) return r;
	/* See handle_execve. */
	tawcroot_rescue_restore();
	return tawcroot_exec_handler_commit((int)r, (const char *const *)args->d);
}

void tawcroot_exec_register(void)
{
	tawcroot_dispatch_install(TAWC_SYS_execve,   handle_execve);
	tawcroot_dispatch_install(TAWC_SYS_execveat, handle_execveat);
}
