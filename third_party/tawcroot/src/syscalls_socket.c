/* AF_UNIX socket address translation.
 *
 * `bind(2)` and `connect(2)` take the path INSIDE a `struct sockaddr_un`,
 * not as a separate path argument the kernel resolves through *at-style
 * APIs. The kernel reads `sun_path` directly from the userspace
 * sockaddr and resolves it against the calling task's filesystem
 * namespace — bypassing every translation rule we apply through the
 * dispatch path.
 *
 * Symptom that pushed this in: `pacman-key --init` runs `gpg-agent
 * --daemon`, which calls `bind(fd, &(struct sockaddr_un){.sun_path =
 * "/root/.gnupg/S.gpg-agent"}, ...)`. Without translation the kernel
 * looks for `/root/` on the host, returns -ENOENT, and gpg-agent
 * exits 2.
 *
 * Translation strategy: rebuild the sockaddr on the handler stack with
 * a `/proc/self/fd/<base_fd>/<suffix>` path. The kernel's path resolver
 * handles `/proc/self/fd/N/x/y` correctly — re-rooting the lookup at
 * the directory referenced by fd N. This avoids needing to know the
 * rootfs's host-side prefix and works uniformly for paths that fall
 * through bind-mount sources.
 *
 * `sun_path` is 108 bytes including the trailing NUL, and the
 * production install prefix (/data/data/me.phie.tawc/distros/<id>/
 * rootfs, ~45+ bytes) is spent on every translated path — guest paths
 * that are fine natively would fail with ENAMETOOLONG only under long
 * install prefixes. So the rendering is tiered:
 *
 *   1. `<host_prefix>/<suffix>` — preferred (see render_host_path).
 *   2. `/proc/self/fd/<base_fd>/<suffix>` — when tier 1 overflows or
 *      no host prefix is known. base_fd is the long-lived rootfs/bind
 *      fd, so no fd churn and the string reverse-translates statelessly.
 *   3. `/proc/self/fd/<parent_fd>/<leaf>` — when the suffix itself is
 *      long: anchor an O_PATH fd at the leaf's parent, ~20 bytes plus
 *      the leaf regardless of prefix or guest-path depth. See
 *      render_parent_fd_path for the fd's lifetime.
 *
 * -ENAMETOOLONG only remains for a leaf too long for tier 3 — a path
 * the kernel could not bind natively either, give or take a few bytes.
 *
 * Abstract stream names under @/tmp/ are scoped to the Android app uid.
 * Other abstract sockets and non-AF_UNIX families pass through unchanged.
 *
 * The recvmsg msg_name / recvfrom src_addr datagram source address is
 * deliberately NOT reverse-translated. msg_name lives inside the guest
 * msghdr, so the seccomp filter can't trap conditionally, and recvmsg
 * is the hottest receive syscall in the system (every Wayland/X11/dbus
 * message) — trapping it would tax all guest receive traffic to cover
 * datagrams from peers that explicitly bound a filesystem path, which
 * no known consumer reads (glibc syslog and sd_notify senders don't
 * bind). Revisit if a workload does path-addressed datagram
 * request/reply: the symptom is vanishing replies, because the
 * host-path source address gets forward-translated again by sendto.
 */

#include <stddef.h>
#include <asm/unistd.h>
#include <stdint.h>
#include <sys/stat.h>
#include <ucontext.h>

#include "dispatch.h"
#include "errno_neg.h"
#include "fdtab.h"
#include "fakeown.h"
#include "handler.h"
#include "io.h"
#include "id_beacon.h"
#include "identity.h"
#include "path.h"
#include "path_scratch.h"
#include "raw_sys.h"
#include "rtnl_emu.h"
#include "syscalls_socket.h"
#include "sysnr.h"
#include "tawc_string.h"
#include "tawc_uapi.h"
#include "usercopy.h"
#include "proc_tcp.h"

#define AF_UNIX_FAMILY  1
#define AF_NETLINK_FAMILY  16
#define NETLINK_ROUTE_PROTO 0
#define NETLINK_AUDIT_PROTO 9
#define NETLINK_KOBJECT_UEVENT_PROTO 15
#define SOL_SOCKET_LEVEL 1
#define SO_TYPE_OPT 3
#define SOCK_STREAM_TYPE 1
#define SO_PEERCRED_OPT 17
#define SO_PEERGROUPS_OPT 59
#define SOCK_TYPE_MASK  0xf
#define SOCK_DGRAM_TYPE 2

/* sockaddr_nl layout, mirrored locally for the same reason as
 * sockaddr_un below (no kernel headers in the freestanding build):
 *   uint16_t nl_family;  uint16_t nl_pad;
 *   uint32_t nl_pid;     uint32_t nl_groups;   */
struct tawc_sockaddr_nl {
	uint16_t nl_family;
	uint16_t nl_pad;
	uint32_t nl_pid;
	uint32_t nl_groups;
};

/* sockaddr_un layout, mirrored locally to avoid pulling <sys/un.h>:
 *   uint16_t sun_family;
 *   char     sun_path[108];
 * Total 110 bytes.
 *
 * We don't include <linux/un.h> because the freestanding handler build
 * runs without sysroot includes for kernel headers. This local mirror
 * matches the kernel ABI and stays small. */
struct tawc_sockaddr_un {
	uint16_t sun_family;
	char     sun_path[108];
};

/* The kernel's abstract namespace is shared with unrelated Android apps,
 * even though each app has its own /tmp. A client probing an abstract name
 * first can get EACCES from another app's listener and never try its own
 * filesystem socket. Give stream endpoints a consistent name across guest
 * launches, exec and virtual uid changes. Replace exactly five bytes so
 * embedded NULs and full-length names round-trip. This is name separation,
 * not access control. Leave datagrams alone (recvfrom returns raw names). */
static int scope_tmp_stream(int fd, char *path, long bytes, int reverse)
{
	if (bytes < 6 || path[0] != 0) return 0;
	if (reverse ? (unsigned char)path[1] != 0xff : path[1] != '/') return 0;
	char scoped[5] = { (char)0xff };
	uint32_t uid = tawcroot_owner_host_uid();
	memcpy(scoped + 1, &uid, sizeof uid);
	const char *prefix = "/tmp/";
	if (memcmp(path + 1, reverse ? scoped : prefix, sizeof scoped)) return 0;
	int type = 0;
	uint32_t len = sizeof type;
	if (TAWC_RAW(TAWC_SYS_getsockopt, fd, SOL_SOCKET_LEVEL, SO_TYPE_OPT,
		     (long)&type, (long)&len, 0) || type != SOCK_STREAM_TYPE)
		return 0;
	memcpy(path + 1, reverse ? prefix : scoped, sizeof scoped);
	return 1;
}

