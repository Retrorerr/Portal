/* See include/proc_shadow.h for the public surface and rationale. */

#include <stddef.h>
#include <stdint.h>

#include <sys/stat.h>

#include "drives.h"
#include "errno_neg.h"
#include "id_beacon.h"
#include "identity.h"
#include "io.h"
#include "linkstore.h"
#include "loader_map.h"
#include "namespace.h"
#include "path.h"
#include "proc_rewrite.h"
#include "proc_shadow.h"
#include "proc_tcp.h"
#include "raw_sys.h"
#include "syscalls_fs.h"
#include "sysnr.h"
#include "tawc_string.h"
#include "tawc_uapi.h"

/* Fast-out: does this guest-relative leaf even have a chance of
 * composing into a /proc/<x> path that we shadow? Legitimate first chars
 * are {b,c,s,t,m,e,l,u,v,g,digit} — covering "bus/" (pci/devices), "cwd",
 * "self/", "stat", "sys/", "task/", "maps", "exe", "loadavg", "uptime",
 * "version", "uid_map", "gid_map", and numeric "<tid>/" forms. Anything else (the vast
 * majority of fd-relative opens and stats — config files, dotfiles,
 * library names, etc.) skips the readlinkat. */
int tawcroot_could_be_proc_relative(const char *p)
{
	char c = p[0];
	return c == 'b' || c == 'c' || c == 's' || c == 't' || c == 'm' || c == 'g' ||
	       c == 'e' || c == 'l' || c == 'u' || c == 'v' || c == 'n' ||
	       (c >= '0' && c <= '9');
}


/* Return 1 iff `n` names our process: either our TGID (== getpid()) or
 * a TID belonging to it. Validation reads `/proc/<n>/status` and checks
 * the `Tgid:` line. Unknown / non-existent / cross-process TIDs return 0.
 *
 * Not cached: only the /proc/<n>/<x> path-classification call sites
 * reach here, and the common case (n == TGID) short-circuits without
 * any syscall. Per-thread crash dumpers walking every TID is the worst
 * case; if it ever shows up as hot we can stick a small MRU here. */
static int is_my_tid(long n)
{
	if (n <= 0 || n > 0x7fffffff) return 0;
	long mypid = TAWC_RAW(TAWC_SYS_getpid, 0, 0, 0, 0, 0, 0);
	if (n == mypid) return 1;

	char path[64];
	size_t pos = 0;
	if (tawc_str_append(path, sizeof path, &pos, "/proc/") ||
	    tawc_str_append_dec(path, sizeof path, &pos, n) ||
	    tawc_str_append(path, sizeof path, &pos, "/status"))
		return 0;

	long fd = tawc_openat(AT_FDCWD, path,
			      O_RDONLY | O_CLOEXEC, 0);
	if (fd < 0) return 0;
	char buf[512];
	long r = tawc_read((int)fd, buf, sizeof buf - 1);
	tawc_close((int)fd);
	if (r <= 0) return 0;
	buf[r] = 0;

	/* Walk lines looking for "Tgid:". The kernel emits it within the
	 * first ~12 lines, well inside the 511-byte read. Anchor at start
	 * of line so a hypothetical other field whose value happens to
	 * contain the byte sequence "Tgid:" can't fool the scan. */
	const char *p = buf;
	while (*p) {
		if ((p == buf || p[-1] == '\n') &&
		    p[0] == 'T' && p[1] == 'g' && p[2] == 'i' &&
		    p[3] == 'd' && p[4] == ':') {
			p += 5;
			while (*p == ' ' || *p == '\t') p++;
			long parsed = 0;
			while (*p >= '0' && *p <= '9') {
				parsed = parsed * 10 + (*p - '0');
				p++;
			}
			return parsed == mypid;
		}
		while (*p && *p != '\n') p++;
		if (*p == '\n') p++;
	}
	return 0;
}

/* If `path` is "/proc/self/<x>", "/proc/thread-self/<x>" or
 * "/proc/<tid>/<x>", return a pointer to "<x>" and set `*tid_out` to
 * the effective tid: -1 for a literal "self"/"thread-self" (both name
 * our process; every synthesized target — maps, exe, cwd, fd — is
 * per-mm/per-process, so the thread distinction doesn't matter here,
 * and letting thread-self fall through leaked untranslated host paths
 * via thread-self/maps and libtawcroot.so via thread-self/exe), else
 * the numeric tid. Ownership is NOT resolved here — the
 * caller decides via resolve_mine(), so classifications that don't
 * care (fd links) skip the /proc/<n>/status read entirely. Also peels
 * an optional "task/<tid>/" segment after `self/` or `<tid>/`, since
 * /proc/<pid>/task/<tid>/maps is per-mm (identical to .../maps) and
 * /exe is a symlink to the same exe; a peeled inner tid replaces the
 * effective tid (the kernel ENOENTs a task dir under the wrong pid, so
 * a mixed self/foreign pairing never produces output anyway). Returns
 * NULL when the shape doesn't match at all.
 *
 * Strict on the prefix bytes: paths like "/proc/foo/../self/exe" are
 * caught only after the guest's libc canonicalizes them (the typical
 * flow). */
static const char *strip_pid_prefix_rel(const char *t, long *tid_out)
{
	*tid_out = -1;
	const char *after_pid;
	if (t[0] == 's' && t[1] == 'e' && t[2] == 'l' && t[3] == 'f' &&
	    t[4] == '/') {
		after_pid = t + 5;
	} else if (t[0] == 't' && t[1] == 'h' && t[2] == 'r' &&
		   t[3] == 'e' && t[4] == 'a' && t[5] == 'd' &&
		   t[6] == '-' && t[7] == 's' && t[8] == 'e' &&
		   t[9] == 'l' && t[10] == 'f' && t[11] == '/') {
		after_pid = t + 12;
	} else if (t[0] >= '0' && t[0] <= '9') {
		long n = 0;
		const char *p = t;
		while (*p >= '0' && *p <= '9') {
			n = n * 10 + (*p - '0'); p++;
			if (n > 0x7fffffff) return 0;
		}
		if (p[0] != '/') return 0;
		*tid_out = n;
		after_pid = p + 1;
	} else {
		return 0;
	}

	/* Optional "task/<tid>/" peel. On any structural problem with the
	 * inner segment (no digits, overflow, missing trailing slash) we
	 * leave `after_pid` alone; the caller's tail-match (e.g. against
	 * "maps") then fails and synthesis doesn't fire. `/proc/self/task/`
	 * itself is never a synthesis target, so the difference is
	 * academic. */
	if (after_pid[0] == 't' && after_pid[1] == 'a' &&
	    after_pid[2] == 's' && after_pid[3] == 'k' &&
	    after_pid[4] == '/') {
		const char *q = after_pid + 5;
		long m = 0;
		const char *p = q;
		while (*p >= '0' && *p <= '9') {
			m = m * 10 + (*p - '0'); p++;
			if (m > 0x7fffffff) return after_pid;
		}
		if (p == q || p[0] != '/') return after_pid;
		*tid_out = m;
		return p + 1;
	}
	return after_pid;
}

static const char *strip_proc_pid_prefix(const char *path, long *tid_out)
{
	*tid_out = -1;
	if (path[0] != '/' || path[1] != 'p' || path[2] != 'r' ||
	    path[3] != 'o' || path[4] != 'c' || path[5] != '/')
		return 0;
	return strip_pid_prefix_rel(path + 6, tid_out);
}

/* Resolve a strip_proc_pid_prefix tid to "names our process". -1
 * ("self") is ours by definition; numeric tids pay the status read. */
static int resolve_mine(long tid)
{
	return tid < 0 ? 1 : is_my_tid(tid);
}

/* Is /proc/<tid>/root our own root? Android hides its process 1, so programs
 * that compare /proc/1/root with "/" to notice a chroot (systemd, ischroot)
 * found no such file. The guest's process 1 is the init of its PID namespace,
 * or else stands for the session, whose root is ours until we leave it. */
static int has_our_root(long tid)
{
	if (tid == 1) {
		if (tawcroot_namespace.init_pid) tid = tawcroot_namespace.init_pid;
		else if (!tawcroot_namespace.other_root) return 1;
	}
	return resolve_mine(tid);
}

/* Byte length of the dir/entry MAGIC LINK prefix in a /proc-relative
 * suffix (no leading "/proc/") — the shapes where a syscall acts on the
 * host inode the link names (or resolves through) rather than on a
 * procfs file:
 *
 *   (self|thread-self|<pid>)/(task/<tid>/)?(fd|map_files)/<entry>
 *   (self|thread-self|<pid>)/(task/<tid>/)?(cwd|root)
 *
 * Callers readlink exactly the returned prefix (kernel ground truth,
 * also right when the path resolves THROUGH the link, e.g.
 * self/fd/3/sub or self/cwd/name). 0 = no match. Lives here, sharing
 * strip_pid_prefix_rel, so the grammar can't drift from the shadow
 * classifiers' (an earlier copy in syscalls_fs.c missed task/<tid>/).
 *
 * `kind` (optional) reports which containment rule the link falls
 * under — see the TAWCROOT_PROC_MAGIC_* comments in proc_shadow.h.
 * Ownership is resolved (one /proc/<n>/status read for a numeric pid
 * that isn't ours) only when the caller asks for a kind AND the grammar
 * already matched, so the prefix-only callers pay nothing. */
