/* Bounded namespace startup model, not kernel isolation. No application names
 * or command-line detection. State follows the runtime's exec-state transport. */
#include <linux/sched.h>
#include <linux/capability.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <asm/unistd.h>
#include <sys/stat.h>
#include "namespace.h"
#include "chroot.h"
#include "path_scratch.h"
#include "proc_shadow.h"
#include "dispatch.h"
#include "filter_build.h"
#include "errno_neg.h"
#include "identity.h"
#include "fdtab.h"
#include "io.h"
#include "lane.h"
#include "raw_sys.h"
#include "tawc_string.h"
#include "tawc_uapi.h"
#include "usercopy.h"

/* Stripped from clone(2) and answered by unshare(2), as PRoot does:
 * Android kernels lack most of these, and the ones a sandbox checks are
 * emulated here (user, PID) or path-local (mount: binds are per process). */
#define NS_FLAGS (CLONE_NEWUSER | CLONE_NEWPID | CLONE_NEWNET | CLONE_NEWNS | \
                  CLONE_NEWIPC | CLONE_NEWUTS | CLONE_NEWCGROUP)
#ifndef CLONE_NEWTIME
#define CLONE_NEWTIME 0x80
#endif
struct tawc_namespace tawcroot_namespace;

int tawcroot_namespace_kind(const char *path)
{
    if (tawc_streq(path, "/proc/self/ns/user")) return TAWCROOT_NS_USER;
    if (tawc_streq(path, "/proc/self/ns/pid")) return TAWCROOT_NS_PID;
    if (tawc_streq(path, "/proc/self/ns/net")) return TAWCROOT_NS_NET;
    return 0;
}

int tawcroot_namespace_probe(const char *path)
{
    return tawcroot_namespace_kind(path) != 0;
}

/* The same through another spelling of /proc (bubblewrap's
 * /oldroot/proc/self/ns/user, a /proc dirfd). Only names ending in an
 * emulated ns entry pay for the alias lookup. */
int tawcroot_namespace_kind_at(int dirfd, const char *path, char *buf, size_t cap)
{
    int kind = tawcroot_namespace_kind(path);
    if (kind) return kind;
    size_t n = tawc_strlen(path);
    if (!((n >= 8 && tawc_streq(path + n - 8, "/ns/user")) ||
          (n >= 7 && tawc_streq(path + n - 7, "/ns/pid")) ||
          (n >= 7 && tawc_streq(path + n - 7, "/ns/net"))))
        return 0;
    if (tawcroot_proc_alias(dirfd, path, buf, cap) <= 0) return 0;
    return tawcroot_namespace_kind(buf);
}

/* Handles opened from a namespace file are memfds of this name, so a
 * later /proc/self/fd/N spelling (bubblewrap 0.12+ binds by O_PATH fd)
 * is still recognized. */
#define NSFS_MEMFD "tawcroot-nsfs"

static const unsigned long ns_ino[] = { 0, 4026531837UL, 4026531836UL, 4026531840UL };

/* What readlink answers for a probe path whose namespace the kernel lacks:
 * the init namespaces' well-known inode numbers. Shell checks (`[ -L ]`)
 * and readlink then see the namespace the emulation provides. */
const char *tawcroot_namespace_link_target(const char *path)
{
    switch (tawcroot_namespace_kind(path)) {
    case TAWCROOT_NS_USER: return "user:[4026531837]";
    case TAWCROOT_NS_PID: return "pid:[4026531836]";
    case TAWCROOT_NS_NET: return "net:[4026531840]";
    }
    return 0;
}

/* stat through the link: an nsfs file (empty, 0444, the inode readlink
 * names). Without it readlink and access said the file exists while
 * stat and open said ENOENT, and Flatpak's open_namespace_fd_if_needed
 * (stat both, join when the inodes differ) never joined the app's user
 * namespace: bubblewrap's --ro-bind-try /proc/self/ns/user /run/.userns
 * was skipped, then the sub-sandbox's --assert-userns-disabled failed. */
void tawcroot_namespace_stat(int kind, struct stat *out)
{
    memset(out, 0, sizeof *out);
    out->st_dev = (__typeof__(out->st_dev))TAWC_MKDEV(0, 4);
    out->st_ino = (__typeof__(out->st_ino))ns_ino[kind];
    out->st_mode = S_IFREG | 0444;
    out->st_nlink = 1;
    out->st_blksize = 4096;
}

