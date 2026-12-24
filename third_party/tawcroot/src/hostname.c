/* The computer's name — see hostname.h. */

#include <stddef.h>
#include <stdint.h>
#include <ucontext.h>

#include "dispatch.h"
#include "errno_neg.h"
#include "hostname.h"
#include "identity.h"
#include "io.h"
#include "namespace.h"
#include "path.h"
#include "raw_sys.h"
#include "sysnr.h"
#include "tawc_string.h"
#include "tawc_uapi.h"
#include "usercopy.h"

#define NAME_FILE "run/portal/hostname"
#define NAME_MAX_LEN 64  /* __NEW_UTS_LEN */

/* Linux's `new_utsname`. */
struct uts { char sysname[65], nodename[65], release[65], version[65], machine[65], domain[65]; };

_Static_assert(sizeof tawcroot_namespace.hostname > NAME_MAX_LEN, "a whole name");

/* Portal's name for the computer into `name`; its length, 0 for none. */
static size_t read_name(char name[NAME_MAX_LEN + 1])
{
	long n = 0, len = 0;
	long fd = tawc_openat(tawcroot_rootfs_fd, NAME_FILE,
			      O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0);
	if (fd >= 0) {
		n = tawc_read((int)fd, name, NAME_MAX_LEN);
		tawc_close((int)fd);
	}
	while (len < n && name[len] && name[len] != '\n') len++;
	name[len] = 0;
	return (size_t)len;
}

void tawcroot_hostname_keep(void)
{
	char name[NAME_MAX_LEN + 1];
	size_t len;
	if (!tawcroot_namespace.hostname[0] && (len = read_name(name)))
		memcpy(tawcroot_namespace.hostname, name, len + 1);
}

static long handle_uname(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	struct uts uts;
	long result = TAWC_RAW(TAWC_SYS_uname, (long)&uts, 0, 0, 0, 0, 0);
	if (result < 0) return result;
	char name[NAME_MAX_LEN + 1];
	const char *own = tawcroot_namespace.hostname;
	size_t len = own[0] ? tawc_strlen(own) : read_name(name);
	if (len) {
		memset(uts.nodename, 0, sizeof uts.nodename);
		memcpy(uts.nodename, own[0] ? own : name, len);
	}
	return tawc_copy_to_guest((void *)(uintptr_t)args->a, &uts, sizeof uts);
}

static long handle_sethostname(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	char name[NAME_MAX_LEN + 1];
	long len = (long)args->b;
	if (tawcroot_identity_euid() != 0) return TAWC_EPERM;
	if (len < 0 || len > NAME_MAX_LEN) return TAWC_EINVAL;
	long result = tawc_copy_from_guest(name, (size_t)len, (void *)(uintptr_t)args->a);
	if (result < 0) return result;
	if (tawcroot_namespace.uts) {
		name[len] = 0;
		memcpy(tawcroot_namespace.hostname, name, (size_t)len + 1);
		return 0;
	}
	/* Another root's, or a sandbox's that has no say over the system. */
	if (tawcroot_namespace.user || tawcroot_namespace.hostname[0]) return TAWC_EPERM;
	name[len++] = '\n';
	long fd = tawc_openat(tawcroot_rootfs_fd, NAME_FILE,
			      O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC | O_NOFOLLOW, 0644);
	if (fd < 0) return fd;
	result = tawc_write((int)fd, name, (size_t)len);
	tawc_close((int)fd);
	return result < 0 ? result : 0;
}

void tawcroot_hostname_register(void)
{
	tawcroot_dispatch_install(TAWC_SYS_uname, handle_uname);
	tawcroot_dispatch_install(TAWC_SYS_sethostname, handle_sethostname);
}