static size_t magic_link_prefix(const char *suf, int *kind)
{
	if (kind) *kind = TAWCROOT_PROC_MAGIC_NONE;
	long tid;
	const char *tail = strip_pid_prefix_rel(suf, &tid);
	if (!tail) return 0;
	const char *p;
	if (tawc_starts_with(tail, "fd/")) {
		p = tail + 3;
	} else if (tawc_starts_with(tail, "map_files/")) {
		p = tail + 10;
	} else if (tail[0] == 'c' && tail[1] == 'w' && tail[2] == 'd' &&
		   (tail[3] == 0 || tail[3] == '/')) {
		if (kind) *kind = TAWCROOT_PROC_MAGIC_CONTAIN;
		return (size_t)(tail + 3 - suf);
	} else if (tail[0] == 'r' && tail[1] == 'o' && tail[2] == 'o' &&
		   tail[3] == 't' && (tail[4] == 0 || tail[4] == '/')) {
		if (kind)
			*kind = has_our_root(tid) ? TAWCROOT_PROC_MAGIC_ROOT_OWN
						  : TAWCROOT_PROC_MAGIC_CONTAIN;
		return (size_t)(tail + 4 - suf);
	} else {
		return 0;
	}
	const char *start = p;
	while (*p && *p != '/') p++;
	if (p == start) return 0;
	if (kind)
		*kind = resolve_mine(tid) ? TAWCROOT_PROC_MAGIC_FD_OWN
					  : TAWCROOT_PROC_MAGIC_CONTAIN;
	return (size_t)(p - suf);
}

size_t tawcroot_proc_magic_link_prefix(const char *suf)
{
	return magic_link_prefix(suf, 0);
}

size_t tawcroot_proc_magic_link_classify(const char *suf, int *kind)
{
	return magic_link_prefix(suf, kind);
}

/* Compose `dirfd`'s host path (resolved via /proc/self/fd/<n>) with a
 * relative guest path into `out`. Used to catch fd-relative /proc/self
 * accesses (e.g. openat(proc_dir_fd, "self/maps", ...)) before
 * strip_proc_self_prefix runs. Returns the composed length on success
 * or -errno. Caller passes the literal guest-supplied relative string;
 * dirfd must be non-negative and != AT_FDCWD. */
long tawcroot_compose_fd_relative(int dirfd, const char *gpath_str,
				char *out, size_t cap)
{
	if (dirfd < 0 || dirfd == AT_FDCWD) return TAWC_EINVAL;
	if (gpath_str[0] == '/') return TAWC_EINVAL;

	long n = tawcroot_proc_fd_to_host_path(dirfd, out, cap);
	if (n < 0) return n;
	size_t dl = (size_t)n;
	long e = 0;
	if (out[dl - 1] != '/') e = tawc_str_append(out, cap, &dl, "/");
	if (!e) e = tawc_str_append(out, cap, &dl, gpath_str);
	return e ? e : (long)dl;
}

int tawcroot_proc_link_classify(const char *path)
{
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	if (!tail) return TAWCROOT_PROC_LINK_NONE;
	if (tawc_streq(tail, "exe"))
		return resolve_mine(tid) ? TAWCROOT_PROC_LINK_EXE_SELF
					 : TAWCROOT_PROC_LINK_EXE_OTHER;
	/* Another guest's cwd is a host path too: terminals open a new tab
	 * in the directory they read here. */
	if (tawc_streq(tail, "cwd"))
		return resolve_mine(tid) ? TAWCROOT_PROC_LINK_CWD
					 : TAWCROOT_PROC_LINK_CWD_OTHER;
	/* fd links: pid ownership is irrelevant (the readlink result is
	 * reverse-translated by prefix, equally correct for sibling
	 * tawcroot processes and a no-op for outside-view targets), so
	 * the status read is skipped entirely. */
	if (tail[0] == 'f' && tail[1] == 'd' && tail[2] == '/') {
		const char *p = tail + 3;
		if (*p < '0' || *p > '9') return TAWCROOT_PROC_LINK_NONE;
		while (*p >= '0' && *p <= '9') p++;
		if (*p == 0) return TAWCROOT_PROC_LINK_FD;
	}
	return TAWCROOT_PROC_LINK_NONE;
}

int tawcroot_proc_exe_classify(const char *path)
{
	switch (tawcroot_proc_link_classify(path)) {
	case TAWCROOT_PROC_LINK_EXE_SELF:  return TAWCROOT_PROC_EXE_SELF;
	case TAWCROOT_PROC_LINK_EXE_OTHER: return TAWCROOT_PROC_EXE_OTHER;
	default:                           return TAWCROOT_PROC_EXE_NONE;
	}
}

long tawcroot_proc_other_exe(const char *path, char *out, size_t cap)
{
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	if (!tail || tid <= 0 || !tawc_streq(tail, "exe")) return 0;
	return (long)tawcroot_exe_beacon_peer((int)tid, out, cap);
}

long tawcroot_proc_peer_root(const char *path, char *out, size_t cap)
{
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	if (!tail || tid <= 0 || tail[0] != 'r' || tail[1] != 'o' ||
	    tail[2] != 'o' || tail[3] != 't' || (tail[4] && tail[4] != '/'))
		return 0;
	const char *rest = tail + 4;
	for (const char *c = rest; *c; c++)
		if (c[0] == '/' && c[1] == '.' && c[2] == '.' &&
		    (c[3] == '/' || !c[3]))
			return 0;
	if (tid == 1 && tawcroot_namespace.init_pid)
		tid = tawcroot_namespace.init_pid;
	if (is_my_tid(tid)) return 0;
	size_t n = tawcroot_root_beacon_peer((int)tid, out, cap);
	if (!n) return 0;
	size_t pos = n;
	if (tawc_str_append(out, cap, &pos, rest)) return 0;
	return (long)pos;
}

int tawcroot_is_proc_self_exe(const char *path)
{
	return tawcroot_proc_exe_classify(path) == TAWCROOT_PROC_EXE_SELF;
}

int tawcroot_is_proc_self_cwd(const char *path)
{
	return tawcroot_proc_link_classify(path) == TAWCROOT_PROC_LINK_CWD;
}

int tawcroot_is_proc_fd_link(const char *path)
{
	return tawcroot_proc_link_classify(path) == TAWCROOT_PROC_LINK_FD;
}

int tawcroot_proc_self_fd_num(const char *path)
{
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	if (!tail || tail[0] != 'f' || tail[1] != 'd' || tail[2] != '/')
		return -1;
	const char *p = tail + 3;
	long n = 0;
	if (*p < '0' || *p > '9') return -1;
	while (*p >= '0' && *p <= '9') {
		n = n * 10 + (*p - '0'); p++;
		if (n > 0x7fffffff) return -1;
	}
	if (*p != 0 || !resolve_mine(tid)) return -1;
	return (int)n;
}

static int is_proc_self_maps(const char *path)
{
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	return tail && tawc_streq(tail, "maps") && resolve_mine(tid);
}

/* The one classifier behind all four surfaces. Every shadowed path is
 * under /proc, so the prefix test fast-outs the overwhelming majority
 * of stats and accesses before any string compare.
 *
 * /proc/bus/pci: only the `devices` file matches. The directory itself
 * and its per-bus subdirs are not shadowed — guests that want to walk
 * them get the kernel's normal -EACCES, same as before. */
int tawcroot_proc_shadow_classify(const char *path)
{
	if (!tawc_starts_with(path, "/proc/"))
		return TAWCROOT_PROC_SHADOW_NONE;
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	if (!tail) tail = path + 6;
	if (tawc_streq(tail, "net/tcp") || tawc_streq(tail, "net/tcp6")) {
		if (tail != path + 6 && !resolve_mine(tid))
			return TAWCROOT_PROC_SHADOW_NONE;
		return tawc_streq(tail, "net/tcp") ? TAWCROOT_PROC_SHADOW_TCP
						: TAWCROOT_PROC_SHADOW_TCP6;
	}
	if (tawc_streq(path, "/proc/sys/kernel/overflowuid"))
		return TAWCROOT_PROC_SHADOW_OVERFLOWUID;
	if (tawc_streq(path, "/proc/sys/kernel/overflowgid"))
		return TAWCROOT_PROC_SHADOW_OVERFLOWGID;
	if (tawc_streq(path, "/proc/bus/pci/devices"))
		return TAWCROOT_PROC_SHADOW_PCI_DEVICES;
	if (tawc_streq(path, "/proc/stat"))
		return TAWCROOT_PROC_SHADOW_STAT;
	if (tawc_streq(path, "/proc/version"))
		return TAWCROOT_PROC_SHADOW_VERSION;
	if (tawc_streq(path, "/proc/uptime"))
		return TAWCROOT_PROC_SHADOW_UPTIME;
	if (tawc_streq(path, "/proc/loadavg"))
		return TAWCROOT_PROC_SHADOW_LOADAVG;
	/* Last: the only kind whose match can cost a /proc/<n>/status
	 * read (numeric-pid ownership resolution). */
	if (is_proc_self_maps(path))
		return TAWCROOT_PROC_SHADOW_MAPS;
	return TAWCROOT_PROC_SHADOW_NONE;
}