void tawcroot_namespace_statx(int kind, struct statx *out)
{
    memset(out, 0, sizeof *out);
    out->stx_mask = STATX_BASIC_STATS;
    out->stx_dev_major = 0;
    out->stx_dev_minor = 4;
    out->stx_ino = ns_ino[kind];
    out->stx_mode = (uint16_t)(S_IFREG | 0444);
    out->stx_nlink = 1;
    out->stx_blksize = 4096;
}

/* Whether a bind's source is a namespace file (bubblewrap --ro-bind-try
 * /proc/self/ns/user /run/.userns, which Flatpak sub-sandboxes later
 * join); handle_mount binds the mount point onto itself instead. */
int tawcroot_namespace_bind_source(const char *guest_src)
{
    if (!guest_src) return 0;
    TAWCROOT_PATH_SCRATCH_AUTO(s);
    if (tawc_copy_string_from_guest(s->buf[0], TAWCROOT_PATH_SCRATCH_SIZE, guest_src) < 0)
        return 0;
    int kind = tawcroot_namespace_kind_at(AT_FDCWD, s->buf[0], s->buf[1],
                                          TAWCROOT_PATH_SCRATCH_SIZE);
    if (kind) return kind;
    int fd = tawcroot_proc_self_fd_num(s->buf[0]);
    if (fd < 0) return 0;
    long n = tawc_proc_fd_path(s->buf[1], TAWCROOT_PATH_SCRATCH_SIZE, fd, "");
    if (n < 0) return 0;
    long r = TAWC_RAW(TAWC_SYS_readlinkat, AT_FDCWD, (long)s->buf[1], (long)s->buf[2],
                      TAWCROOT_PATH_SCRATCH_SIZE - 1, 0, 0);
    if (r <= 0) return 0;
    s->buf[2][r] = 0;
    return tawc_starts_with(s->buf[2], "/memfd:" NSFS_MEMFD) ? TAWCROOT_NS_USER : 0;
}

static long new_user(void)
{
    struct tawc_namespace *ns = &tawcroot_namespace;
    /* Allocate before publishing user state. Descriptor allocation failures
     * must not appear to have successfully created a namespace. */
    int fds[3];
    for (int i = 0; i < 3; ++i) {
        long fd = tawc_memfd_create("tawcroot-id-map", 2);
        if (fd < 0) {
            while (i) tawc_close(fds[--i]);
            return fd;
        }
        fds[i] = (int)fd;
    }
    int reserved[3];
    for (int i = 0; i < 3; ++i) {
        long fd = tawcroot_fd_reserve(fds[i]);
        if (fd < 0) {
            for (int j = i; j < 3; ++j) tawc_close(fds[j]);
            for (int j = 0; j < i; ++j) {
                tawcroot_fd_forget_reserved(reserved[j]);
                tawc_close(reserved[j]);
            }
            return fd;
        }
        reserved[i] = (int)fd;
        (void)tawc_fcntl((int)fd, F_SETFD, 0);
    }
    if (ns->user)
        for (int i = 0; i < 3; ++i) {
            tawcroot_fd_forget_reserved(ns->maps[i]);
            tawc_close(ns->maps[i]);
        }
    memcpy(ns->maps, reserved, sizeof reserved);
    if (!ns->user) {
        /* What other processes see (status Uid:, SO_PEERCRED): the kernel
         * maps a userns member's ids back out, so ids set inside (the
         * sandbox's uid 0) must not leak to the parent namespace. */
        tawc_identity id;
        tawcroot_identity_get(&id);
        ns->outer_ids[0] = id.ruid; ns->outer_ids[1] = id.euid;
        ns->outer_ids[2] = id.rgid; ns->outer_ids[3] = id.egid;
    }
    (void)tawc_write(ns->maps[2], "allow\n", 6);
    ns->user = 1;
    ns->capabilities[0] = ns->capabilities[1] = 0xffffffffu;
    ns->capabilities[3] = ns->capabilities[4] = 0x1ff;
    ns->capabilities[2] = ns->capabilities[5] = 0;
    return 0;
}

void tawcroot_namespace_restore(void)
{
    tawcroot_namespace.sysctl_fd1 = 0;  /* CLOEXEC: gone after exec */
    if (tawcroot_namespace.user)
        for (int i = 0; i < 3; ++i)
            (void)tawcroot_fd_record_reserved(tawcroot_namespace.maps[i]);
}

/* user.max_user_namespaces: per user namespace in the kernel, and
 * unreadable on Android. Writes set the emulated limit (namespace_write). */
