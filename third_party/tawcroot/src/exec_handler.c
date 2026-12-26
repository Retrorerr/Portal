/* SIGSYS-handler-side execve interception. See include/exec_handler.h.
 *
 * Async-signal-safe; uses raw_sys.h for every syscall. */

#include <stddef.h>
#include <stdint.h>
#include <sys/stat.h>

#include "errno_neg.h"
#include "exec_handler.h"
#include "exec_state.h"
#include "identity.h"
#include "io.h"
#include "lane.h"
#include "linkstore.h"
#include "loader_elf.h"
#include "loader_exec.h"
#include "loader_map.h"
#include "path.h"
#include "proc_shadow.h"
#include "raw_sys.h"
#include "shm.h"
#include "tawc_string.h"
#include "tawc_uapi.h"


/* Most title bytes commit() reserves: path (16 KB) + argv (64 KB) +
 * shebang-expansion slack. Matches proctitle.c's bounce sizing. */
#define EXEC_TITLE_MAX  ((16 + 64 + 4) * 1024)

/* Filler for the reserved bytes: a string of any length up to this one
 * is a suffix of it, so commit() needs no memory of its own. */
#define EXEC_TITLE_PAD  4096
static const char title_pad[EXEC_TITLE_PAD] = {
	[0 ... EXEC_TITLE_PAD - 2] = ' ',
};

/* The reserve behind tawcroot_exec_alloc. Untouched it is only address
 * space. 16 KiB is the largest page size. */
#define RESERVE_PAGE  (16 * 1024)
#define RESERVE_BYTES (2 * 1024 * 1024)
static struct {
	int holder;      /* the thread using it, 0 for none */
	size_t used;
	_Alignas(RESERVE_PAGE) unsigned char bytes[RESERVE_BYTES];
} reserve __attribute__((aligned(RESERVE_PAGE)));

/* Threads and posix_spawn children share the reserve, a forked child has a
 * copy: that one starts out empty, or a holder that exists only in the parent
 * would keep it locked for good. */
static int reserve_lock(void)
{
	int self = (int)TAWC_RAW(TAWC_SYS_gettid, 0, 0, 0, 0, 0, 0);
	if (__atomic_load_n(&reserve.holder, __ATOMIC_ACQUIRE) == self) return 1;
	(void)TAWC_RAW(TAWC_SYS_madvise, (long)&reserve, sizeof reserve,
		       18 /* MADV_WIPEONFORK, Linux 4.14 */, 0, 0, 0);
	for (int tries = 0; tries < 100000; tries++) {
		int holder = 0;
		if (__atomic_compare_exchange_n(&reserve.holder, &holder, self, 0,
						__ATOMIC_ACQUIRE, __ATOMIC_ACQUIRE))
			return 1;
		/* A child killed halfway never lets go. */
		if (TAWC_RAW(TAWC_SYS_kill, holder, 0, 0, 0, 0, 0) == TAWC_ESRCH &&
		    __atomic_compare_exchange_n(&reserve.holder, &holder, self, 0,
						__ATOMIC_ACQUIRE, __ATOMIC_ACQUIRE)) {
			(void)TAWC_RAW(TAWC_SYS_madvise, (long)reserve.bytes,
				       RESERVE_BYTES, 4 /* MADV_DONTNEED */, 0, 0, 0);
			reserve.used = 0;
			return 1;
		}
		(void)TAWC_RAW(TAWC_SYS_sched_yield, 0, 0, 0, 0, 0, 0);
	}
	return 0;
}

long tawcroot_exec_alloc(size_t bytes)
{
	long mapping = tawc_mmap(0, bytes,
		TAWC_MM_PROT_READ | TAWC_MM_PROT_WRITE,
		TAWC_MM_MAP_PRIVATE | TAWC_MM_MAP_ANON, -1, 0);
	if (mapping != TAWC_ENOMEM) return mapping;
	/* Whole pages, so that freeing leaves them zeroed. */
	bytes = (bytes + RESERVE_PAGE - 1) & ~(size_t)(RESERVE_PAGE - 1);
	if (bytes > RESERVE_BYTES || !reserve_lock()) return TAWC_ENOMEM;
	if (bytes > RESERVE_BYTES - reserve.used) {
		if (!reserve.used)
			__atomic_store_n(&reserve.holder, 0, __ATOMIC_RELEASE);
		return TAWC_ENOMEM;
	}
	void *memory = reserve.bytes + reserve.used;
	reserve.used += bytes;
	return (long)memory;
}