/* /proc/self/maps shadow fd. Read the kernel's maps file in full,
 * reverse-translate each path field via the rootfs/bind tables, and
 * write the result into a memfd that we hand back to the guest.
 *
 * Both buffers GROW as needed rather than capping at a fixed size: a
 * Firefox-scale process (>10k mappings) overflows a 1 MiB cap, and the
 * old code truncated the read mid-line (the rewriter then processed a
 * cut-off partial line) and ENOSPC'd when reverse-translation made the
 * output longer than the input. We start at 1 MiB (covers most
 * processes in one allocation, minimising self-perturbation of the
 * maps we're reading) and double on demand.
 *
 * All allocations are anonymous mmaps (not on the SIGSYS handler's tiny
 * stack) and freed before return. memfd_create needs no privileges and
 * works on every kernel we target (≥ 3.17). */
#define MAPS_BUF_SIZE  ((size_t)1 << 20)
/* Hard ceiling so a runaway never exhausts address space; 256 MiB is
 * orders of magnitude past any real /proc/self/maps. */
#define MAPS_BUF_MAX   ((size_t)256 << 20)

static long maps_mmap(size_t cap)
{
	long r = tawc_mmap(0, cap, TAWC_MM_PROT_READ | TAWC_MM_PROT_WRITE,
			   TAWC_MM_MAP_PRIVATE | TAWC_MM_MAP_ANON, -1, 0);
	if (r < 0 && r > -4096) return r;
	if (r == 0) return TAWC_ENOMEM;
	return r;
}

/* Read the whole of an already-open fd into a growable anonymous
 * mapping. On success sets the region and cap out-params to the mapping
 * and returns the byte length; on failure unmaps and returns -errno. */
static long read_all_growable(int fd, long *region, size_t *cap)
{
	size_t c = MAPS_BUF_SIZE;
	long reg = maps_mmap(c);
	if (reg < 0) return reg;
	char *buf = (char *)(uintptr_t)reg;
	size_t len = 0;
	for (;;) {
		if (len == c) {
			if (c >= MAPS_BUF_MAX) break;  /* ceiling: stop reading */
			size_t nc = c * 2;
			long nreg = maps_mmap(nc);
			if (nreg < 0) {
				(void)tawc_munmap((void *)(uintptr_t)reg, c);
				return nreg;
			}
			char *nbuf = (char *)(uintptr_t)nreg;
			for (size_t k = 0; k < len; k++) nbuf[k] = buf[k];
			(void)tawc_munmap((void *)(uintptr_t)reg, c);
			reg = nreg; buf = nbuf; c = nc;
		}
		long n = tawc_read(fd, buf + len, c - len);
		if (n == 0) break;
		if (n < 0) {
			(void)tawc_munmap((void *)(uintptr_t)reg, c);
			return n;
		}
		len += (size_t)n;
	}
	*region = reg;
	*cap = c;
	return (long)len;
}

static long write_all(int fd, const char *bytes, size_t len)
{
	size_t written = 0;
	while (written < len) {
		long w = tawc_write(fd, bytes + written, len - written);
		if (w <= 0) return w < 0 ? w : TAWC_EFAULT;
		written += (size_t)w;
	}
	return 0;
}

static long reopen_ro_cloexec(int fd)
{
	char link[32];
	long n = tawc_proc_fd_path(link, sizeof link, fd, 0);
	if (n < 0) return n;
	return tawc_openat(AT_FDCWD, link, O_RDONLY | O_CLOEXEC, 0);
}

/* File-backed O_RDONLY fallback for proc shadows when Android SELinux
 * denies `open` on memfds via /proc/self/fd/<fd>. An unnamed O_TMPFILE
 * on app storage carries app_data_file, which untrusted_app can reopen
 * O_RDONLY (same backing shm.c uses); if O_TMPFILE or /proc/self/fd
 * reopen is unavailable, fall back to a private name unlinked right
 * after opening O_RDONLY by name. */
static long tmpfile_ro_from_bytes(const char *bytes, size_t len)
{
	long sd = tawcroot_linkstore_tmp_dirfd();
	long tf = TAWC_ENOENT;
	if (sd >= 0)
		tf = tawc_openat((int)sd, ".",
				 TAWC_O_TMPFILE | O_RDWR | O_CLOEXEC, 0600);
	if (tf < 0 && tawcroot_rootfs_fd >= 0)
		tf = tawc_openat(tawcroot_rootfs_fd, ".",
				 TAWC_O_TMPFILE | O_RDWR | O_CLOEXEC, 0600);
	if (tf >= 0) {
		long e = write_all((int)tf, bytes, len);
		long ro = e < 0 ? e : reopen_ro_cloexec((int)tf);
		tawc_close((int)tf);
		if (ro >= 0) return ro;
	}

	long dir = sd >= 0 ? sd : tawcroot_rootfs_fd;
	if (dir < 0) return TAWC_ENOENT;

	static unsigned seq;
	unsigned id = __atomic_add_fetch(&seq, 1, __ATOMIC_RELAXED);
	char name[48];
	size_t pos = 0;
	if (tawc_str_append(name, sizeof name, &pos, ".tawc-proc-") ||
	    tawc_str_append_dec(name, sizeof name, &pos, tawc_getpid()) ||
	    tawc_str_append(name, sizeof name, &pos, "-") ||
	    tawc_str_append_dec(name, sizeof name, &pos, (long)id))
		return TAWC_ENAMETOOLONG;

	long wfd = tawc_openat((int)dir, name,
			       O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
	if (wfd < 0) return wfd;
	long e = write_all((int)wfd, bytes, len);
	long ro = e < 0 ? e
			: tawc_openat((int)dir, name, O_RDONLY | O_CLOEXEC, 0);
	(void)TAWC_RAW(TAWC_SYS_unlinkat, dir, (long)name, 0, 0, 0, 0);
	tawc_close((int)wfd);
	return ro;
}

static int g_memfd_ro_reopen_denied;

/* Create a CLOEXEC O_RDONLY fd preloaded with `len` bytes at offset 0.
 * Returns the fd or -errno. */
static long memfd_from_bytes(const char *name, const char *bytes, size_t len)
{
	if (__atomic_load_n(&g_memfd_ro_reopen_denied, __ATOMIC_RELAXED)) {
		long ro = tmpfile_ro_from_bytes(bytes, len);
		if (ro >= 0) return ro;
	}
	long memfd = tawc_memfd_create(name, 1U /*MFD_CLOEXEC*/);
	if (memfd < 0) return memfd;
	long e = write_all((int)memfd, bytes, len);
	if (e < 0) {
		tawc_close((int)memfd);
		return e;
	}
	long sk = tawc_lseek((int)memfd, 0, 0 /*SEEK_SET*/);
	if (sk < 0) {
		tawc_close((int)memfd);
		return sk;
	}
	/* Hand out an O_RDONLY description, as a real procfs open would:
	 * consumers check F_GETFL (Chromium's mojo ReadOnlyFile CHECKs it
	 * for the /proc/<pid>/status it passes to renderers). When Android
	 * SELinux denies reopening our memfd via /proc/self/fd, fall back
	 * to an app-storage file reopened O_RDONLY instead of returning the
	 * writable memfd. */
	long ro = reopen_ro_cloexec((int)memfd);
	if (ro >= 0) {
		tawc_close((int)memfd);
		return ro;
	}
	if (ro == TAWC_EACCES || ro == TAWC_EPERM)
		__atomic_store_n(&g_memfd_ro_reopen_denied, 1,
				 __ATOMIC_RELAXED);
	long tf_ro = tmpfile_ro_from_bytes(bytes, len);
	if (tf_ro >= 0) {
		tawc_close((int)memfd);
		return tf_ro;
	}
	return memfd;
}

static long open_proc_maps_shadow(void)
{
	long src = tawc_openat(AT_FDCWD, "/proc/self/maps",
			       O_RDONLY | O_CLOEXEC, 0);
	if (src < 0) return src;

	long in_region;
	size_t in_cap;
	long in_len = read_all_growable((int)src, &in_region, &in_cap);
	tawc_close((int)src);
	if (in_len < 0) return in_len;
	char *in_buf = (char *)(uintptr_t)in_region;

	tawcroot_proc_rewrite_ctx ctx = {
		.rootfs_host_path     = tawcroot_rootfs_host_path,
		.rootfs_host_path_len = tawcroot_rootfs_host_path_len,
		.binds                = tawcroot_binds,
		.n_binds              = tawcroot_n_binds,
	};

	/* Output: reverse-translation can lengthen lines (a bind dst
	 * longer than its src), so size above the input by half again plus
	 * a megabyte and grow-retry on ENOSPC. */
	size_t out_cap = (size_t)in_len + (size_t)in_len / 2 + MAPS_BUF_SIZE;
	long out_region = maps_mmap(out_cap);
	if (out_region < 0) {
		(void)tawc_munmap((void *)(uintptr_t)in_region, in_cap);
		return out_region;
	}
	long out_len;
	for (;;) {
		out_len = tawcroot_proc_maps_rewrite(
			&ctx, in_buf, (size_t)in_len,
			(char *)(uintptr_t)out_region, out_cap);
		if (out_len != TAWC_ENOSPC) break;
		if (out_cap >= MAPS_BUF_MAX) break;  /* ceiling */
		(void)tawc_munmap((void *)(uintptr_t)out_region, out_cap);
		out_cap *= 2;
		out_region = maps_mmap(out_cap);
		if (out_region < 0) {
			(void)tawc_munmap((void *)(uintptr_t)in_region, in_cap);
			return out_region;
		}
	}
	(void)tawc_munmap((void *)(uintptr_t)in_region, in_cap);
	if (out_len < 0) {
		(void)tawc_munmap((void *)(uintptr_t)out_region, out_cap);
		return out_len;
	}
	long memfd = memfd_from_bytes("tawcroot-maps",
				      (const char *)(uintptr_t)out_region,
				      (size_t)out_len);
	(void)tawc_munmap((void *)(uintptr_t)out_region, out_cap);
	return memfd;
}

/* /proc/sys/kernel/overflow{uid,gid} shadow fd. Returns a memfd preloaded
 * with the Linux-conventional "65534\n" (documented in
 * Documentation/admin-guide/sysctl/kernel.rst). Stays in lockstep with
 * the kernel default; the value hasn't changed since the sysctl landed,
 * and uid/gid have always shared it. The `memfd_name` distinguishes
 * the two in /proc/self/fd/<fd> readlinks — "/memfd:tawcroot-overflowuid
 * (deleted)" — which is useful when reading the diagnostic output of a
 * guest that strerror()s its way through bwrap. */
static long open_proc_overflow_id_shadow(const char *memfd_name)
{
	return memfd_from_bytes(memfd_name, "65534\n", 6);
}

/* /proc/bus/pci/devices shadow fd. Returns an empty memfd — that's the
 * legitimate "no PCI devices visible" state that libpci's procfs back-
 * end is designed to handle. See the head-of-handle_openat comment for
 * why this matters (Mozilla glxtest -> WebRender disable cascade). The
 * memfd starts at offset 0 with size 0, so no write loop or lseek is
 * needed; -errno from memfd_create flows back to the guest verbatim,
 * same as the other two shadows. */
static long open_proc_bus_pci_devices_shadow(void)
{
	return memfd_from_bytes("tawcroot-pci-devices", "", 0);
}

static void realtime_now(long *sec, long *nsec)
{
	struct { long sec; long nsec; } rt = { 0, 0 };
	(void)TAWC_RAW(TAWC_SYS_clock_gettime, 0 /*CLOCK_REALTIME*/,
		       (long)&rt, 0, 0, 0, 0);
	*sec = rt.sec;
	*nsec = rt.nsec;
}

/* CLOCK_BOOTTIME as (seconds, centiseconds). Both /proc/uptime fields
 * and the /proc/stat idle line derive from this one helper — they have
 * to agree or procps computes a negative CPU usage. */
static void boottime_now(long *sec, long *cs)
{
	struct { long sec; long nsec; } bt = { 0, 0 };
	(void)TAWC_RAW(TAWC_SYS_clock_gettime, 7 /*CLOCK_BOOTTIME*/,
		       (long)&bt, 0, 0, 0, 0);
	if (bt.sec < 0) bt.sec = 0;
	*sec = bt.sec;
	*cs  = bt.nsec / 10000000;
}

static long open_proc_stat_shadow(void)
{
	long rt_sec, rt_nsec, up_sec, up_cs;
	realtime_now(&rt_sec, &rt_nsec);
	boottime_now(&up_sec, &up_cs);
	long btime = rt_sec - up_sec;
	if (btime < 1) btime = 1;
	/* USER_HZ is 100 on both supported arches. */
	long idle_ticks = up_sec * 100;

	char buf[256];
	size_t pos = 0;
	long e = 0;
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, "cpu  0 0 0 ");
	if (!e) e = tawc_str_append_dec(buf, sizeof buf, &pos, idle_ticks);
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos,
	                            " 0 0 0 0 0 0\nintr 0\nctxt 0\nbtime ");
	if (!e) e = tawc_str_append_dec(buf, sizeof buf, &pos, btime);
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos,
	                            "\nprocesses 1\nprocs_running 1\n"
	                            "procs_blocked 0\n");
	if (e) return TAWC_EFAULT;
	return memfd_from_bytes("tawcroot-stat", buf, pos);
}