static long userns_sysctl_open(int flags)
{
    struct tawc_namespace *ns = &tawcroot_namespace;
    int cloexec = (flags & O_CLOEXEC) ? 1 : 0;
    long fd = tawc_memfd_create("max_user_namespaces", 2 | cloexec);
    if (fd < 0) return fd;
    if ((flags & O_ACCMODE) == O_RDONLY) {
        char text[16];
        size_t n = 0;
        uint32_t v = ns->userns_limited ? ns->userns_left : 63432;
        char digits[12];
        size_t d = 0;
        do { digits[d++] = (char)('0' + v % 10); v /= 10; } while (v);
        while (d) text[n++] = digits[--d];
        text[n++] = '\n';
        (void)tawc_write((int)fd, text, n);
        (void)tawc_lseek((int)fd, 0, SEEK_SET);
        return fd;
    }
    if (!ns->user) { tawc_close((int)fd); return TAWC_EPERM; }
    /* The guest writes natively (write traps only reserved fds); our
     * reserved dup reads the value back when a namespace is charged. */
    long keep = tawc_fcntl((int)fd, F_DUPFD_CLOEXEC, 0);
    if (keep >= 0) keep = tawcroot_fd_reserve((int)keep);
    if (keep < 0) { tawc_close((int)fd); return keep; }
    if (ns->sysctl_fd1) {
        tawcroot_fd_forget_reserved(ns->sysctl_fd1 - 1);
        tawc_close(ns->sysctl_fd1 - 1);
    }
    ns->sysctl_fd1 = (int32_t)keep + 1;
    return fd;
}

/* Apply a value written to the sysctl since the last charge. */
static void userns_sysctl_apply(void)
{
    struct tawc_namespace *ns = &tawcroot_namespace;
    if (!ns->sysctl_fd1) return;
    int fd = ns->sysctl_fd1 - 1;
    char text[16];
    long n = TAWC_RAW(TAWC_SYS_pread64, fd, (long)text, sizeof text - 1, 0, 0, 0);
    if (n <= 0) return;
    text[n] = 0;
    (void)TAWC_RAW(TAWC_SYS_ftruncate, fd, 0, 0, 0, 0, 0);
    uint64_t v = 0;
    const char *t = text;
    if (*t < '0' || *t > '9') return;
    while (*t >= '0' && *t <= '9' && v <= 0x7fffffff) v = v * 10 + (uint64_t)(*t++ - '0');
    if (v > 0x7fffffff) return;
    if (!ns->userns_limited || v < ns->userns_left) ns->userns_left = (uint32_t)v;
    ns->userns_limited = 1;
}

long tawcroot_namespace_open(const char *path, int flags)
{
    if (tawc_streq(path, "/proc/sys/user/max_user_namespaces") &&
        !(flags & (O_CREAT | O_DIRECTORY | O_PATH)))
        return userns_sysctl_open(flags);
    /* A namespace handle (setns, nsenter, Flatpak's --userns fd): an
     * empty file, read-only like nsfs. */
    if (tawcroot_namespace_kind(path)) {
        if (flags & O_DIRECTORY) return TAWC_ENOTDIR;
        if (!(flags & O_PATH) && (flags & O_ACCMODE) != O_RDONLY) return TAWC_EACCES;
        return tawc_memfd_create(NSFS_MEMFD, (flags & O_CLOEXEC) ? 1 : 0);
    }
    if (!tawcroot_namespace.user || !tawc_starts_with(path, "/proc/")) return TAWC_ENOSYS;
    const char *leaf = path + 6;
    if (tawc_starts_with(leaf, "self/")) leaf += 5;
    else {
        long pid = 0;
        while (*leaf >= '0' && *leaf <= '9') {
            pid = pid * 10 + *leaf++ - '0';
            if (pid > 0x7fffffff) return TAWC_ENOSYS;
        }
        if (*leaf != '/' || (pid != tawc_getpid() &&
            !(pid == 1 && tawcroot_namespace.init_pid == tawc_getpid()))) return TAWC_ENOSYS;
        ++leaf;
    }
    int kind = tawc_streq(leaf, "uid_map") ? 0 : tawc_streq(leaf, "gid_map") ? 1 :
        tawc_streq(leaf, "setgroups") ? 2 : -1;
    if (kind < 0) return TAWC_ENOSYS;
    if (flags & (O_CREAT | O_EXCL | O_DIRECTORY | O_PATH | O_TRUNC)) return TAWC_EINVAL;
    int fd = tawcroot_namespace.maps[kind];
    if ((flags & O_ACCMODE) == O_RDONLY) {
        char data[128];
        long n = TAWC_RAW(TAWC_SYS_pread64, fd, (long)data, sizeof data, 0, 0, 0);
        if (n < 0) return n;
        long copy = tawc_memfd_create("tawcroot-map-read", 2 | ((flags & O_CLOEXEC) ? 1 : 0));
        if (copy < 0) return copy;
        long written = tawc_write((int)copy, data, (size_t)n);
        if (written != n) { tawc_close((int)copy); return written < 0 ? written : TAWC_EIO; }
        (void)tawc_lseek((int)copy, 0, SEEK_SET);
        (void)tawc_fcntl((int)copy, 1033, 8); /* F_ADD_SEALS, F_SEAL_WRITE */
        return copy;
    }
    /* Write-only or read-write (bubblewrap): both write the map. */
    if ((flags & O_ACCMODE) == O_ACCMODE) return TAWC_EINVAL;
    (void)tawc_lseek(fd, 0, SEEK_SET);
    return tawc_fcntl(fd, (flags & O_CLOEXEC) ? F_DUPFD_CLOEXEC : F_DUPFD, 0);
}