int tawcroot_exec_is_reserve(const void *memory)
{
	const unsigned char *at = memory;
	return at >= reserve.bytes && at < reserve.bytes + RESERVE_BYTES;
}

void tawcroot_exec_free(void *memory, size_t bytes)
{
	if (!tawcroot_exec_is_reserve(memory)) {
		(void)tawc_munmap(memory, bytes);
		return;
	}
	reserve.used = (size_t)((unsigned char *)memory - reserve.bytes);
	(void)TAWC_RAW(TAWC_SYS_madvise, (long)memory,
		       (long)(RESERVE_BYTES - reserve.used),
		       4 /* MADV_DONTNEED */, 0, 0, 0);
	if (!reserve.used)
		__atomic_store_n(&reserve.holder, 0, __ATOMIC_RELEASE);
}

struct prepare_scratch {
	struct tawc_loader_image image;
	const char *bind_src[TAWCROOT_EXEC_STATE_MAX_BINDS];
	const char *bind_dst[TAWCROOT_EXEC_STATE_MAX_BINDS];
	unsigned char bind_ro[TAWCROOT_EXEC_STATE_MAX_BINDS];
	uint32_t bind_fd[TAWCROOT_EXEC_STATE_MAX_BINDS];
	char shm_names[TAWCROOT_EXEC_STATE_MAX_SHM][TAWCROOT_SHM_NAME_MAX + 1];
	const char *shm_name[TAWCROOT_EXEC_STATE_MAX_SHM];
	int shm_fd[TAWCROOT_EXEC_STATE_MAX_SHM];
	char executable_path[16 * 1024];
	char host_path[16 * 1024];
};

/* Validate an exec-probe fd the way execve(2) would validate the file:
 * directories, other non-regular files and files with no execute bit
 * at all are EACCES. The O_RDONLY open alone passes for mode-644
 * files and directories, and by the time the loader discovers the
 * problem (post-execveat) the calling program is already gone — `bash
 * -c /etc` must get a clean error, not a destroyed shell. */
static long probe_check_executable(int fd, unsigned *mode)
{
	struct stat st;
	long sr = TAWC_RAW(TAWC_SYS_fstat, fd, (long)&st, 0, 0, 0, 0);
	if (sr < 0) return sr;
	if (!S_ISREG(st.st_mode)) return TAWC_EACCES;
	if ((st.st_mode & (S_IXUSR | S_IXGRP | S_IXOTH)) == 0)
		return TAWC_EACCES;
	if (mode) *mode = st.st_mode;
	return 0;
}


/* Require the file at `fd` to parse as an ET_EXEC/ET_DYN ELF for this
 * machine. A wrong-arch / malformed / too-short file is -ENOEXEC, which
 * is what the kernel returns and what makes a shell fall back to `sh
 * file`. */
static long classify_elf(int fd, struct tawc_loader_image *img)
{
	uint8_t ebuf[sizeof(tawc_elf64_ehdr)];
	long n = tawc_pread64(fd, ebuf, sizeof ebuf, 0);
	if (n != (long)sizeof ebuf) return TAWC_ENOEXEC;
	if (tawc_loader_parse_ehdr(ebuf, sizeof ebuf, img) != 0)
		return TAWC_ENOEXEC;  /* bad magic / class / unknown machine */
	/* The parser accepts both supported machines (its unit tests are
	 * cross-arch); the RUN decision is ours. Without this, an x86_64
	 * binary in an aarch64 rootfs passes the probe and the loader
	 * jumps into foreign code post-commit — SIGILL instead of the
	 * kernel-shaped ENOEXEC a shell needs for its fallback. */
	if (img->e_machine != TAWC_EM_HOST) return TAWC_ENOEXEC;
	if (img->e_type != TAWC_ET_EXEC && img->e_type != TAWC_ET_DYN)
		return TAWC_ENOEXEC;
	return 0;
}

/* Classify whether the open file is something the loader can actually
 * run, BEFORE the execveat commit point. Without this, problems the
 * loader only discovers post-commit (a `chmod +x`'d text file, a
 * shebang whose interpreter is missing, a wrong-arch ELF) kill the
 * calling program with a loader exit code instead of returning a clean
 * execve errno. Resolves the shebang chain the same way the kernel and
 * loader_exec.c do; the final file must be a valid ELF.
 *
 * Note: a narrow TOCTOU window remains (the file could be replaced
 * between this probe and the child's open), same as for the existing
 * executable-bit probe — but that window is far narrower than the
 * always-dies-post-commit behaviour it replaces.
 *
 * `title_extra` accumulates the bytes the loader's shebang resolution
 * will PREPEND to argv (interpreter path + optional shebang arg, per
 * level), so the proctitle can reserve arg-region space for them. */