/* Append "<sec>.<cs>" with the centiseconds zero-padded to two digits,
 * the fixed shape every /proc/uptime parser expects. */
static long append_secs_cs(char *buf, size_t cap, size_t *pos,
			   long sec, long cs)
{
	long e = tawc_str_append_dec(buf, cap, pos, sec);
	if (!e) e = tawc_str_append(buf, cap, pos, cs < 10 ? ".0" : ".");
	if (!e) e = tawc_str_append_dec(buf, cap, pos, cs);
	return e;
}

/* /proc/version shadow fd. Android labels the real file
 * `u:object_r:proc_version:s0`, which untrusted_app may neither read
 * nor getattr, and the denial is dontaudit'ed so logcat shows nothing.
 * LibreOffice's `oosplash` stats it once and hard-exits with
 * "ERROR: /proc not mounted" when that fails, so a plain `libreoffice
 * --version` never starts. uname(2) is unaffected, so the real kernel
 * strings are available: the synthesized file has the kernel's own
 * shape — release, builder parenthetical, compiler parenthetical,
 * version — with only the two parentheticals invented.
 * `tawcroot@android` doubles as the marker the hosted tests grep for,
 * since a test host's real /proc/version IS readable and would
 * otherwise be indistinguishable from a passthrough. */
static long open_proc_version_shadow(void)
{
	/* Linux's `new_utsname`: six __NEW_UTS_LEN+1 == 65-byte fields. */
	struct { char f[6][65]; } uts;
	memset(&uts, 0, sizeof uts);
	if (TAWC_RAW(TAWC_SYS_uname, (long)&uts, 0, 0, 0, 0, 0) < 0)
		return TAWC_EIO;
	uts.f[2][64] = 0;
	uts.f[3][64] = 0;

	char buf[320];
	size_t pos = 0;
	long e = tawc_str_append(buf, sizeof buf, &pos, "Linux version ");
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, uts.f[2]);
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos,
				    " (tawcroot@android) (tawcroot) ");
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, uts.f[3]);
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, "\n");
	if (e) return TAWC_EFAULT;
	return memfd_from_bytes("tawcroot-version", buf, pos);
}

/* /proc/uptime shadow fd. Also denied to untrusted_app; `uptime`, `w`
 * and procps in general want it. Idle is reported EQUAL to uptime,
 * matching the all-ticks-idle cpu line the /proc/stat shadow derives
 * from the same boottime_now(). */
static long open_proc_uptime_shadow(void)
{
	long sec, cs;
	boottime_now(&sec, &cs);

	char buf[96];
	size_t pos = 0;
	long e = append_secs_cs(buf, sizeof buf, &pos, sec, cs);
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, " ");
	if (!e) e = append_secs_cs(buf, sizeof buf, &pos, sec, cs);
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, "\n");
	if (e) return TAWC_EFAULT;
	return memfd_from_bytes("tawcroot-uptime", buf, pos);
}

/* /proc/loadavg shadow fd. Fixed zero loads (we cannot see the host
 * scheduler), one runnable of one, and our own pid as "last pid" —
 * every consumer treats that field as informational. */
static long open_proc_loadavg_shadow(void)
{
	char buf[96];
	size_t pos = 0;
	long e = tawc_str_append(buf, sizeof buf, &pos, "0.00 0.00 0.00 1/1 ");
	if (!e) e = tawc_str_append_dec(buf, sizeof buf, &pos,
					TAWC_RAW(TAWC_SYS_getpid,
						 0, 0, 0, 0, 0, 0));
	if (!e) e = tawc_str_append(buf, sizeof buf, &pos, "\n");
	if (e) return TAWC_EFAULT;
	return memfd_from_bytes("tawcroot-loadavg", buf, pos);
}

/* Append "<label>\t<a>\t<b>\t<c>\t<d>\n". */
static void put_id_line(char *out, size_t cap, size_t *pos, const char *label,
			const uint32_t v[4])
{
	for (const char *s = label; *s && *pos + 1 < cap; s++) out[(*pos)++] = *s;
	for (int i = 0; i < 4; i++) {
		char tmp[10];
		size_t n = 0;
		uint32_t x = v[i];
		do { tmp[n++] = (char)('0' + x % 10); x /= 10; } while (x);
		if (*pos + n + 2 >= cap) return;
		out[(*pos)++] = '\t';
		while (n) out[(*pos)++] = tmp[--n];
	}
	out[(*pos)++] = '\n';
}

/* /proc/<pid>/status with the virtual ids on its Uid:/Gid: lines, as
 * PRoot's fake_id0 shows them: procps (ps, top), htop and psutil read the
 * owner from there, and saw the Android app uid. A process's own ids come
 * from its identity; another guest process's from its beacon. Returns
 * -ENOSYS when `path` is not such a file or the pid is no tawcroot guest
 * (the caller then opens the real file). */