/* Uevent-monitor stub sockets (issue: sdl-haptic-udev-netlink-kills-
 * video-init).
 *
 * `socket(AF_NETLINK, *, NETLINK_KOBJECT_UEVENT)` is denied to
 * untrusted_app by Android's SELinux policy (EACCES), and libudev
 * treats that as fatal: `udev_monitor_new_from_netlink()` returns NULL,
 * so `SDL_UDEV_Init()` fails, so `SDL_INIT_HAPTIC` fails — and SDL3's
 * SDL_Init is atomic, tearing the already-initialized video subsystem
 * back down. Net effect: any SDL game whose main `SDL_Init` asks for
 * video and haptic together dies reporting "Video subsystem has not
 * been initialized" (DOOM Retro does; SuperTuxKart inits haptic
 * separately and only logs a warning).
 *
 * When the kernel denies the socket we hand back an AF_UNIX datagram
 * socket that nothing ever sends to: creation succeeds, reads block /
 * EAGAIN forever, poll never fires. That is a truthful emulation, not
 * a lie — an app uid genuinely cannot receive device hotplug events on
 * Android, and it matches how libudev already behaves in a container
 * (device-monitor.c drops to MONITOR_GROUP_NONE when no udevd is
 * running, so the socket exists but is subscribed to nothing).
 * Consumers then enumerate zero devices, which is what a desktop with
 * no force-feedback hardware looks like.
 *
 * We only substitute after the real syscall fails with EACCES/EPERM, so
 * on a host where netlink works the guest keeps the real socket and
 * real events.
 *
 * The stub binds itself to an abstract name carrying TAWC_UEVENT_TAG so
 * later syscalls can recognize it with no fd bookkeeping: no table to
 * keep in sync across fork/exec, and nothing to confuse when the guest
 * closes the fd and the kernel reuses the number for something else.
 * libudev's remaining calls then work out: `setsockopt(SO_PASSCRED)` is
 * native on AF_UNIX, `bind()` of a sockaddr_nl is answered 0 (see
 * handle_bind), and `getsockname()` reports a synthesized sockaddr_nl
 * (see getname_with_reverse) so `monitor_set_nl_address()` succeeds. */
#define TAWC_UEVENT_TAG "tawcroot-uevent."

/* True iff a kernel-returned sockaddr is one of our stubs' abstract
 * names. `len` is the kernel's reported addrlen. */
static int is_uevent_stub_name(const struct tawc_sockaddr_un *un, long len)
{
	size_t tag = sizeof(TAWC_UEVENT_TAG) - 1;
	if (un->sun_family != AF_UNIX_FAMILY) return 0;
	if (len < (long)(sizeof(uint16_t) + 1 + tag)) return 0;
	if (un->sun_path[0] != '\0') return 0;  /* abstract namespace */
	return memcmp(un->sun_path + 1, TAWC_UEVENT_TAG, tag) == 0;
}

/* Ask the kernel whether `fd` is one of our stubs. Only called from
 * bind(), and only for an AF_NETLINK address, so the extra syscall
 * never lands on a hot path. */
static int fd_is_uevent_stub(int fd)
{
	struct tawc_sockaddr_un un;
	uint32_t len = sizeof un;
	memset(&un, 0, sizeof un);
	long rv = TAWC_RAW(TAWC_SYS_getsockname, fd, (long)&un, (long)&len,
			   0, 0, 0);
	if (rv < 0) return 0;
	return is_uevent_stub_name(&un, (long)len);
}

/* Build "\0tawcroot-uevent.<pid>.<seq>" into `un`; returns the addrlen
 * (abstract names are not NUL-terminated — the length delimits them). */
static long uevent_stub_addr(struct tawc_sockaddr_un *un, unsigned long pid,
			     unsigned long seq)
{
	memset(un, 0, sizeof *un);
	un->sun_family = AF_UNIX_FAMILY;
	size_t pos = 1;  /* sun_path[0] stays NUL: abstract namespace */
	const char *tag = TAWC_UEVENT_TAG;
	for (size_t i = 0; tag[i]; i++) un->sun_path[pos++] = tag[i];
	unsigned long parts[2] = { pid, seq };
	for (int p = 0; p < 2; p++) {
		char tmp[21];
		int n = 0;
		unsigned long v = parts[p];
		do { tmp[n++] = (char)('0' + v % 10); v /= 10; } while (v);
		while (n) un->sun_path[pos++] = tmp[--n];
		if (p == 0) un->sun_path[pos++] = '.';
	}
	return (long)(sizeof(uint16_t) + pos);
}

/* Create a stub for a denied uevent socket. `type` is the guest's
 * socket type word: the base type (SOCK_RAW) is replaced with
 * SOCK_DGRAM (AF_UNIX has no raw sockets) while SOCK_CLOEXEC /
 * SOCK_NONBLOCK are preserved — libudev asks for both and relies on
 * the non-blocking read. Returns the fd, or a negative errno for the
 * caller to fall back on. */
static long open_uevent_stub(long type)
{
	long fd = TAWC_RAW(TAWC_SYS_socket, AF_UNIX_FAMILY,
			   (type & ~(long)SOCK_TYPE_MASK) | SOCK_DGRAM_TYPE,
			   0, 0, 0, 0);
	if (fd < 0) return fd;

	/* A process can hold several monitors; the abstract name must be
	 * unique per socket. The counter is per-process (a fork inherits
	 * it, but the pid in the name keeps children distinct), and any
	 * residual collision retries. */
	static unsigned long uevent_seq;
	long pid = TAWC_RAW(TAWC_SYS_getpid, 0, 0, 0, 0, 0, 0);
	for (int attempt = 0; attempt < 64; attempt++) {
		struct tawc_sockaddr_un un;
		long addrlen = uevent_stub_addr(&un, (unsigned long)pid,
						uevent_seq++);
		long e = TAWC_RAW(TAWC_SYS_bind, fd, (long)&un, addrlen,
				  0, 0, 0);
		if (e == 0) return fd;
		if (e != TAWC_EADDRINUSE) break;
	}
	tawc_close((int)fd);
	return TAWC_EACCES;
}

/* Look up the host path stored for `base_fd`. Matches against rootfs
 * first, then the bind table. Returns NULL if nothing matches; in that
 * case the caller falls back to /proc/self/fd/. */
static const char *host_path_for_base_fd(int base_fd, char *buffer, size_t cap)
{
	if (base_fd == tawcroot_rootfs_fd && tawcroot_rootfs_host_path_len > 0)
		return tawcroot_rootfs_host_path;
	for (size_t i = 0; i < tawcroot_n_binds; i++) {
		const struct tawcroot_bind *b = &tawcroot_binds[i];
		if (b->src_fd != base_fd) continue;
		if (!b->leaf[0]) return b->src;
		size_t n = b->src_len - tawc_strlen(b->leaf);
		if (n > 1) --n;
		if (n >= cap) return 0;
		memcpy(buffer, b->src, n);
		buffer[n] = 0;
		return buffer;
	}
	return 0;
}

/* Render `<host_prefix>/<suffix>` into `dst`. Used when we know the
 * host-absolute path of the base directory; the kernel's namei resolves
 * a regular path uniformly, sidestepping the AF_UNIX-specific quirk
 * where `/proc/self/fd/N/...` namei works for stat/open but returns
 * ENOENT for bind/connect on some Android kernel + app-sandbox combos
 * (see tawcroot-gpg-agent-hangs-from-app-context fix). Returns byte
 * count excluding NUL, or -ENAMETOOLONG if it doesn't fit in `cap`. */