static long classify_loadable(int fd, int depth, size_t *title_extra,
                             struct tawc_loader_image *img)
{
	if (depth > TAWC_SHEBANG_MAX_DEPTH) return TAWC_ELOOP;

	uint8_t magic[2];
	long n = tawc_pread64(fd, magic, 2, 0);
	if (n < 0) return n;
	char line[TAWC_SHEBANG_BUF];
	const char *interp = 0;
	const char *sarg = 0;
	if (n < 2 || !(magic[0] == '#' && magic[1] == '!')) {
		/* A foreign-arch ELF runs under its binfmt interpreter;
		 * without one installed it stays the kernel's ENOEXEC. */
		interp = tawcroot_foreign_elf_interp(fd);
		if (!interp) return classify_elf(fd, img);
	} else {
		/* Shebang: parse the line, open the interpreter through the
		 * view, require it executable, and recurse. */
		long pe = tawcroot_shebang_read(fd, line, sizeof line, &interp, &sarg);
		if (pe < 0) return pe;
	}
	*title_extra += tawc_strlen(interp) + 1;
	if (sarg) *title_extra += tawc_strlen(sarg) + 1;

	long ifd = tawcroot_open_in_view(interp);
	if (ifd < 0) return ifd;  /* missing interpreter → ENOENT, etc. */
	long ck = probe_check_executable((int)ifd, NULL);
	if (ck == 0) ck = classify_loadable((int)ifd, depth + 1, title_extra, img);
	tawc_close((int)ifd);
	return ck;
}

static long prepare(const char *path, int argc,
                                   const char *const *argv,
	                                   const char *const *envp, int *executable_fd,
                                       uint64_t *lane_mask,
                                       struct prepare_scratch *scratch)
{
	if (!path || !argv || !envp || argc < 0) return TAWC_EINVAL;

	/* execve("/proc/self/exe", …): the kernel-level link points at
	 * libtawcroot.so, which the loader would then try to map over the
	 * running tawcroot image (LOADER_FAIL 68). Substitute the stashed
	 * guest exe path — the same synthesis readlinkat performs — so the
	 * guest re-execs the binary it believes it is running. Load-bearing
	 * for busybox's standalone-shell mode (Debian's config), where ash
	 * runs nearly every applet via a /proc/self/exe re-exec. */
	if (tawcroot_guest_exe_path_len > 0 && tawcroot_is_proc_self_exe(path))
		path = tawcroot_guest_exe_path;

	/* (1) Probe the guest binary so failures surface as a clean -errno
	 * to the guest rather than a phantom-process exit later. In rootfs
	 * mode (tawcroot_rootfs_fd set) the path is guest-relative; route
	 * the probe through the translator so we open inside the view.
	 * In legacy --exec-via-handler mode (no rootfs) the path is a
	 * host-fs path, opened directly. */
	size_t title_extra = 0;
	unsigned int setid_mode = 0;
	{
		long probe = tawcroot_open_in_view(path);
		if (probe < 0) return probe;
		unsigned mode = 0;
		long ck = probe_check_executable((int)probe, &mode);
		/* Classify the binary (ELF / shebang chain) before the commit
		 * so a non-ELF non-script, a missing shebang interpreter, or a
		 * wrong-arch ELF returns a clean errno to the guest instead of
		 * killing it with a loader exit code post-execveat. */
		if (ck == 0) ck = classify_loadable((int)probe, 0, &title_extra, &scratch->image);
		if (ck == 0) {
			unsigned char magic[4];
			if (TAWC_RAW(TAWC_SYS_pread64, probe, (long)magic, 4, 0, 0, 0) == 4 &&
			    magic[0] == 0x7f && magic[1] == 'E' && magic[2] == 'L' && magic[3] == 'F')
				setid_mode = mode & 06000;
		}
		if (ck < 0) { tawc_close((int)probe); return ck; }
		/* Pin the executable across our internal exec, even when the
		 * caller used a CLOEXEC /proc/self/fd path (fexecve). */
		*executable_fd = (int)probe;
		long flags = tawc_fcntl((int)probe, F_SETFD, 0);
		if (flags < 0) return flags;
	}