long tawcroot_proc_status_open(const char *path)
{
	long tid;
	const char *tail = strip_proc_pid_prefix(path, &tid);
	if (!tail || !tawc_streq(tail, "status")) return TAWC_ENOSYS;

	uint32_t uid[4], gid[4], groups[TAWC_IDENTITY_NGROUPS];
	int ng;
	if (tid < 0 || tid == tawc_getpid()) {
		tawc_identity id;
		tawcroot_identity_get(&id);
		uid[0] = id.ruid; uid[1] = id.euid; uid[2] = id.suid; uid[3] = id.fsuid;
		gid[0] = id.rgid; gid[1] = id.egid; gid[2] = id.sgid; gid[3] = id.fsgid;
		ng = id.ngroups < TAWC_IDENTITY_NGROUPS ? (int)id.ngroups
							: TAWC_IDENTITY_NGROUPS;
		for (int i = 0; i < ng; i++) groups[i] = id.groups[i];
	} else {
		uint32_t ids[4];
		ng = tawcroot_id_beacon_peer_groups((int)tid, ids, groups,
						    TAWC_IDENTITY_NGROUPS);
		if (ng < 0) return TAWC_ENOSYS;
		if (ng > TAWC_IDENTITY_NGROUPS) ng = TAWC_IDENTITY_NGROUPS;
		uid[0] = ids[0]; uid[1] = uid[2] = uid[3] = ids[1];
		gid[0] = ids[2]; gid[1] = gid[2] = gid[3] = ids[3];
	}

	long src = tawc_openat(AT_FDCWD, path, O_RDONLY | O_CLOEXEC, 0);
	if (src < 0) return src;
	const size_t cap = 16384;
	long region = maps_mmap(2 * cap);
	if (region < 0) {
		tawc_close((int)src);
		return region;
	}
	char *in = (char *)(uintptr_t)region;
	char *out = in + cap;
	size_t len = 0;
	long got;
	while (len < cap && (got = tawc_read((int)src, in + len, cap - len)) > 0)
		len += (size_t)got;
	tawc_close((int)src);

	size_t pos = 0;
	for (size_t i = 0; i < len;) {
		size_t end = i;
		while (end < len && in[end] != '\n') end++;
		if (end - i >= 4 && in[i + 1] == 'i' && in[i + 2] == 'd' &&
		    in[i + 3] == ':' && (in[i] == 'U' || in[i] == 'G')) {
			put_id_line(out, cap, &pos, in[i] == 'U' ? "Uid:" : "Gid:",
				    in[i] == 'U' ? uid : gid);
		} else if (end - i >= 7 && in[i] == 'G' && in[i + 1] == 'r' &&
			   in[i + 6] == ':' && in[i + 2] == 'o') {
			const char *label = "Groups:\t";
			for (const char *l = label; *l && pos + 1 < cap; l++)
				out[pos++] = *l;
			for (int g = 0; g < ng && pos + 12 < cap; g++) {
				char tmp[10];
				size_t d = 0;
				uint32_t x = groups[g];
				do { tmp[d++] = (char)('0' + x % 10); x /= 10; } while (x);
				while (d) out[pos++] = tmp[--d];
				out[pos++] = ' ';
			}
			if (pos < cap) out[pos++] = '\n';
		} else {
			for (size_t k = i; k <= end && k < len && pos < cap; k++)
				out[pos++] = in[k];
		}
		i = end + 1;
	}
	long memfd = memfd_from_bytes("tawcroot-status", out, pos);
	(void)tawc_munmap((void *)(uintptr_t)region, 2 * cap);
	return memfd;
}

/* Portal binds its own /proc/stat, /proc/uptime and /proc/loadavg,
 * kept live from the counters Android lets it read; the synthesizers
 * only know the clock. Open the bind's file on every route the
 * classifier accepts (absolute, /proc dirfd, /oldroot/proc). */
static long open_bound(const char *rel)
{
	for (size_t i = 0; rel && i < tawcroot_n_binds; ++i) {
		const struct tawcroot_bind *b = &tawcroot_binds[i];
		if (b->active && b->leaf[0] && tawc_streq(b->dst, rel))
			return tawc_openat(b->src_fd, b->leaf, O_RDONLY | O_CLOEXEC, 0);
	}
	return TAWC_ENOENT;
}

long tawcroot_proc_shadow_open(int kind)
{
	long bound = open_bound(kind == TAWCROOT_PROC_SHADOW_STAT ? "proc/stat"
			      : kind == TAWCROOT_PROC_SHADOW_UPTIME ? "proc/uptime"
			      : kind == TAWCROOT_PROC_SHADOW_LOADAVG ? "proc/loadavg" : 0);
	if (bound >= 0) return bound;
	switch (kind) {
	case TAWCROOT_PROC_SHADOW_TCP: return tawcroot_tcp_open(0);
	case TAWCROOT_PROC_SHADOW_TCP6: return tawcroot_tcp_open(1);
	case TAWCROOT_PROC_SHADOW_MAPS:
		return open_proc_maps_shadow();
	case TAWCROOT_PROC_SHADOW_OVERFLOWUID:
		return open_proc_overflow_id_shadow("tawcroot-overflowuid");
	case TAWCROOT_PROC_SHADOW_OVERFLOWGID:
		return open_proc_overflow_id_shadow("tawcroot-overflowgid");
	case TAWCROOT_PROC_SHADOW_PCI_DEVICES:
		return open_proc_bus_pci_devices_shadow();
	case TAWCROOT_PROC_SHADOW_STAT:
		return open_proc_stat_shadow();
	case TAWCROOT_PROC_SHADOW_VERSION:
		return open_proc_version_shadow();
	case TAWCROOT_PROC_SHADOW_UPTIME:
		return open_proc_uptime_shadow();
	case TAWCROOT_PROC_SHADOW_LOADAVG:
		return open_proc_loadavg_shadow();
	default:
		return TAWC_EINVAL;
	}
}

/* ---- metadata surfaces ------------------------------------------------
 *
 * Deliberately NOT "build the memfd and fstat it": for MAPS that would
 * read and rewrite the whole maps file on every stat, and an `ls -l
 * /proc/self` stats a lot. A procfs regular-file inode is fully
 * describable without its content — mode, one link, root-owned, size 0,
 * "now" for all three times — so synthesize the numbers directly.
 */

/* Device of the procfs mount. /proc itself is readable and statable
 * (Android's denials are per-file labels, not the mount), so one probe
 * serves the process lifetime; racing probers all store the same value.
 * Nothing in the target workloads compares st_dev, but keeping the
 * shadows on the procfs device costs one syscall total. */
static unsigned int proc_dev_major_cache, proc_dev_minor_cache;
static int proc_dev_known;

static void proc_dev_probe(void)
{
	if (proc_dev_known) return;
	struct statx sx;
	memset(&sx, 0, sizeof sx);
	if (tawc_statx(AT_FDCWD, "/proc", 0,
		     STATX_INO, &sx) != 0)
		return;
	proc_dev_major_cache = sx.stx_dev_major;
	proc_dev_minor_cache = sx.stx_dev_minor;
	proc_dev_known = 1;
}

/* A fixed per-kind inode, parked far above any real procfs number so it
 * can't collide with one the guest saw through a passthrough stat. */
static unsigned long shadow_ino(int kind)
{
	return 0x7a77c0000000UL + (unsigned long)kind;
}

long tawcroot_proc_shadow_stat(int kind, struct stat *out)
{
	if (kind <= TAWCROOT_PROC_SHADOW_NONE ||
	    kind > TAWCROOT_PROC_SHADOW_KIND_MAX)
		return TAWC_EINVAL;
	proc_dev_probe();
	long sec, nsec;
	realtime_now(&sec, &nsec);

	memset(out, 0, sizeof *out);
	out->st_dev = (__typeof__(out->st_dev))
		TAWC_MKDEV(proc_dev_major_cache, proc_dev_minor_cache);
	out->st_ino = (__typeof__(out->st_ino))shadow_ino(kind);
	out->st_mode = S_IFREG | 0444;
	out->st_nlink = 1;
	out->st_uid = 0;
	out->st_gid = 0;
	out->st_size = 0;
	out->st_blksize = 1024;
	out->st_blocks = 0;
	out->st_atim.tv_sec = sec; out->st_atim.tv_nsec = nsec;
	out->st_mtim.tv_sec = sec; out->st_mtim.tv_nsec = nsec;
	out->st_ctim.tv_sec = sec; out->st_ctim.tv_nsec = nsec;
	return 0;
}

long tawcroot_proc_shadow_statx(int kind, unsigned int mask,
				struct statx *out)
{
	if (kind <= TAWCROOT_PROC_SHADOW_NONE ||
	    kind > TAWCROOT_PROC_SHADOW_KIND_MAX)
		return TAWC_EINVAL;
	proc_dev_probe();
	long sec, nsec;
	realtime_now(&sec, &nsec);

	memset(out, 0, sizeof *out);
	out->stx_dev_major = proc_dev_major_cache;
	out->stx_dev_minor = proc_dev_minor_cache;
	out->stx_ino = shadow_ino(kind);
	out->stx_mode = (uint16_t)(S_IFREG | 0444);
	out->stx_nlink = 1;
	out->stx_uid = 0;
	out->stx_gid = 0;
	out->stx_size = 0;
	out->stx_blksize = 1024;
	out->stx_blocks = 0;
	out->stx_atime.tv_sec = sec; out->stx_atime.tv_nsec = (uint32_t)nsec;
	out->stx_mtime.tv_sec = sec; out->stx_mtime.tv_nsec = (uint32_t)nsec;
	out->stx_ctime.tv_sec = sec; out->stx_ctime.tv_nsec = (uint32_t)nsec;
	out->stx_mask = STATX_BASIC_STATS;
	/* Mount id: no backing fd for the synthetic file, but it claims to
	 * live on the procfs mount, so an O_PATH fd of /proc answers for
	 * it. Same reason the shm synthesizers fill one — systemd's
	 * chase() EUNATCHes without it. */
	if (mask & (STATX_MNT_ID | STATX_MNT_ID_UNIQUE)) {
		long pfd = tawc_openat(AT_FDCWD, "/proc",
				       O_PATH | O_DIRECTORY | O_CLOEXEC, 0);
		if (pfd >= 0) {
			tawcroot_statx_fill_mnt_id((int)pfd, 0, mask, out);
			tawc_close((int)pfd);
		}
	}
	return 0;
}