static long render_host_path(char *dst, size_t cap,
                             const char *host_prefix, const char *suffix)
{
	size_t i = 0;
	long e = tawc_str_append(dst, cap, &i, host_prefix);
	if (!e && suffix && suffix[0]) {
		e = tawc_str_append(dst, cap, &i, "/");
		if (!e) e = tawc_str_append(dst, cap, &i, suffix);
	}
	return e ? e : (long)i;
}

/* Parent-dir anchors for over-budget bind paths (tier 3).
 *
 * For AF_UNIX pathname sockets the kernel stores the sockaddr bytes
 * passed to bind verbatim and hands them back from getsockname/
 * getpeername/accept. A tier-3 string embeds a parent-dir fd, so
 * reverse translation needs that fd to still be open (readlink of
 * /proc/self/fd/<fd> recovers the parent's host path). bind therefore
 * reserves its parent fd (guest-unclosable, hidden from /proc/self/fd
 * listings) and records it here for the life of the process image.
 * Entries dedup by (dev, ino): a daemon binding several sockets in one
 * directory (gpg-agent) consumes one slot.
 *
 * connect/sendto/sendmsg don't persist anything — their translated
 * string is consumed by the one syscall and never echoed back — so
 * their parent fd is transient (caller closes it via *close_fd).
 *
 * Same lock-free discipline as tawcroot_reserved_fds: write the slot,
 * publish the count with release order; handler-context readers load
 * with acquire. Table-full / reserve failure degrades to the transient
 * fd: the bind itself still works, only the reverse translation of its
 * getsockname string is lost (the guest sees the raw tier-3 spelling).
 * Reserved fds are CLOEXEC and this table dies with the process image,
 * so a stale tier-3 string surviving an execve finds no entry and is
 * passed through untouched instead of being readlinked through an
 * unrelated, reused fd number. */
#define TAWC_MAX_SOCK_PARENTS 16

static struct {
	int      fd;
	uint64_t dev;
	uint64_t ino;
} sock_parents[TAWC_MAX_SOCK_PARENTS];
static size_t n_sock_parents;

static int sock_parent_find(uint64_t dev, uint64_t ino)
{
	size_t n = __atomic_load_n(&n_sock_parents, __ATOMIC_ACQUIRE);
	for (size_t i = 0; i < n; i++) {
		if (sock_parents[i].dev == dev && sock_parents[i].ino == ino)
			return sock_parents[i].fd;
	}
	return -1;
}

static int sock_parent_fd_known(int fd)
{
	size_t n = __atomic_load_n(&n_sock_parents, __ATOMIC_ACQUIRE);
	for (size_t i = 0; i < n; i++) {
		if (sock_parents[i].fd == fd) return 1;
	}
	return 0;
}

void tawcroot_socket_reset(void)
{
	n_sock_parents = 0;
}

/* Tier-3 rendering: `/proc/self/fd/<parent_fd>/<leaf>`. `persist`
 * (bind) reserves the parent fd and records it in sock_parents;
 * otherwise the fd is handed back through *close_fd for the caller to
 * close after the syscall. Suffixes without a '/' would re-render the
 * already-overflowed tier-2 string, so they stay -ENAMETOOLONG. */
static long render_parent_fd_path(char *dst, size_t cap, int base_fd,
				  const char *suffix, int persist,
				  int *close_fd)
{
	long last = -1;
	for (long i = 0; suffix[i]; i++) {
		if (suffix[i] == '/') last = i;
	}
	if (last < 0) return TAWC_ENAMETOOLONG;

	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	char *parent = scratch->buf[0];
	if (last >= TAWCROOT_PATH_SCRATCH_SIZE) return TAWC_ENAMETOOLONG;
	for (long i = 0; i < last; i++) parent[i] = suffix[i];
	parent[last] = '\0';
	const char *leaf = suffix + last + 1;

	long pfd = tawc_openat(base_fd, parent,
			       O_PATH | O_CLOEXEC | O_DIRECTORY, 0);
	if (pfd < 0) return pfd;

	if (persist) {
		struct stat st;
		if (TAWC_RAW(TAWC_SYS_fstat, pfd, (long)&st, 0, 0, 0, 0) == 0) {
			int known = sock_parent_find(st.st_dev, st.st_ino);
			if (known >= 0) {
				tawc_close((int)pfd);
				return tawc_proc_fd_path(dst, cap, known, leaf);
			}
			size_t n = n_sock_parents;
			if (n < TAWC_MAX_SOCK_PARENTS) {
				long r = tawcroot_fd_reserve((int)pfd);
				if (r >= 0) {
					sock_parents[n].fd  = (int)r;
					sock_parents[n].dev = st.st_dev;
					sock_parents[n].ino = st.st_ino;
					__atomic_store_n(&n_sock_parents, n + 1,
							 __ATOMIC_RELEASE);
					return tawc_proc_fd_path(dst, cap,
								 (int)r, leaf);
				}
			}
		}
		/* fstat failed / table full / reserve failed: fall through
		 * to the transient fd — bind still works, reverse
		 * translation of this socket's name is lost. */
	}
	long m = tawc_proc_fd_path(dst, cap, (int)pfd, leaf);
	if (m < 0) {
		tawc_close((int)pfd);
		return m;
	}
	*close_fd = (int)pfd;
	return m;
}

/* Build a translated sockaddr_un from a guest one. Reads `addrlen`
 * bytes of guest sockaddr at `guest_addr`, and if it's a pathname
 * AF_UNIX address, rewrites the path inside the rootfs view into
 * `un_out`, setting `*out_len` to the new addrlen. Returns:
 *   1  — translated (use un_out / *out_len)
 *   0  — pass through unchanged (non-UNIX, abstract, nameless)
 *  <0  — -errno
 * Shared by bind/connect and sendto/sendmsg. `persist` marks a bind
 * (tier-3 parent fds are kept for reverse translation); *close_fd is
 * set to a transient fd the caller must close after issuing the
 * syscall, or -1. */