/* A user namespace counts against the limit set above it (ENOSPC). */
static long charge_user(void)
{
    struct tawc_namespace *ns = &tawcroot_namespace;
    userns_sysctl_apply();
    if (!ns->userns_limited) return 0;
    if (!ns->userns_left) return TAWC_ENOSPC;
    ns->userns_left--;
    return 0;
}

/* getpid and getppid answer differently only inside a PID namespace, so
 * they are trapped only there. Everywhere else they run natively: libglvnd
 * asks for the pid in every EGL and GLX call, and a trap costs 2 us. */
int tawcroot_namespace_pid_call(int nr)
{
    return nr == TAWC_SYS_getpid || nr == TAWC_SYS_getppid;
}

/* A second filter on top of the session's, inherited by every descendant.
 * The caller is a fresh single-threaded child. */
extern char tawcroot_raw_syscall_ret[];
static long trap_pid_calls(void)
{
    const int calls[] = { TAWC_SYS_getpid, TAWC_SYS_getppid };
    struct sock_filter prog[32];
    long n = tawcroot_build_filter(prog, sizeof prog / sizeof prog[0], calls, 2,
                                   (uint64_t)(uintptr_t)&tawcroot_raw_syscall_ret[0],
                                   0, TAWCROOT_AUDIT_ARCH);
    if (n < 0) return n;
    struct sock_fprog fprog = { .len = (unsigned short)n, .filter = prog };
    return tawc_seccomp(SECCOMP_SET_MODE_FILTER, 0, &fprog);
}

static long clone_namespace(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    unsigned long flags = (unsigned long)a->a;
    if (flags & (CLONE_VM | CLONE_THREAD)) return TAWC_EINVAL;
    if ((flags & CLONE_NEWUSER) && charge_user() < 0) return TAWC_ENOSPC;
    if ((flags & CLONE_NEWUSER) && (flags & CLONE_FS)) return TAWC_EINVAL;
    if (flags & CLONE_FS) {
        long error = tawcroot_fs_share();
        if (error < 0) return error;
    }
    uint64_t mask = tawcroot_lane_enter_fork();
    long result = TAWC_RAW(TAWC_SYS_clone, flags & ~NS_FLAGS, 0, a->c, a->d, a->e, 0);
    tawcroot_lane_forked(result, mask);
    if (!result) {
        if (!(flags & CLONE_FS)) tawcroot_fs_detach();
        if ((flags & CLONE_NEWPID) || tawcroot_namespace.pid_pending) {
            if (!tawcroot_namespace.init_pid && trap_pid_calls() < 0) tawc_exit_group(125);
            tawcroot_namespace.init_pid = (int)tawc_getpid();
        }
        tawcroot_namespace.pid_pending = 0;
        if (flags & CLONE_NEWNET) tawcroot_namespace.net = 1;
        if (flags & CLONE_NEWNS) tawcroot_namespace.mnt = 1;
        if (flags & CLONE_NEWUTS) tawcroot_namespace.uts = 1;
        if ((flags & CLONE_NEWUSER) && new_user() < 0) tawc_exit_group(125);
        if (a->b) {
#if defined(__aarch64__)
            uc->uc_mcontext.sp = (unsigned long)a->b;
#else
            uc->uc_mcontext.gregs[REG_RSP] = a->b;
#endif
        }
    } else if (result > 0) {
        /* Only the first child of an unshared PID namespace is its init. */
        tawcroot_namespace.pid_pending = 0;
    }
    return result;
}