long tawcroot_proc_shadow_access(int kind, int mode)
{
	if (kind <= TAWCROOT_PROC_SHADOW_NONE ||
	    kind > TAWCROOT_PROC_SHADOW_KIND_MAX)
		return TAWC_EINVAL;
	/* The shadows are 0444 regular files: F_OK and R_OK pass, any
	 * write or execute probe is -EACCES. faccessat carries no flags
	 * and faccessat2-with-flags is already -ENOSYS'd by the handler,
	 * so there is no NOFOLLOW variant to consider. */
	if (mode & (2 /*W_OK*/ | 1 /*X_OK*/)) return TAWC_EACCES;
	return 0;
}

/* ---------- Canonical /proc names ----------
 *
 * The synthesizers key on "/proc/..." strings, but sandbox helpers reach
 * procfs other ways: relative to a /proc dirfd (bubblewrap's proc_fd:
 * openat(proc_fd, "self/mountinfo")), or through a second bind of host
 * /proc (bwrap's /oldroot/proc and /newroot/proc). Writes the
 * "/proc/..." name for those into `out` and returns its length; 0 when
 * `path` is already canonical or not procfs at all. */
long tawcroot_proc_alias(int dirfd, const char *path, char *out, size_t cap)
{
	if (path[0] == '/') {
		if (tawc_starts_with(path, "/proc/") || tawc_streq(path, "/proc"))
			return 0;
		for (size_t i = 0; i < tawcroot_n_binds; i++) {
			const struct tawcroot_bind *b = &tawcroot_binds[i];
			if (!b->active || b->leaf[0] || b->src_len != 5 ||
			    !tawc_starts_with(b->src, "/proc") || !b->dst_len)
				continue;
			const char *rest = path + 1;
			size_t k = 0;
			while (k < b->dst_len && rest[k] == b->dst[k]) k++;
			if (k < b->dst_len || (rest[k] && rest[k] != '/')) continue;
			size_t n = 0;
			if (tawc_str_append(out, cap, &n, "/proc") ||
			    tawc_str_append(out, cap, &n, rest + k))
				return 0;
			return (long)n;
		}
		return 0;
	}
	if (dirfd == AT_FDCWD || !tawcroot_could_be_proc_relative(path))
		return 0;
	long n = tawcroot_compose_fd_relative(dirfd, path, out, cap);
	if (n <= 0 || !tawc_starts_with(out, "/proc/")) return 0;
	return n;
}

/* ---------- /proc/self/mountinfo, /proc/self/mounts ----------
 *
 * Inside an emulated user or mount namespace (sandbox helpers:
 * bubblewrap, Flatpak, root's bubblewrap with no user ns), the mount table is the path view: the root plus every
 * active bind, mount(2)-made ones included. bwrap re-reads mountinfo
 * after each bind to find the mount it just made (bind-mount.c
 * parse_mountinfo) and dies when it isn't listed; Android's own table
 * names host paths the guest doesn't have. A bind's parent is the
 * innermost earlier bind holding its mountpoint, as the kernel would
 * record it.
 *
 * Outside a namespace the guest gets the table a Linux install would
 * show (session_table below), not Android's: the kernel's lists ~230
 * host mounts, calls / a read-only erofs (the system partition), /tmp a
 * tmpfs the guest never sees, and names selinuxfs, cgroups and USB
 * gadget mounts. Disk tools (df, findmnt, btop, KDE Solid, GIO) then
 * show the wrong disk or none. */

static int mount_append(char *buf, size_t cap, size_t *pos, const char *s)
{
	while (*s) {
		if (*pos + 1 >= cap) return -1;
		buf[(*pos)++] = *s++;
	}
	return 0;
}

static int mount_append_path(char *buf, size_t cap, size_t *pos,
			     const char *s, size_t len)
{
	if (*pos + 1 >= cap) return -1;
	buf[(*pos)++] = '/';
	for (size_t i = 0; i < len; i++) {
		unsigned char c = (unsigned char)s[i];
		if (c == ' ' || c == '\t' || c == '\n' || c == '\\') {
			if (*pos + 4 >= cap) return -1;
			buf[(*pos)++] = '\\';
			buf[(*pos)++] = (char)('0' + (c >> 6));
			buf[(*pos)++] = (char)('0' + ((c >> 3) & 7));
			buf[(*pos)++] = (char)('0' + (c & 7));
		} else {
			if (*pos + 1 >= cap) return -1;
			buf[(*pos)++] = (char)c;
		}
	}
	return 0;
}

static int mount_append_dec(char *buf, size_t cap, size_t *pos, unsigned v)
{
	char tmp[12];
	size_t n = 0;
	do { tmp[n++] = (char)('0' + v % 10); v /= 10; } while (v);
	if (*pos + n + 1 >= cap) return -1;
	while (n) buf[(*pos)++] = tmp[--n];
	return 0;
}

static int bind_under(const struct tawcroot_bind *outer,
		      const struct tawcroot_bind *inner)
{
	return outer->dst_len < inner->dst_len &&
	       memcmp(outer->dst, inner->dst, outer->dst_len) == 0 &&
	       inner->dst[outer->dst_len] == '/';
}

/* ---- Session table (no emulated namespace) ----
 *
 * The root plus the directory binds a Linux system would have as mount
 * points, each described by the host mount it really lives on: source,
 * type, options and st_dev major:minor (findmnt -T and stat's %m match a
 * file's st_dev against this field). Left out: Portal's file-level
 * shadows (/proc/cpuinfo, /sys/class/net, ...), which are no mount on
 * Linux, the link store and instance binds, and device-node binds under
 * /dev. Android's security labels (seclabel, context=) are dropped.
 *
 * Removable drives (drives.h) are listed too, and skipped once Android no
 * longer has them mounted. */

struct host_mount {
	unsigned maj, min;
	const char *mp;  size_t mp_len;   /* octal-escaped, as the kernel wrote it */
	const char *opts; size_t opts_len;
	const char *type; size_t type_len;
	const char *src;  size_t src_len;
	const char *sb;   size_t sb_len;
};

static const char *mi_token(const char *s, const char *end, size_t *len)
{
	const char *e = s;
	while (e < end && *e != ' ' && *e != '\n') e++;
	*len = (size_t)(e - s);
	return s;
}

static int mi_parse_dev(const char *s, size_t len, unsigned *maj, unsigned *min)
{
	unsigned a = 0, b = 0;
	size_t i = 0;
	if (!len || s[0] < '0' || s[0] > '9') return 0;
	while (i < len && s[i] >= '0' && s[i] <= '9') a = a * 10 + (unsigned)(s[i++] - '0');
	if (i >= len || s[i++] != ':') return 0;
	if (i >= len) return 0;
	while (i < len && s[i] >= '0' && s[i] <= '9') b = b * 10 + (unsigned)(s[i++] - '0');
	if (i != len) return 0;
	*maj = a; *min = b;
	return 1;
}

/* Parse one mountinfo line [s, end). */
static int mi_parse_line(const char *s, const char *end, struct host_mount *m)
{
	/* Fields: id parent maj:min root mountpoint opts [optional...] -
	 * type source superopts. */
	size_t n = 0, after_dash = 0;
	int dash = 0, dev = 0;
	m->sb = ""; m->sb_len = 0;
	while (s < end) {
		while (s < end && *s == ' ') s++;
		if (s >= end) break;
		size_t len;
		const char *tok = mi_token(s, end, &len);
		s += len;
		if (!dash) {
			if (n == 2) dev = mi_parse_dev(tok, len, &m->maj, &m->min);
			else if (n == 4) { m->mp = tok; m->mp_len = len; }
			else if (n == 5) { m->opts = tok; m->opts_len = len; }
			else if (n >= 6 && len == 1 && tok[0] == '-') dash = 1;
			n++;
			continue;
		}
		if (after_dash == 0) { m->type = tok; m->type_len = len; }
		else if (after_dash == 1) { m->src = tok; m->src_len = len; }
		else if (after_dash == 2) { m->sb = tok; m->sb_len = len; }
		after_dash++;
	}
	return dev && dash && after_dash >= 2;
}

/* Length of host `path` matched by escaped mountpoint `mp` when `mp` is
 * a component-boundary prefix of it; -1 otherwise. */
static long mi_prefix(const char *mp, size_t mp_len, const char *path)
{
	size_t i = 0, k = 0;
	while (i < mp_len) {
		char c = mp[i];
		if (c == '\\' && i + 3 < mp_len &&
		    mp[i + 1] >= '0' && mp[i + 1] <= '3') {
			c = (char)(((mp[i + 1] - '0') << 6) | ((mp[i + 2] - '0') << 3) |
				   (mp[i + 3] - '0'));
			i += 4;
		} else {
			i++;
		}
		if (path[k] != c) return -1;
		k++;
	}
	if (k == 1 && path[0] == '/') return 1;  /* "/" holds everything */
	if (path[k] && path[k] != '/') return -1;
	return (long)k;
}