static long translate_unix_sockaddr(int fd, const void *guest_addr, long addrlen,
				    struct tawc_sockaddr_un *un_out,
				    long *out_len, int persist, int *close_fd)
{
	*close_fd = -1;
	if (!guest_addr || addrlen < (long)sizeof(uint16_t)) return 0;
	if (addrlen > (long)sizeof(struct tawc_sockaddr_un))
		addrlen = sizeof(struct tawc_sockaddr_un);

	struct tawc_sockaddr_un un_in;
	long e = tawc_copy_from_guest(&un_in, (size_t)addrlen, guest_addr);
	if (e < 0) return TAWC_EFAULT;

	if (un_in.sun_family != AF_UNIX_FAMILY) return 0;

	long path_bytes = addrlen - (long)sizeof(uint16_t);
	if (path_bytes <= 0) return 0;            /* nameless / autobind */
	if (un_in.sun_path[0] == '\0') {
		if (!scope_tmp_stream(fd, un_in.sun_path, path_bytes, 0)) return 0;
		memcpy(un_out, &un_in, (size_t)addrlen);
		*out_len = addrlen;
		return 1;
	}

	if (path_bytes > (long)sizeof un_in.sun_path)
		path_bytes = sizeof un_in.sun_path;
	char guest_path[109];
	long pl = 0;
	while (pl < path_bytes && un_in.sun_path[pl] != '\0') {
		guest_path[pl] = un_in.sun_path[pl];
		pl++;
	}
	guest_path[pl] = '\0';

	/* Mode/intent split per caller: bind() creates the socket file —
	 * PARENT_CREATE (forced write intent) is correct, and an RO bind
	 * dst refuses with EROFS like the kernel. connect/sendto/sendmsg
	 * only *reach* an existing socket: FOLLOW + READ, so connecting to
	 * a socket inside an RO bind stays legal. FOLLOW is independently
	 * more kernel-faithful for connect — the kernel follows a leaf
	 * symlink when connecting, PARENT_CREATE does not. */
	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	char *suffix = scratch->buf[0];
	tawcroot_path_result r = tawcroot_path_translate(
		guest_path, suffix, TAWCROOT_PATH_SCRATCH_SIZE,
		persist ? TAWCROOT_PATH_PARENT_CREATE : TAWCROOT_PATH_FOLLOW,
		persist ? TAWCROOT_PATH_INTENT_WRITE
			: TAWCROOT_PATH_INTENT_READ);
	if (r.err) return r.err;

	un_out->sun_family = AF_UNIX_FAMILY;
	const char *host_prefix = host_path_for_base_fd(r.base_fd, scratch->buf[1],
	                                               TAWCROOT_PATH_SCRATCH_SIZE);
	long n;
	if (host_prefix) {
		n = render_host_path(un_out->sun_path, sizeof un_out->sun_path,
				     host_prefix, suffix);
		if (n == TAWC_ENAMETOOLONG)
			n = tawc_proc_fd_path(un_out->sun_path,
					      sizeof un_out->sun_path,
					      r.base_fd, suffix);
	} else {
		n = tawc_proc_fd_path(un_out->sun_path, sizeof un_out->sun_path,
				      r.base_fd, suffix);
	}
	if (n == TAWC_ENAMETOOLONG)
		n = render_parent_fd_path(un_out->sun_path,
					  sizeof un_out->sun_path,
					  r.base_fd, suffix, persist, close_fd);
	if (n < 0) return n;
	*out_len = (long)sizeof(uint16_t) + n + 1;
	return 1;
}

/* Common bind/connect translator. `nr` is the syscall to issue
 * (TAWC_SYS_bind or TAWC_SYS_connect); the ABI is identical. */
static long do_translate_unix_addr(int nr, const tawcroot_syscall_args *args,
				   ucontext_t *uc)
{
	struct tawc_sockaddr_un un_out;
	long new_addrlen;
	int close_fd;
	long t = translate_unix_sockaddr(
		(int)args->a, (const void *)(uintptr_t)args->b, (long)args->c,
		&un_out, &new_addrlen, nr == TAWC_SYS_bind, &close_fd);
	if (t < 0) return t;
	if (t == 0)
		return tawcroot_waiting_syscall(uc, nr, args->a, args->b,
						args->c, 0);
	long rv = tawcroot_waiting_syscall(uc, nr, args->a, (long)&un_out,
					   new_addrlen, 0);
	if (close_fd >= 0) tawc_close(close_fd);
	return rv;
}

/* Expand a tier-2/3 `/proc/self/fd/<n>/<rest>` spelling into the full
 * host path in `out`. Only fds we planted are followed: the rootfs/bind
 * base fds (host prefix known statelessly) and recorded sock_parents
 * (readlink of the still-open reserved fd). Anything else — including
 * a stale tier-3 string whose fd died with an execve — returns <0 and
 * the caller leaves the address untouched. Returns the expanded
 * length. */
static long expand_proc_fd_sun_path(const char *host, long hl,
				    char *out, size_t out_cap)
{
	static const char pfx[] = "/proc/self/fd/";
	const long pfx_len = (long)sizeof pfx - 1;
	if (hl <= pfx_len) return TAWC_ENOENT;
	for (long i = 0; i < pfx_len; i++) {
		if (host[i] != pfx[i]) return TAWC_ENOENT;
	}

	long i = pfx_len;
	long fd = 0;
	int digits = 0;
	while (i < hl && host[i] >= '0' && host[i] <= '9') {
		fd = fd * 10 + (host[i] - '0');
		if (fd > 0x7fffffff) return TAWC_ENOENT;
		i++;
		digits++;
	}
	if (!digits || i >= hl || host[i] != '/') return TAWC_ENOENT;
	const char *rest = host + i + 1;

	size_t pos = 0;
	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	const char *known = host_path_for_base_fd((int)fd, scratch->buf[0],
	                                         TAWCROOT_PATH_SCRATCH_SIZE);
	long e;
	if (known) {
		e = tawc_str_append(out, out_cap, &pos, known);
	} else if (sock_parent_fd_known((int)fd)) {
		e = tawcroot_proc_fd_to_host_path((int)fd, out, out_cap);
		if (e < 0) return e;
		pos = (size_t)e;
		e = 0;
	} else {
		return TAWC_ENOENT;
	}
	if (!e) e = tawc_str_append(out, out_cap, &pos, "/");
	if (!e) e = tawc_str_append(out, out_cap, &pos, rest);
	return e ? e : (long)pos;
}

/* Reverse-translate a HOST sockaddr_un the kernel wrote into an out
 * param back into the guest view, in place. `kern_addr` holds the
 * kernel's sockaddr and `*kern_lenp` its addrlen; on a successful
 * rewrite the guest-view sockaddr replaces it and *kern_lenp updates.
 * A non-pathname / outside-view address is left untouched. The kernel
 * truncates sun_path to fit the guest buffer; we match by truncating
 * the guest path to 108 bytes. */
static void reverse_translate_unix_sockaddr(struct tawc_sockaddr_un *kern_addr,
					    long *kern_lenp)
{
	long klen = *kern_lenp;
	if (klen < (long)sizeof(uint16_t)) return;
	if (kern_addr->sun_family != AF_UNIX_FAMILY) return;
	long path_bytes = klen - (long)sizeof(uint16_t);
	if (path_bytes <= 0) return;
	if (kern_addr->sun_path[0] == '\0') return;  /* abstract */

	if (path_bytes > (long)sizeof kern_addr->sun_path)
		path_bytes = sizeof kern_addr->sun_path;
	char host[109];
	long hl = 0;
	while (hl < path_bytes && kern_addr->sun_path[hl] != '\0') {
		host[hl] = kern_addr->sun_path[hl];
		hl++;
	}
	host[hl] = '\0';

	/* A tier-2/3 /proc/self/fd spelling (bound over-budget) expands
	 * to its full host path first; the prefix walk below then maps
	 * it into the guest view like any other host path. */
	TAWCROOT_PATH_SCRATCH_AUTO(scratch);
	char *full = scratch->buf[0];
	const char *hp = host;
	long fl = expand_proc_fd_sun_path(host, hl, full,
					  TAWCROOT_PATH_SCRATCH_SIZE);
	if (fl > 0) {
		hp = full;
		hl = fl;
	}

	char guest[109];
	long gn = tawcroot_host_path_to_guest_abs(hp, (size_t)hl,
						  guest, sizeof guest);
	if (gn < 0) return;  /* outside the view — leave host path as-is */

	if (gn > (long)sizeof kern_addr->sun_path)
		gn = sizeof kern_addr->sun_path;  /* kernel-style truncation */
	for (long i = 0; i < gn; i++) kern_addr->sun_path[i] = guest[i];
	if (gn < (long)sizeof kern_addr->sun_path)
		kern_addr->sun_path[gn] = '\0';
	*kern_lenp = (long)sizeof(uint16_t) + gn +
		(gn < (long)sizeof kern_addr->sun_path ? 1 : 0);
}