static long unshare_namespace(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    (void)uc;
    unsigned long flags = (unsigned long)a->a;
    const unsigned long real = CLONE_FS | CLONE_FILES | CLONE_SYSVSEM;
    if (flags & ~(NS_FLAGS | CLONE_NEWTIME | real)) return TAWC_EINVAL;
    long result = (flags & real) ? TAWC_RAW(TAWC_SYS_unshare, flags & real, 0, 0, 0, 0, 0) : 0;
    if (!result && (flags & CLONE_NEWPID)) tawcroot_namespace.pid_pending = 1;
    if (!result && (flags & CLONE_NEWNET)) tawcroot_namespace.net = 1;
    if (!result && (flags & CLONE_NEWNS)) tawcroot_namespace.mnt = 1;
    if (!result && (flags & CLONE_NEWUTS)) tawcroot_namespace.uts = 1;
    if (!result && (flags & CLONE_FS)) tawcroot_fs_detach();
    if (!result && (flags & CLONE_NEWUSER)) result = charge_user();
    if (!result && (flags & CLONE_NEWUSER)) result = new_user();
    return result;
}

static long namespace_pid(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    (void)uc;
    long pid = TAWC_RAW(a->nr, 0, 0, 0, 0, 0, 0);
    int init = tawcroot_namespace.init_pid;
    if (!init) return pid;
    if (a->nr == TAWC_SYS_getppid && tawc_getpid() == init) return 0;
    return pid == init ? 1 : pid;
}

static long namespace_cap(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    (void)uc;
    if (!tawcroot_namespace.user) {
        long rv = TAWC_RAW(a->nr, a->a, a->b, 0, 0, 0, 0);
        if (rv && !(a->nr == __NR_capset && rv == TAWC_EPERM && tawcroot_identity_fake_caps()))
            return rv;
        /* Overlay only our own virtual identity bits in the first
         * capability word (common to all three Linux ABI versions).
         * Leave version probes and queries about other tasks alone. */
        struct __user_cap_header_struct self;
        if (!a->b || tawc_copy_from_guest(&self, sizeof self, (void *)a->a) < 0 ||
            (self.pid && self.pid != tawc_getpid())) return rv;
        struct __user_cap_data_struct data;
        if (tawc_copy_from_guest(&data, sizeof data, (void *)a->b) < 0) return TAWC_EFAULT;
        if (a->nr == __NR_capset)
            return tawcroot_identity_capset(data.effective, data.permitted);
        uint32_t effective, permitted;
        tawcroot_identity_capget(&effective, &permitted);
        data.effective |= effective;
        data.permitted |= permitted;
        return tawc_copy_to_guest((void *)a->b, &data, sizeof data);
    }
    struct __user_cap_header_struct header;
    if (tawc_copy_from_guest(&header, sizeof header, (void *)a->a) < 0) return TAWC_EFAULT;
    if (header.version != _LINUX_CAPABILITY_VERSION_3 && header.version != _LINUX_CAPABILITY_VERSION_2)
        return TAWC_EINVAL;
    if (header.pid && header.pid != tawc_getpid() &&
        !(header.pid == 1 && tawcroot_namespace.init_pid == tawc_getpid())) return TAWC_ESRCH;
    if (a->nr == __NR_capget)
        return tawc_copy_to_guest((void *)a->b, tawcroot_namespace.capabilities, sizeof tawcroot_namespace.capabilities);
    uint32_t next[6];
    if (tawc_copy_from_guest(next, sizeof next, (void *)a->b) < 0) return TAWC_EFAULT;
    for (int i = 0; i < 6; i += 3)
        if ((next[i] & ~next[i+1]) || (next[i+1] & ~tawcroot_namespace.capabilities[i+1]) ||
            (next[i+2] & ~(tawcroot_namespace.capabilities[i+2] | tawcroot_namespace.capabilities[i+1])))
            return TAWC_EPERM;
    memcpy(tawcroot_namespace.capabilities, next, sizeof next);
    return 0;
}

static int valid_extent(const char *text)
{
    uint64_t values[3];
    for (int i = 0; i < 3; ++i) {
        while (*text == ' ' || *text == '\t' || *text == '\n') ++text;
        if (*text < '0' || *text > '9') return 0;
        uint64_t value = 0;
        while (*text >= '0' && *text <= '9') {
            value = value * 10 + *text++ - '0';
            if (value > UINT32_MAX) return 0;
        }
        values[i] = value;
    }
    while (*text == ' ' || *text == '\t' || *text == '\n') ++text;
    return !*text && values[2] && values[0] + values[2] <= UINT32_MAX &&
        values[1] + values[2] <= UINT32_MAX;
}