/* The host mount on device maj:min holding `host_path`: the one with the
 * longest mountpoint prefix, else any on that device. */
static int mi_find(const char *buf, size_t len, unsigned maj, unsigned min,
		   const char *host_path, struct host_mount *out)
{
	const char *p = buf, *end = buf + len;
	long best = -2;
	while (p < end) {
		const char *nl = p;
		while (nl < end && *nl != '\n') nl++;
		/* Runs once per bind over Android's whole table (hundreds of
		 * lines): read the third field, maj:min, before parsing all. */
		const char *s = p;
		size_t tl = 0;
		for (int field = 0; field < 3 && s < nl; field++) {
			while (s < nl && *s == ' ') s++;
			if (field < 2) { mi_token(s, nl, &tl); s += tl; }
		}
		unsigned lmaj, lmin;
		mi_token(s, nl, &tl);
		if (!mi_parse_dev(s, tl, &lmaj, &lmin) ||
		    lmaj != maj || lmin != min) {
			p = nl + 1;
			continue;
		}
		struct host_mount m;
		if (mi_parse_line(p, nl, &m) && m.maj == maj && m.min == min) {
			long k = host_path ? mi_prefix(m.mp, m.mp_len, host_path) : -1;
			if (k > best) { best = k; *out = m; }
		}
		p = nl + 1;
	}
	return best > -2;
}

static unsigned dev_major(unsigned long long d)
{
	return (unsigned)(((d >> 8) & 0xfff) | ((d >> 32) & ~0xfffULL));
}

static unsigned dev_minor(unsigned long long d)
{
	return (unsigned)((d & 0xff) | ((d >> 12) & ~0xffULL));
}

static int opt_hidden(const char *s, size_t n)
{
	return (n == 8 && memcmp(s, "seclabel", 8) == 0) ||
	       (n > 8 && memcmp(s, "context=", 8) == 0) ||
	       (n > 10 && memcmp(s, "fscontext=", 10) == 0) ||
	       (n > 11 && memcmp(s, "defcontext=", 11) == 0) ||
	       (n > 12 && memcmp(s, "rootcontext=", 12) == 0);
}

/* Append comma-separated `opts` minus labels (and rw/ro when `skip_rw`),
 * each preceded by a comma. */
static int mount_append_opts(char *buf, size_t cap, size_t *pos,
			     const char *opts, size_t len, int skip_rw)
{
	size_t i = 0;
	while (i < len) {
		size_t j = i;
		while (j < len && opts[j] != ',') j++;
		size_t n = j - i;
		const char *o = opts + i;
		int rw = n == 2 && (memcmp(o, "rw", 2) == 0 || memcmp(o, "ro", 2) == 0);
		if (n && !opt_hidden(o, n) && !(skip_rw && rw)) {
			if (*pos + n + 2 >= cap) return -1;
			buf[(*pos)++] = ',';
			for (size_t q = 0; q < n; q++) buf[(*pos)++] = o[q];
		}
		i = j + 1;
	}
	return 0;
}

static int mount_append_n(char *buf, size_t cap, size_t *pos,
			  const char *s, size_t n)
{
	if (*pos + n + 1 >= cap) return -1;
	for (size_t i = 0; i < n; i++) buf[(*pos)++] = s[i];
	return 0;
}

/* One table line. `mp`/`mp_len` is the guest mountpoint without its
 * leading '/' (empty for the root); `hm` may be NULL (type "none"). */
static int session_line(char *buf, size_t cap, size_t *pos, int info,
			unsigned id, unsigned parent, unsigned maj, unsigned min,
			const char *mp, size_t mp_len, int ro, int is_root,
			const struct host_mount *hm)
{
	int bad = 0;
	const char *type = hm ? hm->type : "none";
	size_t type_len = hm ? hm->type_len : 4;
	const char *src = hm ? hm->src : "none";
	size_t src_len = hm ? hm->src_len : 4;
	if (info) {
		bad |= mount_append_dec(buf, cap, pos, id);
		bad |= mount_append(buf, cap, pos, " ");
		bad |= mount_append_dec(buf, cap, pos, parent);
		bad |= mount_append(buf, cap, pos, " ");
		bad |= mount_append_dec(buf, cap, pos, maj);
		bad |= mount_append(buf, cap, pos, ":");
		bad |= mount_append_dec(buf, cap, pos, min);
		bad |= mount_append(buf, cap, pos, " / ");
	} else {
		bad |= mount_append_n(buf, cap, pos, src, src_len);
		bad |= mount_append(buf, cap, pos, " ");
	}
	if (is_root) bad |= mount_append(buf, cap, pos, "/");
	else bad |= mount_append_path(buf, cap, pos, mp, mp_len);
	bad |= mount_append(buf, cap, pos, " ");
	if (!info) {
		bad |= mount_append_n(buf, cap, pos, type, type_len);
		bad |= mount_append(buf, cap, pos, " ");
	}
	bad |= mount_append(buf, cap, pos, ro ? "ro" : "rw");
	if (is_root || !hm) bad |= mount_append(buf, cap, pos, ",relatime");
	else bad |= mount_append_opts(buf, cap, pos, hm->opts, hm->opts_len, 1);
	if (info) {
		bad |= mount_append(buf, cap, pos, " - ");
		bad |= mount_append_n(buf, cap, pos, type, type_len);
		bad |= mount_append(buf, cap, pos, " ");
		bad |= mount_append_n(buf, cap, pos, src, src_len);
		bad |= mount_append(buf, cap, pos, " ");
		bad |= mount_append(buf, cap, pos, ro ? "ro" : "rw");
		if (hm) bad |= mount_append_opts(buf, cap, pos, hm->sb, hm->sb_len, 1);
		bad |= mount_append(buf, cap, pos, "\n");
	} else {
		if (hm) bad |= mount_append_opts(buf, cap, pos, hm->sb, hm->sb_len, 1);
		bad |= mount_append(buf, cap, pos, " 0 0\n");
	}
	return bad;
}

/* Whether a bind at guest `dst` is a mount point on a Linux system. */
static int session_listed(const struct tawcroot_bind *b)
{
	if (!b->active || !b->dst_len || b->leaf[0] || b->pinned ||
	    b->dst[0] == '.')
		return 0;
	if (tawc_starts_with(b->dst, "proc/") || tawc_starts_with(b->dst, "sys/") ||
	    tawc_starts_with(b->dst, "run/portal/"))
		return 0;
	if (tawc_starts_with(b->dst, "dev/"))
		return tawc_streq(b->dst, "dev/shm") || tawc_streq(b->dst, "dev/pts") ||
		       tawc_streq(b->dst, "dev/mqueue") ||
		       tawc_streq(b->dst, "dev/hugepages");
	return 1;
}

/* The host mount at exactly `path` (the last one, which is on top). */
static int mi_find_at(const char *buf, size_t len, const char *path,
		      struct host_mount *out)
{
	const char *p = buf, *end = buf + len;
	long path_len = (long)tawc_strlen(path);
	int found = 0;
	while (p < end) {
		const char *nl = p;
		while (nl < end && *nl != '\n') nl++;
		struct host_mount m;
		if (mi_parse_line(p, nl, &m) &&
		    mi_prefix(m.mp, m.mp_len, path) == path_len) {
			*out = m;
			found = 1;
		}
		p = nl + 1;
	}
	return found;
}

/* Append the removable drives; `list` has TAWCROOT_DRIVES_MAX bytes. */
static int session_drives(char *buf, size_t cap, size_t *pos, int info,
			  unsigned next, unsigned parent, char *list,
			  const char *hbuf, size_t hlen)
{
	struct tawcroot_drive d;
	int bad = 0;
	for (char *at = tawcroot_drives_read(list); !bad && tawcroot_drives_next(&at, &d);) {
		struct host_mount hm;
		if (!mi_find_at(hbuf, hlen, d.device_mount, &hm)) continue;
		int ro = hm.opts_len >= 2 && memcmp(hm.opts, "ro", 2) == 0;
		bad = session_line(buf, cap, pos, info, next++, parent, hm.maj, hm.min,
				   d.guest, tawc_strlen(d.guest), ro, 0, &hm);
	}
	return bad;
}