	/* The program can start. Take a fast core now, so that the rest of
	 * this runs there too. */
	*lane_mask = tawcroot_lane_enter_exec();

	/* (2) Create a non-CLOEXEC memfd. !CLOEXEC is required so the fd
	 * survives the upcoming execveat into our own re-exec. */
	long mfd = tawc_memfd_create("tawcroot-exec-state", 0);
	if (mfd < 0) return TAWC_EFAULT;

	/* (3) Build the exec_state. When tawcroot has a rootfs view set
	 * up (production -r mode), capture rootfs path + bind specs +
	 * guest_exe so --exec-child can re-establish the view in the new
	 * tawcroot incarnation. Without these, the new process would run
	 * handler-less and against the host filesystem — guest's
	 * post-exec syscalls would either crash (no SIGSYS handler) or
	 * route to host paths (no rootfs_fd). */
	const char **bind_src_arr = scratch->bind_src;
	const char **bind_dst_arr = scratch->bind_dst;
	unsigned char *bind_ro_arr = scratch->bind_ro;
	uint32_t *bind_fd_arr = scratch->bind_fd;
	char (*shm_name_buf)[TAWCROOT_SHM_NAME_MAX + 1] = scratch->shm_names;
	const char **shm_name_arr = scratch->shm_name;
	int *shm_fd_arr = scratch->shm_fd;
	tawcroot_exec_state_extras extras = { 0 };
	extras.executable_fd_plus_one = (uint32_t)*executable_fd + 1;
	extras.lane_mask = *lane_mask;
	extras.lane_fd_plus_one = tawcroot_lane_fd_plus_one();
	extras.lane_parallel = tawcroot_lane_parallel();
	extras.kern_root_fd_plus_one  = (uint32_t)(tawcroot_pseudo_root_get() + 1);

	/* Virtual identity survives execve (fork inherits it for free;
	 * exec must ferry it — a dropped sshd session exec'ing the user's
	 * shell must not come back as fake root). Carried in both rootfs
	 * and legacy --exec-via-handler modes. */
	tawc_identity ident_snap;
	tawcroot_identity_get(&ident_snap);
	/* Set-id is virtual only: Android UID/SELinux remain unchanged.
	 * Guest files have no independent host owners; privileged ELF files
	 * belong to virtual root. Never apply set-id to interpreter scripts. */
	if (setid_mode & 04000) ident_snap.euid = ident_snap.suid = ident_snap.fsuid = 0;
	if (setid_mode & 02000) ident_snap.egid = ident_snap.sgid = ident_snap.fsgid = 0;
	extras.identity = &ident_snap;
	extras.namespaces = &tawcroot_namespace;