/* sa_family of a guest sockaddr, or -1 when there is none. */
static int guest_family(uint64_t addr, uint64_t len)
{
	void *p = (void *)(uintptr_t)addr;
	uint16_t fam;
	if (!p || (long)len < (long)sizeof fam) return -1;
	if (tawc_copy_from_guest(&fam, sizeof fam, p) != 0)
		return -1;
	return fam;
}

/* A uevent stub is an AF_UNIX socket, so libudev's `bind()` of a
 * sockaddr_nl would fail EINVAL and take the monitor down with it.
 * Answer 0 instead. The AF_NETLINK family in the guest's address is
 * what gates this, and a real netlink fd still gets the kernel's own
 * answer (an unfaked NETLINK_ROUTE bind keeps failing EACCES, so
 * getifaddrs consumers still fail fast rather than waiting on a reply
 * that can't come). Uevent and rtnl stubs are AF_UNIX sockets, so the
 * guest's `bind()` of a sockaddr_nl would fail EINVAL. Answer 0. */
static long handle_bind(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	int fd = (int)args->a;
	if (guest_family(args->b, args->c) == AF_NETLINK_FAMILY) {
		if (fd_is_uevent_stub(fd) || tawcroot_rtnl_is_stub(fd))
			return 0;
	}
	return do_translate_unix_addr(TAWC_SYS_bind, args, uc);
}

/* connect() of an rtnl stub to the kernel's sockaddr_nl fails EINVAL
 * on the AF_UNIX socket; the real one would have succeeded. */
static long handle_connect(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	long result = do_translate_unix_addr(TAWC_SYS_connect, args, uc);
	if (result < 0 && guest_family(args->b, args->c) ==
	    AF_NETLINK_FAMILY && tawcroot_rtnl_is_stub((int)args->a))
		return 0;
	if (!result || result == -115) tawcroot_tcp_record((int)args->a);
	return result;
}

static long handle_listen(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	long result = TAWC_RAW(__NR_listen, args->a, args->b, 0, 0, 0, 0);
	if (!result) tawcroot_tcp_record((int)args->a);
	return result;
}

/* sendto(fd, buf, len, flags, dest_addr, addrlen): a connectionless
 * AF_UNIX client (glibc syslog(3) to /dev/log, sd_notify to
 * NOTIFY_SOCKET, some DNS helpers) carries the destination path in
 * dest_addr. Untranslated it went to the host fs and the message
 * vanished. Translate dest_addr exactly like connect; everything else
 * (buf/len/flags) passes through. NULL dest_addr → ordinary send. */
static long sendto_native(const tawcroot_syscall_args *args)
{
	const void *dest = (const void *)(uintptr_t)args->e;
	long addrlen = (long)args->f;
	if (!dest || addrlen <= 0) {
		return TAWC_RAW(TAWC_SYS_sendto, args->a, args->b, args->c,
				args->d, args->e, args->f);
	}
	struct tawc_sockaddr_un un_out;
	long new_addrlen;
	int close_fd;
	long t = translate_unix_sockaddr((int)args->a, dest, addrlen, &un_out, &new_addrlen,
					 0, &close_fd);
	if (t < 0) return t;
	if (t == 0) {
		return TAWC_RAW(TAWC_SYS_sendto, args->a, args->b, args->c,
				args->d, args->e, args->f);
	}
	long rv = TAWC_RAW(TAWC_SYS_sendto, args->a, args->b, args->c,
			   args->d, (long)&un_out, new_addrlen);
	if (close_fd >= 0) tawc_close(close_fd);
	return rv;
}

/* A send on an rtnl stub fails natively (ENOTCONN without an address,
 * EINVAL with a sockaddr_nl); rtnl_emu answers it instead. Only failed
 * sends get here, so the hot path pays nothing. */
static long rtnl_send_fallback(int fd, long rv,
			       const struct tawc_rtnl_iov *iov, size_t n)
{
	if ((rv != TAWC_ENOTCONN && rv != TAWC_EINVAL) ||
	    !tawcroot_rtnl_is_stub(fd))
		return rv;
	return tawcroot_rtnl_send(fd, iov, n);
}

static long handle_sendto(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	long rv = sendto_native(args);
	if (rv >= 0) return rv;
	struct tawc_rtnl_iov iov = { args->b, args->c };
	return rtnl_send_fallback((int)args->a, rv, &iov, 1);
}

/* Local mirror of struct msghdr (64-bit ABI; matches the kernel's
 * user_msghdr layout). We only touch msg_name / msg_namelen; the iov /
 * control fields are forwarded as the guest gave them. */
struct tawc_msghdr {
	uint64_t msg_name;        /* void*  */
	uint32_t msg_namelen;     /* socklen_t */
	uint32_t _pad;
	uint64_t msg_iov;         /* struct iovec* */
	uint64_t msg_iovlen;
	uint64_t msg_control;
	uint64_t msg_controllen;
	int32_t  msg_flags;
	uint32_t _pad2;
};

/* struct ucred mirror (SCM_CREDENTIALS / SO_PEERCRED): pid, uid, gid —
 * three 32-bit words. */
struct tawc_ucred {
	int32_t  pid;
	uint32_t uid;
	uint32_t gid;
};
_Static_assert(sizeof(struct tawc_ucred) == 12, "ucred ABI is 3 words");

/* Kernel cmsghdr ABI on 64-bit: size_t length, int level, int type,
 * payload follows at an 8-byte boundary. */
struct tawc_cmsghdr {
	uint64_t cmsg_len;
	int32_t  cmsg_level;
	int32_t  cmsg_type;
};
_Static_assert(sizeof(struct tawc_cmsghdr) == 16, "cmsghdr ABI");

#define TAWC_CMSG_MAX 128