static long namespace_write(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    (void)uc;
    if (tawcroot_namespace.user) {
        struct stat st;
        if (!TAWC_RAW(TAWC_SYS_fstat, a->a, (long)&st, 0, 0, 0, 0))
            for (int i = 0; i < 3; ++i) {
                struct stat other;
                if (TAWC_RAW(TAWC_SYS_fstat, tawcroot_namespace.maps[i], (long)&other, 0, 0, 0, 0) ||
                    st.st_dev != other.st_dev || st.st_ino != other.st_ino) continue;
                char text[128];
                if (a->c <= 0 || a->c >= (long)sizeof text) return TAWC_EINVAL;
                if (tawc_copy_from_guest(text, (size_t)a->c, (void *)a->b) < 0) return TAWC_EFAULT;
                text[a->c] = 0;
                if (strlen(text) != (size_t)a->c) return TAWC_EINVAL;
                if (i < 2) {
                    if (other.st_size) return TAWC_EPERM;
                    if (!valid_extent(text)) return TAWC_EINVAL;
                } else if (!tawc_streq(text, "deny") && !tawc_streq(text, "deny\n")) return TAWC_EINVAL;
                long result = tawc_write((int)a->a, text, (size_t)a->c);
                if (result > 0) (void)tawc_fcntl(tawcroot_namespace.maps[i], 1033, 8);
                return result;
            }
    }
    return TAWC_RAW(TAWC_SYS_write, a->a, a->b, a->c, 0, 0, 0);
}

static long namespace_signal(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    (void)uc;
    long pid = a->a;
    if (pid == 1 && tawcroot_namespace.init_pid) pid = tawcroot_namespace.init_pid;
    return TAWC_RAW(a->nr, pid, a->b, a->c, 0, 0, 0);
}

/* setns: there are no other kernel namespaces to join, so joins succeed
 * without effect (PRoot parity), except for what a joined *user*
 * namespace carries. Flatpak sub-sandboxes (flatpak-spawn --sandbox
 * --expose-pids: WebKitGTK, every Zypak Chromium/Electron app) join the
 * app's user namespace with bubblewrap --userns/--userns2 and then
 * --assert-userns-disabled: unshare(CLONE_NEWUSER) must fail, because the
 * app sandbox was made with --disable-userns and the kernel keeps that
 * exhausted limit on the namespace. The emulated namespace's state lives
 * in its members' memory, out of the joiner's reach, so a user-ns join
 * takes the limit every namespace a guest can join has: Flatpak makes
 * its sandboxes with nesting disabled and bubblewrap --disable-userns
 * does the same, and nothing else in a session creates namespaces for
 * others to join. */
static long setns_namespace(const tawcroot_syscall_args *a, ucontext_t *uc)
{
    (void)uc;
    int fd = (int)a->a;
    unsigned long nstype = (unsigned long)a->b;
    if (tawc_fcntl(fd, F_GETFD, 0) < 0) return TAWC_EBADF;
    if (nstype & ~(unsigned long)(NS_FLAGS | CLONE_NEWTIME)) return TAWC_EINVAL;
    if (nstype & CLONE_NEWUSER) {
        struct tawc_namespace *ns = &tawcroot_namespace;
        userns_sysctl_apply();
        ns->userns_limited = 1;
        ns->userns_left = 0;
    }
    return 0;
}

void tawcroot_namespace_register(void)
{
    tawcroot_dispatch_install(TAWC_SYS_setns, setns_namespace);
    tawcroot_dispatch_install(TAWC_SYS_clone, clone_namespace);
    tawcroot_dispatch_install(TAWC_SYS_unshare, unshare_namespace);
    tawcroot_dispatch_install(TAWC_SYS_getpid, namespace_pid);
    tawcroot_dispatch_install(TAWC_SYS_getppid, namespace_pid);
    tawcroot_dispatch_install(__NR_capget, namespace_cap);
    tawcroot_dispatch_install(__NR_capset, namespace_cap);
    tawcroot_dispatch_install(TAWC_SYS_write, namespace_write);
    tawcroot_dispatch_install(__NR_kill, namespace_signal);
    tawcroot_dispatch_install(__NR_tgkill, namespace_signal);
}