__attribute__((noinline)) static long session_table(int info)
{
	long src = tawc_openat(AT_FDCWD, "/proc/self/mountinfo",
			       O_RDONLY | O_CLOEXEC, 0);
	long in_region = -1;
	size_t in_cap = 0;
	long in_len = 0;
	if (src >= 0) {
		in_len = read_all_growable((int)src, &in_region, &in_cap);
		tawc_close((int)src);
		if (in_len < 0) { in_len = 0; in_region = -1; }
	}
	const char *hbuf = in_region >= 0 ? (const char *)(uintptr_t)in_region : "";

	size_t cap = (size_t)TAWCROOT_MAX_BINDS * 1024 + 16384;
	long map = maps_mmap(cap);
	if (map < 0) {
		if (in_region >= 0) tawc_munmap((void *)(uintptr_t)in_region, in_cap);
		return map;
	}
	char *buf = (char *)map;
	size_t pos = 0;
	int bad = 0;
	/* Mount ids as a booted system numbers them; parents by index. The
	 * id array and the drives file live at the end of the mapping
	 * (signal-stack budget). */
	enum { ROOT_ID = 21 };
	size_t tail_bytes = (size_t)TAWCROOT_MAX_BINDS * sizeof(unsigned) + TAWCROOT_DRIVES_MAX;
	cap -= tail_bytes;
	char *drives = buf + cap;
	unsigned *ids = (unsigned *)(void *)(drives + TAWCROOT_DRIVES_MAX);

	struct stat st;
	struct host_mount hm;
	unsigned maj = 0, min = 0;
	int have = 0;
	if (TAWC_RAW(TAWC_SYS_fstat, tawcroot_rootfs_fd, (long)&st, 0, 0, 0, 0) == 0) {
		maj = dev_major((unsigned long long)st.st_dev);
		min = dev_minor((unsigned long long)st.st_dev);
		have = mi_find(hbuf, (size_t)in_len, maj, min,
			       tawcroot_rootfs_host_path, &hm);
	}
	bad |= session_line(buf, cap, &pos, info, ROOT_ID, 1, maj, min, "", 0,
			    tawcroot_root_ro, 1, have ? &hm : 0);

	unsigned next = ROOT_ID + 1;
	for (size_t i = 0; i < tawcroot_n_binds && !bad; i++) {
		const struct tawcroot_bind *b = &tawcroot_binds[i];
		ids[i] = 0;
		if (!session_listed(b)) continue;
		ids[i] = next++;
		unsigned parent = ROOT_ID;
		size_t best = 0;
		for (size_t j = 0; j < i; j++) {
			const struct tawcroot_bind *o = &tawcroot_binds[j];
			if (ids[j] && o->dst_len > best && bind_under(o, b)) {
				best = o->dst_len;
				parent = ids[j];
			}
		}
		maj = min = 0;
		have = 0;
		if (b->src_fd >= 0 &&
		    TAWC_RAW(TAWC_SYS_fstat, b->src_fd, (long)&st, 0, 0, 0, 0) == 0) {
			maj = dev_major((unsigned long long)st.st_dev);
			min = dev_minor((unsigned long long)st.st_dev);
			have = mi_find(hbuf, (size_t)in_len, maj, min,
				       b->src_len ? b->src : 0, &hm);
		}
		bad |= session_line(buf, cap, &pos, info, ids[i], parent, maj, min,
				    b->dst, b->dst_len, b->read_only, 0,
				    have ? &hm : 0);
		/* Host /dev's pseudo-terminal and message-queue filesystems
		 * are visible through a /dev bind, so they are mounts here
		 * too (a Linux /dev/pts is always listed). */
		if (b->src_len != 4 || !tawc_streq(b->src, "/dev") || !in_len) continue;
		static const char *const subs[] = { "pts", "mqueue" };
		for (size_t s = 0; s < 2 && !bad; s++) {
			int bound = 0;
			for (size_t j = 0; j < tawcroot_n_binds; j++) {
				const struct tawcroot_bind *o = &tawcroot_binds[j];
				if (o->active && o->dst_len == b->dst_len + 1 + tawc_strlen(subs[s]) &&
				    memcmp(o->dst, b->dst, b->dst_len) == 0 &&
				    o->dst[b->dst_len] == '/' &&
				    tawc_streq(o->dst + b->dst_len + 1, subs[s]))
					bound = 1;
			}
			if (bound) continue;
			const char *p = hbuf, *end = hbuf + in_len;
			while (p < end) {
				const char *nl = p;
				while (nl < end && *nl != '\n') nl++;
				struct host_mount m;
				size_t sl = tawc_strlen(subs[s]);
				if (mi_parse_line(p, nl, &m) && m.mp_len == 5 + sl &&
				    memcmp(m.mp, "/dev/", 5) == 0 &&
				    memcmp(m.mp + 5, subs[s], sl) == 0) {
					char sub[256];
					size_t n = 0;
					if (tawc_str_append(sub, sizeof sub, &n, b->dst) ||
					    tawc_str_append(sub, sizeof sub, &n, "/") ||
					    tawc_str_append(sub, sizeof sub, &n, subs[s]))
						break;
					bad |= session_line(buf, cap, &pos, info, next++, ids[i],
							    m.maj, m.min, sub, n, 0, 0, &m);
					break;
				}
				p = nl + 1;
			}
		}
	}
	if (!bad)
		bad = session_drives(buf, cap, &pos, info, next, ROOT_ID, drives,
				     hbuf, (size_t)in_len);
	if (in_region >= 0) tawc_munmap((void *)(uintptr_t)in_region, in_cap);
	long fd = bad ? TAWC_ENOMEM
		      : memfd_from_bytes(info ? "tawcroot-mountinfo" : "tawcroot-mounts",
					 buf, pos);
	tawc_munmap(buf, cap + tail_bytes);
	return fd;
}

long tawcroot_proc_mounts_open_at(int host_fd, const char *rel)
{
	size_t n = tawc_strlen(rel);
	if (n > 200 ||
	    !((n >= 6 && memcmp(rel + n - 6, "mounts", 6) == 0) ||
	      (n >= 9 && memcmp(rel + n - 9, "mountinfo", 9) == 0)))
		return TAWC_ENOSYS;
	for (size_t i = 0; i < tawcroot_n_binds; i++) {
		const struct tawcroot_bind *b = &tawcroot_binds[i];
		if (!b->active || b->leaf[0] || b->src_fd != host_fd ||
		    b->src_len != 5 || !tawc_starts_with(b->src, "/proc"))
			continue;
		char path[256];
		size_t k = 0;
		if (tawc_str_append(path, sizeof path, &k, "/proc/") ||
		    tawc_str_append(path, sizeof path, &k, rel))
			return TAWC_ENOSYS;
		return tawcroot_proc_mounts_open(path);
	}
	return TAWC_ENOSYS;
}

long tawcroot_proc_mounts_open(const char *path)
{
	long tid = -1;
	const char *tail = tawc_streq(path, "/proc/mounts")
		? "mounts" : strip_proc_pid_prefix(path, &tid);
	if (!tail) return TAWC_ENOSYS;
	int info = tawc_streq(tail, "mountinfo");
	if (!info && !tawc_streq(tail, "mounts")) return TAWC_ENOSYS;
	/* Outside an emulated namespace every guest process shares the
	 * session view, so any guest pid's table is this one. */
	if (!(tawcroot_namespace.user || tawcroot_namespace.mnt))
		return session_table(info);
	if (!resolve_mine(tid)) return TAWC_ENOSYS;

	size_t cap = (size_t)TAWCROOT_MAX_BINDS * 640 + 256;
	long map = maps_mmap(cap);
	if (map < 0) return map;
	char *buf = (char *)map;
	size_t pos = 0;
	int bad = 0;
	const char *root_opt = tawcroot_root_ro ? "ro" : "rw";
	if (info) {
		bad |= mount_append(buf, cap, &pos, "1 0 0:1 / / ");
		bad |= mount_append(buf, cap, &pos, root_opt);
		bad |= mount_append(buf, cap, &pos, ",relatime - rootfs rootfs ");
	} else {
		bad |= mount_append(buf, cap, &pos, "rootfs / rootfs ");
	}
	bad |= mount_append(buf, cap, &pos, root_opt);
	bad |= mount_append(buf, cap, &pos, info ? "\n" : " 0 0\n");
	for (size_t i = 0; i < tawcroot_n_binds && !bad; i++) {
		const struct tawcroot_bind *b = &tawcroot_binds[i];
		if (!b->active || !b->dst_len) continue;
		const char *opt = b->read_only ? "ro" : "rw";
		int proc = b->src_len == 5 && tawc_starts_with(b->src, "/proc");
		const char *fs = proc ? "proc" : "none";
		if (info) {
			unsigned parent = 1;
			size_t best = 0;
			for (size_t j = 0; j < i; j++) {
				const struct tawcroot_bind *o = &tawcroot_binds[j];
				if (o->active && o->dst_len > best && bind_under(o, b)) {
					best = o->dst_len;
					parent = (unsigned)j + 2;
				}
			}
			bad |= mount_append_dec(buf, cap, &pos, (unsigned)i + 2);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append_dec(buf, cap, &pos, parent);
			bad |= mount_append(buf, cap, &pos, " 0:");
			bad |= mount_append_dec(buf, cap, &pos, (unsigned)i + 2);
			bad |= mount_append(buf, cap, &pos, " / ");
			bad |= mount_append_path(buf, cap, &pos, b->dst, b->dst_len);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append(buf, cap, &pos, opt);
			bad |= mount_append(buf, cap, &pos, ",relatime - ");
			bad |= mount_append(buf, cap, &pos, fs);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append(buf, cap, &pos, fs);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append(buf, cap, &pos, opt);
			bad |= mount_append(buf, cap, &pos, "\n");
		} else {
			bad |= mount_append(buf, cap, &pos, fs);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append_path(buf, cap, &pos, b->dst, b->dst_len);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append(buf, cap, &pos, fs);
			bad |= mount_append(buf, cap, &pos, " ");
			bad |= mount_append(buf, cap, &pos, opt);
			bad |= mount_append(buf, cap, &pos, " 0 0\n");
		}
	}
	long fd = bad ? TAWC_ENOMEM
		      : memfd_from_bytes(info ? "tawcroot-mountinfo" : "tawcroot-mounts",
					 buf, pos);
	tawc_munmap(buf, cap);
	return fd;
}