	if (tawcroot_rootfs_fd >= 0 && tawcroot_rootfs_host_path_len > 0) {
		extras.rootfs_host = tawcroot_rootfs_host_path;
		/* /proc/self/exe names the opened file, not the source fd path
		 * that may disappear at exec. AT_EXECFN still uses `path`. */
		char *executable_path = scratch->executable_path;
		long resolved = tawcroot_fd_to_guest_abs(*executable_fd,
			executable_path, sizeof scratch->executable_path);
		/* $ORIGIN belongs to the executable's guest name, not the
		 * directory containing the emulated hardlink's backing inode. */
		char token[TAWCROOT_LINK_TOKEN_MAX];
		long host = tawcroot_proc_fd_to_host_path(*executable_fd,
			scratch->host_path, sizeof scratch->host_path);
		if (host > 0 && tawcroot_link_host_path_token(scratch->host_path, token, sizeof token))
			resolved = tawcroot_path_guest_name(path, executable_path, sizeof scratch->executable_path);
		extras.guest_exe = resolved >= 0 ? executable_path : path;
		/* Hardlink-emulation store: ferry the ORIGINAL store path.
		 * Deriving from rootfs_host in the child would be wrong
		 * after a guest chroot (rootfs_host is then the chrooted
		 * root, not the store's sibling). */
		extras.store_host = tawcroot_store_host_path_len > 0
			? tawcroot_store_host_path : (const char *)0;
		/* Source host paths come straight off the bind table.
		 * Earlier revisions recovered them via readlinkat
		 * /proc/self/fd/<src_fd>, which broke once gpgme's fork-child
		 * closefrom() raced against the recovery readlink — keeping
		 * the strings around makes the dependency on a live src_fd
		 * disappear.
		 *
		 * No lock needed for the bind-table snapshot itself: the
		 * append-only contract is no longer strictly true (chroot
		 * mutates `active` and rewrites `dst` in place for
		 * surviving binds), but a re-anchor only runs when the
		 * guest issues `chroot()` — chroot is itself trapped, so a
		 * concurrent execve trap on another thread would have to
		 * race AGAINST chroot mid-rewrite. The window is microseconds
		 * and there's no realistic workload that issues chroot from
		 * one thread while another execs (pacman 6.x's chroot is
		 * single-threaded, post-startup). shm by contrast is mutated
		 * by the guest at runtime (shm_open / shm_unlink
		 * interception), so its snapshot needs the export lock.
		 *
		 * Inactive binds (deactivated by chroot when they fell
		 * outside the new view) are SKIPPED here. Their src_fd
		 * stays reserved in the parent, but their dst was cleared
		 * to ""; passing them to --exec-child would trip
		 * tawcroot_path_add_bind's empty-dst -EINVAL. */
		/* Only the binds listed below may cross the re-exec with
		 * their anchors; a retired one's fd closes at exec. */
		tawcroot_path_retire_inactive_bind_fds();
		uint32_t nb = 0;
		for (size_t i = 0; i < tawcroot_n_binds; i++) {
			if (!tawcroot_binds[i].active) continue;
			bind_src_arr[nb] = tawcroot_binds[i].exec_src[0]
				? tawcroot_binds[i].exec_src : tawcroot_binds[i].src;
			bind_dst_arr[nb] = tawcroot_binds[i].dst;
			/* A canonical source (the kernel's own path, not a
			 * borrowed or pseudo /proc fd) lets the child skip
			 * re-resolving it. */
			const struct tawcroot_bind *bb = &tawcroot_binds[i];
			unsigned char fl = bb->read_only
				? TAWCROOT_BIND_FLAG_RO : 0;
			if (!bb->exec_src[0] && bb->src_len > 0 &&
			    bb->src[0] == '/' &&
			    !tawc_starts_with(bb->src, "/proc/"))
				fl |= bb->leaf[0] ? TAWCROOT_BIND_FLAG_CANON_FILE
						  : TAWCROOT_BIND_FLAG_CANON_DIR;
			bind_ro_arr[nb]  = fl;
			/* The inheritable anchor of a canonical source goes
			 * by number; the child adopts it (exec_state v15).
			 * Any other (a borrowed /proc/<pid>/fd source) is
			 * re-opened by the child, so its anchor must not
			 * cross the exec: close-on-exec, once. */
			bind_fd_arr[nb] = 0;
			if (bb->inherit && bb->src_fd >= 0 &&
			    (fl & (TAWCROOT_BIND_FLAG_CANON_FILE |
				   TAWCROOT_BIND_FLAG_CANON_DIR)))
				bind_fd_arr[nb] = (uint32_t)bb->src_fd + 1;
			else if (bb->inherit) {
				tawcroot_binds[i].inherit = 0;
				if (bb->src_fd >= 0)
					(void)tawc_fcntl(bb->src_fd, F_SETFD,
							 FD_CLOEXEC);
			}
			nb++;
		}
		extras.n_binds  = nb;
		extras.bind_src = bind_src_arr;
		extras.bind_dst = bind_dst_arr;
		extras.bind_ro  = bind_ro_arr;
		extras.bind_fd_plus_one = bind_fd_arr;
		extras.root_ro  = (uint32_t)tawcroot_root_ro;

		/* /dev/shm name table. The internal memfds are non-CLOEXEC
		 * and survive execveat as the same fd numbers, so the new
		 * tawcroot just re-registers (name, fd) without re-creating
		 * any kernel-side memfd object. Snapshot under one lock so
		 * concurrent shm ops on other threads can't shift indices
		 * mid-export. */
		size_t shm_n = tawcroot_shm_export_all(
			shm_name_buf, shm_fd_arr,
			TAWCROOT_EXEC_STATE_MAX_SHM);
		for (size_t i = 0; i < shm_n; i++)
			shm_name_arr[i] = shm_name_buf[i];
		extras.n_shm    = (uint32_t)shm_n;
		extras.shm_name = shm_name_arr;
		extras.shm_fd   = shm_fd_arr;
	}