/* Outgoing SCM_CREDENTIALS carries the guest's virtual identity (uid 0
 * in a root-view session). The kernel validates it against the real
 * task creds and rejects the whole sendmsg with EPERM — libpulse's
 * autospawn handshake and GLib's GDBus EXTERNAL auth both send creds,
 * so every PulseAudio/D-Bus client connection died with "Operation not
 * permitted". Rewrite the sender identity to the real host creds and the
 * real pid, which also keeps /proc/<pid> probes such as PipeWire's
 * flatpak check working.
 *
 * The control buffer is copied to a bounded stack buffer; SCM_RIGHTS
 * batches larger than the cap pass through untouched (they never carry
 * credentials in practice, and dropping them would leak fds).
 *
 * Returns 1 when `mh` now points at `buf`, 0 when nothing changed, or
 * -errno. */
static long rewrite_scm_credentials(struct tawc_msghdr *mh,
				    unsigned char *buf)
{
	if (!mh->msg_control || !mh->msg_controllen)
		return 0;
	if (mh->msg_controllen < sizeof(struct tawc_cmsghdr) ||
	    mh->msg_controllen > TAWC_CMSG_MAX)
		return 0;
	if (tawc_copy_from_guest(buf, mh->msg_controllen,
				 (const void *)(uintptr_t)mh->msg_control) < 0)
		return TAWC_EFAULT;

	int changed = 0;
	size_t off = 0;
	while (off + sizeof(struct tawc_cmsghdr) <= mh->msg_controllen) {
		struct tawc_cmsghdr *c =
			(struct tawc_cmsghdr *)(void *)(buf + off);
		if (c->cmsg_len < sizeof(struct tawc_cmsghdr) ||
		    c->cmsg_len > mh->msg_controllen - off)
			break;
		if (c->cmsg_level == 1 /* SOL_SOCKET */ &&
		    c->cmsg_type == 2 /* SCM_CREDENTIALS */ &&
		    c->cmsg_len >= sizeof(struct tawc_cmsghdr) +
				    sizeof(struct tawc_ucred)) {
			struct tawc_ucred *cr =
				(struct tawc_ucred *)(void *)
				((unsigned char *)c + sizeof(*c));
			/* The kernel accepts only the sender's own tgid
			 * (scm_check_creds); 0 is EPERM like any lie. */
			cr->pid = (int32_t)TAWC_RAW(TAWC_SYS_getpid, 0, 0, 0, 0, 0, 0);
			cr->uid = (uint32_t)tawc_getuid();
			cr->gid = (uint32_t)tawc_getgid();
			changed = 1;
		}
		size_t step = (size_t)((c->cmsg_len + sizeof(uint64_t) - 1) &
				       ~(sizeof(uint64_t) - 1));
		off += step;
	}
	if (changed)
		mh->msg_control = (uint64_t)(uintptr_t)buf;
	return changed;
}

/* sendmsg(fd, msghdr*, flags): the destination sockaddr lives in
 * msg_name. Copy the msghdr, translate msg_name into a stack-local
 * sockaddr, repoint, and re-issue. Same connectionless-client failure
 * mode as sendto. The copy also carries rewritten SCM_CREDENTIALS (see
 * rewrite_scm_credentials), which is independent of msg_name — connected
 * sockets send creds with no destination. */
static long sendmsg_native(const tawcroot_syscall_args *args)
{
	const void *gmsg = (const void *)(uintptr_t)args->b;
	if (!gmsg) {
		return TAWC_RAW(TAWC_SYS_sendmsg, args->a, args->b, args->c,
				0, 0, 0);
	}
	struct tawc_msghdr mh;
	long e = tawc_copy_from_guest(&mh, sizeof mh, gmsg);
	if (e < 0) return TAWC_EFAULT;
	unsigned char cmsgbuf[TAWC_CMSG_MAX];
	long ce = rewrite_scm_credentials(&mh, cmsgbuf);
	if (ce < 0) return ce;
	const void *msg = ce > 0 ? (const void *)&mh : gmsg;
	if (mh.msg_name == 0 || mh.msg_namelen == 0) {
		return TAWC_RAW(TAWC_SYS_sendmsg, args->a, (long)msg, args->c,
				0, 0, 0);
	}
	struct tawc_sockaddr_un un_out;
	long new_addrlen;
	int close_fd;
	long t = translate_unix_sockaddr(
		(int)args->a, (const void *)(uintptr_t)mh.msg_name, (long)mh.msg_namelen,
		&un_out, &new_addrlen, 0, &close_fd);
	if (t < 0) return t;
	if (t == 0) {
		return TAWC_RAW(TAWC_SYS_sendmsg, args->a, (long)msg, args->c,
				0, 0, 0);
	}
	/* Repoint a COPY of the msghdr at our translated sockaddr; the
	 * guest's msghdr stays untouched. */
	mh.msg_name = (uint64_t)(uintptr_t)&un_out;
	mh.msg_namelen = (uint32_t)new_addrlen;
	long rv = TAWC_RAW(TAWC_SYS_sendmsg, args->a, (long)&mh, args->c,
			   0, 0, 0);
	if (close_fd >= 0) tawc_close(close_fd);
	return rv;
}

static long handle_sendmsg(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	long rv = sendmsg_native(args);
	if (rv >= 0) return rv;
	struct tawc_msghdr mh;
	if (!args->b ||
	    tawc_copy_from_guest(&mh, sizeof mh,
				 (const void *)(uintptr_t)args->b) != 0)
		return rv;
	struct tawc_rtnl_iov iov[16];
	if (mh.msg_iovlen > sizeof iov / sizeof iov[0]) return rv;
	if (mh.msg_iovlen &&
	    tawc_copy_from_guest(iov, mh.msg_iovlen * sizeof iov[0],
				 (const void *)(uintptr_t)mh.msg_iov) != 0)
		return rv;
	return rtnl_send_fallback((int)args->a, rv, iov, mh.msg_iovlen);
}

/* Shared tail for getsockname / getpeername / accept4: after the kernel
 * fills (addr, addrlen) with a HOST sockaddr_un, reverse-translate the
 * sun_path back into the guest view so a server re-publishing its bound
 * path advertises a guest-visible path (and we don't leak the host
 * prefix). `nr` is the syscall to issue; for accept4 the return value
 * is the new fd (passed through). guest_addr/guest_lenp are out params;
 * either may be NULL (caller doesn't want the address). */
