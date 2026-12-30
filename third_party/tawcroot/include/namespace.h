/* Startup compatibility only; Android UID/SELinux remain the security boundary. */
#pragma once
#include <stdint.h>
struct tawc_namespace {
    int32_t init_pid;
    uint32_t user;
    uint32_t capabilities[6];
    int32_t maps[3];
    uint32_t pid_pending;  /* unshare(CLONE_NEWPID): next child is init */
    uint32_t outer_ids[4]; /* ruid, euid, rgid, egid outside the user ns */
    uint32_t net;          /* unshared a network namespace: rtnl changes are acked */
    /* user.max_user_namespaces as set inside the user ns: nested user
     * namespaces still allowed (bubblewrap --disable-userns writes 1). */
    uint32_t userns_limited;
    uint32_t userns_left;
    int32_t sysctl_fd1;    /* 1 + reserved dup of the written sysctl memfd */
    /* Unshared a mount namespace (root's bubblewrap needs no user ns):
     * mountinfo is the path view, as inside a user ns. */
    uint32_t mnt;
    uint32_t uts;          /* unshared the computer's name */
    /* That name here, once it is not the one Portal's file has. */
    char hostname[68];
    uint32_t other_root;   /* chroot or pivot_root left the session's root */
};
extern struct tawc_namespace tawcroot_namespace;
void tawcroot_namespace_register(void);
/* Whether a call is trapped only once a process is in a PID namespace. */
int tawcroot_namespace_pid_call(int nr);
void tawcroot_namespace_restore(void);
long tawcroot_namespace_open(const char *path, int flags);
int tawcroot_namespace_probe(const char *path);
#define TAWCROOT_NS_USER 1
#define TAWCROOT_NS_PID  2
#define TAWCROOT_NS_NET  3
#include <stddef.h>
struct stat;
struct statx;
int tawcroot_namespace_kind(const char *path);
int tawcroot_namespace_kind_at(int dirfd, const char *path, char *buf, size_t cap);
void tawcroot_namespace_stat(int kind, struct stat *out);
void tawcroot_namespace_statx(int kind, struct statx *out);
int tawcroot_namespace_bind_source(const char *guest_src);
const char *tawcroot_namespace_link_target(const char *path);