	/* Proctitle: sizes the re-exec'd process's kernel arg region so
	 * proctitle.c's in-place rewrite fits the final cmdline EXACTLY.
	 * The loader installs (post-shebang) eff_argv, whose NUL-joined
	 * byte count is:
	 *   shebang:     interp/arg prepends (title_extra) + path +
	 *                argv[1..]  (binfmt_script drops caller argv[0])
	 *   non-shebang: argv[0] + argv[1..]  ("" when argc == 0)
	 * The execve argv also carries "--exec-child <fd>", so the title
	 * is shrunk by that protocol overhead; the region then comes out
	 * at exactly the target size and the rewrite leaves no trailing
	 * NUL slack (matters to pkill -fx and anything reading cmdline
	 * byte-exactly). Cmdlines shorter than the overhead keep a few
	 * trailing NULs — nothing to shrink below the protocol args.
	 * Only the length is carried: commit() fills the region with
	 * blanks, visible only in the µs between the execve and the
	 * loader's rewrite, or if the loader dies mid-bootstrap. */
	{
		char fdtmp[24];
		int fdlen = tawc_int_to_str(fdtmp, sizeof fdtmp, (int)mfd);
		if (fdlen <= 0) fdlen = 1;
		size_t overhead = sizeof "--exec-child" + (size_t)fdlen + 1;

		size_t want = 0;   /* exact NUL-joined eff_argv byte count */
		for (int i = 1; i < argc && argv[i]; i++)
			want += tawc_strlen(argv[i]) + 1;
		if (title_extra > 0)
			want += title_extra + tawc_strlen(path) + 1;
		else
			want += (argc > 0 ? tawc_strlen(argv[0]) : 0) + 1;

		size_t title = want > overhead + 1 ? want - overhead : 1;
		if (title > EXEC_TITLE_MAX) title = EXEC_TITLE_MAX;
		extras.title_bytes = (uint32_t)title;
	}

	size_t state_size = tawcroot_exec_state_estimate_bytes(path, argc,
	                                                       argv, envp, &extras);
	long state_map = tawcroot_exec_alloc(state_size);
	if (tawc_loader_mmap_is_err((uintptr_t)state_map)) {
		tawc_close((int)mfd);
		return state_map;
	}
	uint8_t *state_buf = (uint8_t *)(uintptr_t)state_map;
	long w = tawcroot_exec_state_write(state_buf, state_size,
	                                   path, argc, argv, envp, &extras);
	if (w < 0) {
		tawcroot_exec_free(state_buf, state_size);
		tawc_close((int)mfd);
		return w;
	}

	long bytes = 0;
	while (bytes < w) {
		long r = tawc_write((int)mfd, state_buf + bytes,
		                    (size_t)(w - bytes));
		if (r <= 0) {
			tawcroot_exec_free(state_buf, state_size);
			tawc_close((int)mfd);
			return r < 0 ? r : TAWC_EFAULT;
		}
		bytes += r;
	}
	tawcroot_exec_free(state_buf, state_size);

	/* Rewind the memfd so the child's lseek(SEEK_END) reports the
	 * right size and its mmap starts at offset 0. */
	if (tawc_lseek((int)mfd, 0, 0 /*SEEK_SET*/) < 0) {
		tawc_close((int)mfd);
		return TAWC_EFAULT;
	}

	return mfd;
}

long tawcroot_exec_handler_prepare(const char *path, int argc,
                                   const char *const *argv,
                                   const char *const *envp)
{
	long mapping = tawcroot_exec_alloc(sizeof(struct prepare_scratch));
	if (tawc_loader_mmap_is_err((uintptr_t)mapping)) return mapping;
	struct prepare_scratch *scratch = (void *)(uintptr_t)mapping;
	int executable_fd = -1;
	uint64_t lane_mask = 0;
	long result = prepare(path, argc, argv, envp, &executable_fd, &lane_mask, scratch);
	tawcroot_exec_free(scratch, sizeof *scratch);
	if (result < 0) {
		tawcroot_lane_leave(lane_mask);
		if (executable_fd >= 0) tawc_close(executable_fd);
	}
	return result;
}