static long getname_with_reverse(const ucontext_t *uc, int nr, long a,
				 long guest_addr_l, long guest_lenp_l, long d)
{
	void *guest_addr = (void *)(uintptr_t)guest_addr_l;
	void *guest_lenp = (void *)(uintptr_t)guest_lenp_l;
	if (!guest_addr || !guest_lenp) {
		/* No address requested (or accept4 with NULL addr): forward. */
		return tawcroot_waiting_syscall(uc, nr, a, guest_addr_l,
						guest_lenp_l, d);
	}
	uint32_t guest_cap;
	long e = tawc_copy_from_guest(&guest_cap, sizeof guest_cap, guest_lenp);
	if (e < 0) return TAWC_EFAULT;

	/* Sized as sockaddr_storage (128), not sockaddr_un (110): these
	 * three syscalls serve EVERY address family, and the kernel copies
	 * out of its own `struct sockaddr_storage`, so 128 is the ABI's
	 * hard ceiling and this buffer can never truncate. A bare
	 * sockaddr_un would silently shorten any family needing more than
	 * 110 bytes — none today, but the guest's own buffer is the only
	 * thing that should ever clamp the result. */
	union {
		struct tawc_sockaddr_un un;
		unsigned char           raw[128];
	} kbuf;
	_Static_assert(sizeof kbuf >= sizeof(struct tawc_sockaddr_un),
		       "kernel sockaddr buffer must hold a full sockaddr_un");
	uint32_t klen = sizeof kbuf;
	long rv = tawcroot_waiting_syscall(uc, nr, a, (long)&kbuf, (long)&klen, d);
	if (rv < 0) return rv;

	long kern_len = (long)klen;
	/* A uevent stub must look like the netlink socket the guest asked
	 * for, not like the AF_UNIX socket we handed it: libudev's
	 * monitor_set_nl_address() reads nl_pid out of getsockname and
	 * fails the whole monitor if the call errors. Report the address
	 * an autobound netlink socket would have (port id = pid, no
	 * multicast groups). */
	if (nr == TAWC_SYS_getsockname &&
	    (is_uevent_stub_name(&kbuf.un, kern_len) ||
	     tawcroot_rtnl_is_stub_name(&kbuf.un, kern_len))) {
		struct tawc_sockaddr_nl nl;
		memset(&nl, 0, sizeof nl);
		nl.nl_family = AF_NETLINK_FAMILY;
		nl.nl_pid = tawcroot_rtnl_port_id();  /* the guest-visible pid */
		memcpy(&kbuf, &nl, sizeof nl);
		kern_len = (long)sizeof nl;
	} else if (kern_len > (long)sizeof(uint16_t) && kbuf.un.sun_family == AF_UNIX_FAMILY && !kbuf.un.sun_path[0]) {
		scope_tmp_stream((int)a, kbuf.un.sun_path, kern_len - (long)sizeof(uint16_t), 1);
	} else {
		reverse_translate_unix_sockaddr(&kbuf.un, &kern_len);
	}

	/* Copy back up to the guest's buffer cap (kernel truncates); write
	 * the FULL translated length to *addrlen regardless (kernel
	 * semantics — the guest learns the real size even when truncated). */
	uint32_t copy = (uint32_t)kern_len;
	if (copy > guest_cap) copy = guest_cap;
	if (copy > 0) {
		long ce = tawc_copy_to_guest(guest_addr, &kbuf, copy);
		if (ce < 0) return TAWC_EFAULT;
	}
	uint32_t report = (uint32_t)kern_len;
	long le = tawc_copy_to_guest(guest_lenp, &report, sizeof report);
	if (le < 0) return TAWC_EFAULT;
	return rv;
}

static long handle_getsockname(const tawcroot_syscall_args *args,
			       ucontext_t *uc)
{
	return getname_with_reverse(uc, TAWC_SYS_getsockname, args->a,
				    args->b, args->c, 0);
}

static long handle_getpeername(const tawcroot_syscall_args *args,
			       ucontext_t *uc)
{
	return getname_with_reverse(uc, TAWC_SYS_getpeername, args->a,
				    args->b, args->c, 0);
}

/* `accept` is RET_TRAP'd by Android's untrusted_app seccomp filter (the
 * app sandbox allows `accept4` but not the legacy `accept`). Glibc inside
 * a tawcroot-hosted chroot still calls the legacy `accept` for code that
 * predates SOCK_CLOEXEC, so without this handler gpg-agent et al see
 * accept return -ENOSYS and busy-loop on the accept-fail-then-retry path.
 *
 * Convert accept(fd, addr, addrlen) -> accept4(fd, addr, addrlen, 0):
 * the fourth flags arg defaults to 0 which has identical semantics to
 * accept. The accept4 syscall is allowed by Android's filter, so issuing
 * it from our stub IP gets through.
 *
 * The peer address out-param is reverse-translated like getpeername:
 * an AF_UNIX peer that bound a filesystem path would otherwise hand the
 * accepting server the HOST sun_path. */
static long handle_accept(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	long result = getname_with_reverse(uc, TAWC_SYS_accept4, args->a,
				    args->b, args->c, 0);
	if (result >= 0) tawcroot_tcp_record((int)result);
	return result;
}

/* accept4 carries flags in arg d; route through the same reverse-
 * translating path. Trapping it (not just legacy accept) is what makes
 * the peer-address reverse translation actually fire for modern
 * SOCK_CLOEXEC callers. */
static long handle_accept4(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	long result = getname_with_reverse(uc, TAWC_SYS_accept4, args->a,
				    args->b, args->c, args->d);
	if (result >= 0) tawcroot_tcp_record((int)result);
	return result;
}

/* getsockopt(SOL_SOCKET, SO_PEERGROUPS) of a guest peer: its virtual
 * supplementary groups from its beacon, not the Android app's kernel
 * groups. dbus-daemon passes these to polkit as UnixGroupIDs, and
 * Portal's admin rule (subject.isInGroup("sudo")) checks them. Kernel
 * contract: optlen too small -> ERANGE with the needed size. -ENOSYS
 * means "not a guest peer, forward to the kernel". */
static long peer_groups(const tawcroot_syscall_args *args)
{
	struct tawc_ucred cred = { 0 };
	uint32_t clen = sizeof cred;
	long rv = TAWC_RAW(TAWC_SYS_getsockopt, args->a, SOL_SOCKET_LEVEL,
			   SO_PEERCRED_OPT, (long)&cred, (long)&clen, 0);
	if (rv < 0 || clen < sizeof cred ||
	    cred.uid != (uint32_t)tawc_getuid())
		return TAWC_ENOSYS;
	uint32_t groups[32];
	int ng = tawcroot_id_beacon_peer_groups(cred.pid, 0, groups, 32);
	if (ng < 0) return TAWC_ENOSYS;
	if (ng > 32) ng = 32;
	uint32_t cap;
	if (tawc_copy_from_guest(&cap, sizeof cap,
				 (void *)(uintptr_t)args->e) < 0)
		return TAWC_EFAULT;
	uint32_t need = (uint32_t)ng * 4;
	if (tawc_copy_to_guest((void *)(uintptr_t)args->e, &need,
			       sizeof need) < 0)
		return TAWC_EFAULT;
	if (cap < need) return -34; /* ERANGE */
	if (need && tawc_copy_to_guest((void *)(uintptr_t)args->d, groups,
				       need) < 0)
		return TAWC_EFAULT;
	return 0;
}

/* getsockopt(SOL_SOCKET, SO_PEERCRED) hands back KERNEL credentials,
 * bypassing the virtual identity: server getuid() says 0 but the peer
 * shows the real app uid, so any peer-cred-authenticating server (tmux,
 * dbus-daemon, gpg-agent-style socket auth) rejects every guest client
 * (issue: tmux-so-peercred-real-uid-breaks-peer-cred-check). A peer
 * whose kernel uid is our own real uid IS a guest process; report it
 * under the querying task's own virtual identity (root-view servers
 * saw 0 in earlier revisions; the session bus runs as the virtual
 * desktop user and needs to see its own uid to accept its clients).
 * Keeping the pid real. A peer whose per-process shadow is not
 * reachable is indistinguishable from any other guest process — same
 * bounded stance as the rest of the identity model.
 *
 * Outgoing SCM_CREDENTIALS is rewritten in sendmsg (see
 * rewrite_scm_credentials): the kernel rejects virtual-identity creds
 * with EPERM, and libpulse/GDBus both send them on connect. Incoming
 * credentials are still left to the kernel — trapping recvmsg would tax
 * every Wayland/X11/dbus message, and no known workload authenticates
 * that way.
 *
 * Everything that isn't SO_PEERCRED forwards verbatim. The rewrite path
 * mirrors getname_with_reverse: issue the syscall into a local buffer,
 * edit, copy back honoring the guest's cap (the kernel clamps
 * SO_PEERCRED to min(optlen, sizeof ucred) and reports the clamped
 * length — issuing with our own clamped local length reproduces that). */
static long handle_getsockopt(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	void *guest_val  = (void *)(uintptr_t)args->d;
	void *guest_lenp = (void *)(uintptr_t)args->e;
	if ((int)args->b == SOL_SOCKET_LEVEL &&
	    (int)args->c == SO_PEERGROUPS_OPT && guest_val && guest_lenp) {
		long pg = peer_groups(args);
		if (pg != TAWC_ENOSYS) return pg;
	}
	if ((int)args->b != SOL_SOCKET_LEVEL ||
	    (int)args->c != SO_PEERCRED_OPT || !guest_val || !guest_lenp) {
		long result = TAWC_RAW(TAWC_SYS_getsockopt, args->a, args->b,
				args->c, args->d, args->e, 0);
		if (!result && args->b == 1 && args->c == 4)
			tawcroot_tcp_record((int)args->a);
		return result;
	}

	uint32_t guest_cap;
	long e = tawc_copy_from_guest(&guest_cap, sizeof guest_cap, guest_lenp);
	if (e < 0) return TAWC_EFAULT;
	if ((int32_t)guest_cap < 0) return TAWC_EINVAL;  /* kernel order */

	struct tawc_ucred cred = { 0 };
	uint32_t klen = guest_cap < sizeof cred ? guest_cap
					        : (uint32_t)sizeof cred;
	long rv = TAWC_RAW(TAWC_SYS_getsockopt, args->a, args->b, args->c,
			   (long)&cred, (long)&klen, 0);
	if (rv < 0) return rv;

	uint32_t real_uid = (uint32_t)tawc_getuid();
	if (klen >= 8 && cred.uid == real_uid) {
		/* Report the peer under the querying task's own virtual
		 * identity. A root-view server saw 0 before; but a
		 * daemon that virtually dropped to desktop (the session
		 * bus runs inside runuser -u desktop) saw the raw app
		 * uid and then rejected every desktop client — EXTERNAL
		 * auth claims the client's getuid() (1000) while the
		 * peer cred said the real kernel uid, so libdbus
		 * disconnects before the first reply ("Did not receive
		 * a reply"). Guest sessions are single-user, so
		 * server-view == client-view and euid/egid is the right
		 * peer answer for both. */
		uint32_t peer[4];
		if (klen >= sizeof cred && tawcroot_id_beacon_peer(cred.pid, peer)) {
			/* The peer's own virtual ids, from its beacon: the
			 * system bus runs as fake root and must tell its
			 * desktop clients from root ones (EXTERNAL auth
			 * compares the claimed getuid() with this). */
			cred.uid = peer[1];
			cred.gid = peer[3];
		} else {
			tawc_identity me;
			tawcroot_identity_get(&me);
			cred.uid = me.euid;
			if (klen >= sizeof cred) cred.gid = me.egid;
		}
	}

	if (klen > 0) {
		long ce = tawc_copy_to_guest(guest_val, &cred, klen);
		if (ce < 0) return TAWC_EFAULT;
	}
	long le = tawc_copy_to_guest(guest_lenp, &klen, sizeof klen);
	if (le < 0) return TAWC_EFAULT;
	return rv;
}

/* socket(AF_NETLINK, *, NETLINK_AUDIT) is denied by Android's SELinux
 * app policy with EACCES. libaudit consumers (Debian libpam, sshd built
 * with --with-linux-audit) only tolerate EINVAL/EPROTONOSUPPORT/
 * EAFNOSUPPORT from audit_open() — "kernel without CONFIG_AUDIT" — and
 * treat every other errno as a hard failure: pam_acct_mgmt returns
 * PAM_SYSTEM_ERR (breaking su/login/sshd rootfs-wide) and sshd fatals
 * on TTY logins from linux_audit_write_entry. Answer EPROTONOSUPPORT —
 * the exact errno netlink_create() gives for a protocol left
 * unregistered by an audit-less kernel — so the guest sees that
 * kernel. Everything else passes through. */
static long handle_socket(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	if ((int)args->a == AF_NETLINK_FAMILY &&
	    (int)args->c == NETLINK_AUDIT_PROTO)
		return TAWC_EPROTONOSUPPORT;
	/* NETLINK_ROUTE sockets are created fine, but are useless where
	 * the kernel denies bind and RTM_GETLINK — see rtnl_emu.c. */
	if ((int)args->a == AF_NETLINK_FAMILY &&
	    (int)args->c == NETLINK_ROUTE_PROTO && tawcroot_rtnl_denied()) {
		long stub = tawcroot_rtnl_open_stub(args->b);
		if (stub >= 0) return stub;
	}
	long rv = TAWC_RAW(TAWC_SYS_socket, args->a, args->b, args->c,
			   0, 0, 0);
	/* Substitute a silent stub only for the uevent monitor, and only
	 * once the kernel has actually refused us — see TAWC_UEVENT_TAG. */
	if (rv == TAWC_EACCES || rv == TAWC_EPERM) {
		if ((int)args->a == AF_NETLINK_FAMILY &&
		    (int)args->c == NETLINK_KOBJECT_UEVENT_PROTO) {
			long stub = open_uevent_stub(args->b);
			if (stub >= 0) return stub;
		}
	}
	return rv;
}

void tawcroot_socket_register(void)
{
	tawcroot_dispatch_install(TAWC_SYS_socket,      handle_socket);
	tawcroot_dispatch_install(TAWC_SYS_bind,        handle_bind);
	tawcroot_dispatch_install(TAWC_SYS_connect,     handle_connect);
	tawcroot_dispatch_install(__NR_listen,         handle_listen);
	tawcroot_dispatch_install(TAWC_SYS_accept,      handle_accept);
	tawcroot_dispatch_install(TAWC_SYS_accept4,     handle_accept4);
	tawcroot_dispatch_install(TAWC_SYS_sendto,      handle_sendto);
	tawcroot_dispatch_install(TAWC_SYS_sendmsg,     handle_sendmsg);
	tawcroot_dispatch_install(TAWC_SYS_getsockname, handle_getsockname);
	tawcroot_dispatch_install(TAWC_SYS_getpeername, handle_getpeername);
	tawcroot_dispatch_install(TAWC_SYS_getsockopt,  handle_getsockopt);
}