static long commit(int mfd, size_t title_bytes, const char *const *envp)
{
	/* Pin ourselves for re-exec. execve through /proc/self/fd keeps the
	 * pinned inode semantics without execveat, which older Android app
	 * seccomp policies trap even from our raw syscall stub. */
	long exe_fd = tawc_openat(AT_FDCWD, "/proc/self/exe",
	                          O_RDONLY | O_CLOEXEC, 0);
	if (exe_fd < 0) {
		tawc_close((int)mfd);
		return TAWC_ENOEXEC;
	}

	char fdstr[24];
	if (tawc_int_to_str(fdstr, sizeof fdstr, (int)mfd) <= 0) {
		tawc_close((int)exe_fd);
		tawc_close((int)mfd);
		return TAWC_EFAULT;
	}

	/* (5) Build the new argv: [<title>, "--exec-child", "<fdstr>",
	 * <title>...]. Entry classification only looks at argv[1] and
	 * argv[2]; the rest is free payload that makes the kernel build the
	 * new process's arg region big enough for the loader's in-place
	 * cmdline rewrite — without it, every guest process's
	 * /proc/<pid>/cmdline is stuck at "tawcroot --exec-child <fd>" (see
	 * proctitle.h).
	 *
	 * Nothing here may be mapped for the exec: a posix_spawn or vfork
	 * child shares its parent's memory, and a successful exec leaves
	 * whatever it mapped behind in the parent, once per spawn. */
	const char *new_argv[3 + EXEC_TITLE_MAX / EXEC_TITLE_PAD + 1];
	if (title_bytes < 1) title_bytes = 1;
	if (title_bytes > EXEC_TITLE_MAX) title_bytes = EXEC_TITLE_MAX;
	size_t full = (title_bytes - 1) / EXEC_TITLE_PAD;
	size_t rest = title_bytes - full * EXEC_TITLE_PAD;  /* 1..PAD */
	size_t n = 0;
	new_argv[n++] = title_pad + EXEC_TITLE_PAD - rest;
	new_argv[n++] = "--exec-child";
	new_argv[n++] = fdstr;
	while (full--) new_argv[n++] = title_pad;
	new_argv[n] = (const char *)0;

	/* (5b) envp for the re-exec is the guest's own, so the kernel-built
	 * env region — what /proc/<pid>/environ shows, to the process itself
	 * and to ps e — carries the guest environment. The guest's stack
	 * gets its envp from the state, copied from the same array. The new
	 * tawcroot incarnation never reads config from its environ
	 * (Environment rule, notes/tawcroot/architecture.md), so inheriting
	 * guest payload is safe. */
	char self_path[64];
	long er = tawc_proc_fd_path(self_path, sizeof self_path, (int)exe_fd, 0);
	if (er >= 0)
		er = TAWC_RAW(TAWC_SYS_execve, (long)self_path, (long)new_argv,
		              (long)envp, 0, 0, 0);
	/* On success execve does not return. On failure er is -errno. */
	tawc_close((int)exe_fd);
	tawc_close((int)mfd);
	return er;
}

long tawcroot_exec_handler_commit(int mfd, const char *const *envp)
{
	/* Read ownership before commit closes the state on an error. On
	 * success the new loader consumes the pinned executable instead. */
	struct { uint32_t title_bytes, fd_plus_one; uint64_t lane_mask; } own = { 0, 0, 0 };
	_Static_assert(offsetof(tawcroot_exec_state_header, executable_fd_plus_one) ==
	               offsetof(tawcroot_exec_state_header, title_bytes) + 4,
	               "title_bytes and executable_fd_plus_one are read together");
	_Static_assert(offsetof(tawcroot_exec_state_header, lane_mask) ==
	               offsetof(tawcroot_exec_state_header, title_bytes) + 8,
	               "title_bytes and lane_mask are read together");
	long n = tawc_pread64(mfd, &own, sizeof own,
		offsetof(tawcroot_exec_state_header, title_bytes));
	if (n != sizeof own) own.title_bytes = own.fd_plus_one = 0, own.lane_mask = 0;
	int fd = own.fd_plus_one && own.fd_plus_one <= 0x80000000U
	         ? (int)(own.fd_plus_one - 1) : -1;
	long result = commit(mfd, own.title_bytes, envp);
	tawcroot_lane_leave(own.lane_mask);
	if (fd >= 0) tawc_close(fd);
	return result;
}

long tawcroot_exec_handler_perform(const char *path, int argc,
                                   const char *const *argv,
                                   const char *const *envp)
{
	long mfd = tawcroot_exec_handler_prepare(path, argc, argv, envp);
	if (mfd < 0) return mfd;
	return tawcroot_exec_handler_commit((int)mfd, envp);
}
