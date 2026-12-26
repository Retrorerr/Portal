/* Pure cBPF builder. See filter_build.h for the API contract.
 *
 * Lives in PROD_C_FOR_TESTS so the cleat orchestrator can build the
 * program in its own address space (without touching seccomp(2)) and
 * walk it through a tiny BPF interpreter for table-driven testing.
 *
 * This file MUST stay free of `raw_sys.h`, `fdtab.h`, or any header
 * that pulls in our process-globals — otherwise the hosted glibc test
 * build clashes with `_start`/raw-syscall expectations. The dispatch-
 * table source-of-truth is upstream of this builder; trap_nrs comes
 * in as a plain array.
 */

#include <stddef.h>
#include <stdint.h>

#include <linux/filter.h>
#include <linux/seccomp.h>
#include <linux/sched.h>

#include "errno_neg.h"
#include "filter_build.h"
#include "sysnr.h"

/* sock_filter constructors. Plain brace initializers (not compound
 * literals with an explicit cast — clang rejects those in array-
 * initializer position with `-Werror -Wmissing-braces`).
 *
 * sock_filter layout: { __u16 code, __u8 jt, __u8 jf, __u32 k }.
 *
 * <linux/filter.h> reuses `BPF_A` as an accumulator-source flag,
 * hence the TAWC_ prefix on these. */
#define TAWC_BPF_S(_code, _k)            { (_code), 0, 0, (_k) }
#define TAWC_BPF_J(_code, _k, _jt, _jf)  { (_code), (_jt), (_jf), (_k) }

/* A trap leaf: a jump to the shared address check at the end, whose place is
 * only known once everything before it is emitted. */
#define TAWC_TRAP_LEAF UINT32_MAX
#define TAWC_FILTER_MAX_TRAPS 256

struct builder {
	struct sock_filter *prog;
	size_t cap;
	size_t len;
	int reserved_fd_floor;
	int failed;
};

static void emit(struct builder *b, struct sock_filter ins)
{
	if (b->len >= b->cap) {
		b->failed = 1;
		return;
	}
	b->prog[b->len++] = ins;
}

#define EMIT(_ins) do {                                                    \
		const struct sock_filter _filter = _ins;                   \
		emit(b, _filter);                                          \
	} while (0)
#define EMIT_ALLOW() EMIT(TAWC_BPF_S(BPF_RET | BPF_K, SECCOMP_RET_ALLOW))
#define EMIT_TRAP()  EMIT(TAWC_BPF_S(BPF_JMP | BPF_JA, TAWC_TRAP_LEAF))

/* What happens to a number that has a handler. Ends in a leaf either way. */
static void emit_rule(struct builder *b, int nr)
{
	/* Never route shared-VM thread stack switches through a C handler.
	 * The vfork kind traps once, and repeats the call marked (lane.h). */
	if (nr == TAWC_SYS_clone) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 16));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JSET | BPF_K,
			CLONE_VM, 0, 3));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JSET | BPF_K,
			CLONE_VFORK, 0, 3));
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 20));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JSET | BPF_K,
			(uint32_t)(TAWCROOT_VFORK_MARK >> 32), 1, 0));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	/* fd-shape syscalls whose handlers only act on reserved fds
	 * (close/dup: our own fds; write: the namespace id-map memfds,
	 * which are reserved fds too) TRAP only at or above the
	 * floor. `write` and `dup` are among the hottest syscalls a
	 * desktop makes; below the floor they run natively. */
	if ((nr == TAWC_SYS_close || nr == TAWC_SYS_write ||
	     nr == TAWC_SYS_dup) && b->reserved_fd_floor > 0) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 16));
		/* args[0] >= floor → fall through to RET TRAP;
		 * else jump +1 to RET ALLOW. */
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K,
				(uint32_t)b->reserved_fd_floor, 0, 1));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	/* fcntl: reserved fds, the shm seal emulation, which applies
	 * to guest fds (F_ADD_SEALS 1033 / F_GET_SEALS 1034), and
	 * F_GETFL (3), whose access mode must hide the O_PATH stand-in
	 * for an unreadable directory (glibc's fdopendir refuses
	 * O_PATH with EBADF). F_GETFL is a per-fd setup call, not a
	 * per-I/O one. Everything else (F_SETFL, FD_CLOEXEC, locks) is
	 * native. */
	if (nr == TAWC_SYS_fcntl && b->reserved_fd_floor > 0) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 16));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K,
				(uint32_t)b->reserved_fd_floor, 4, 0));
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 24));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, 3 /* F_GETFL */, 2, 0));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K, 1033, 0, 2));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGT | BPF_K, 1034, 1, 0));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	/* ioctl: the handler answers only evdev requests (type 'E',
	 * emulated game pads), network interface requests
	 * (SIOCGIFNAME..SIOCGIFINDEX, 0x8910-0x8933, which Android
	 * refuses on some sockets) and the termios2 fallbacks
	 * (TCGETS2..TCSETSF2, 'T' 0x2A-0x2D). Every GPU, DRM, sound
	 * and terminal ioctl runs natively. */
	if (nr == TAWC_SYS_ioctl) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 24));
		EMIT(TAWC_BPF_S(BPF_ALU | BPF_AND | BPF_K, 0xff00));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, 'E' << 8, 6, 0));
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 24));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K, 0x8910, 0, 1));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGT | BPF_K, 0x8933, 0, 3));
		EMIT(TAWC_BPF_S(BPF_ALU | BPF_AND | BPF_K, 0xffff));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K, 0x542A, 0, 2));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGT | BPF_K, 0x542D, 1, 0));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	/* setrlimit(resource, ...) and prlimit64(pid, resource, ...):
	 * only RLIMIT_RTTIME (see handle_rttime_limit).
	 * ptrace(request, ...): only PTRACE_ATTACH (see handle_ptrace). */
	if (nr == TAWC_SYS_setrlimit ||
	    nr == TAWC_SYS_prlimit64 ||
	    nr == TAWC_SYS_ptrace) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS,
				nr == TAWC_SYS_prlimit64 ? 24 : 16));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K,
				nr == TAWC_SYS_ptrace ?
				16 /* PTRACE_ATTACH */ : 15 /* RLIMIT_RTTIME */, 0, 1));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	/* mprotect: only PROT_GROWSDOWN requests (glibc making the
	 * main stack executable). JITs, Wine and ld.so call mprotect
	 * constantly; everything else runs natively. */
	if (nr == TAWC_SYS_mprotect) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 32));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JSET | BPF_K,
				0x01000000u /* PROT_GROWSDOWN */, 0, 1));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	/* mmap: only 4 GiB or more (high word of the length) at a hint
	 * past a 39-bit address space (see handle_mmap). */
	if (nr == TAWC_SYS_mmap) {
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 28));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, 0, 3, 0));
		EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 20));
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K,
				1u << (39 - 32), 0, 1));
		EMIT_TRAP();
		EMIT_ALLOW();
		return;
	}
	EMIT_TRAP();
}

/* Find the number held in A among sorted[lo..hi). */
static void emit_search(struct builder *b, const uint16_t *sorted, size_t lo, size_t hi)
{
	if (hi - lo == 1) {
		EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, sorted[lo], 1, 0));
		EMIT_ALLOW();
		emit_rule(b, sorted[lo]);
		return;
	}
	const size_t mid = lo + (hi - lo) / 2;
	EMIT(TAWC_BPF_J(BPF_JMP | BPF_JGE | BPF_K, sorted[mid], 0, 1));
	/* Conditional jumps reach 255 instructions, this one any distance. */
	const size_t jump = b->len;
	EMIT(TAWC_BPF_S(BPF_JMP | BPF_JA, 0));
	emit_search(b, sorted, lo, mid);
	if (!b->failed) b->prog[jump].k = (uint32_t)(b->len - jump - 1);
	emit_search(b, sorted, mid, hi);
}

/* The number alone decides for every syscall without a handler, and nothing
 * but arch and number is loaded on the way there. The kernel (5.11 and later)
 * proves such numbers always allowed and stops running filters for them, so
 * they cost what they do outside. A load of anything else before that point
 * would lose this for all of them. */
long tawcroot_build_filter(struct sock_filter *prog, size_t prog_cap,
			   const int *trap_nrs, size_t n_traps,
			   uint64_t stub_ret_addr,
			   int reserved_fd_floor,
			   uint32_t audit_arch)
{
	if (!prog || prog_cap == 0) return TAWC_EINVAL;
	if (n_traps > TAWC_FILTER_MAX_TRAPS) return TAWC_E2BIG;

	/* Guest signal handlers can edit ucontext directly, bypassing
	 * sigprocmask. Sanitize their restored mask; our own returns use the
	 * allowlisted raw stub and do not recursively trap. */
	uint16_t sorted[TAWC_FILTER_MAX_TRAPS + 1] = { TAWC_SYS_rt_sigreturn };
	size_t count = 1;
	for (size_t t = 0; t < n_traps; t++) {
		if (trap_nrs[t] < 0 || trap_nrs[t] > (int)UINT16_MAX) return TAWC_EINVAL;
		const uint16_t nr = (uint16_t)trap_nrs[t];
		size_t at = count;
		while (at > 0 && sorted[at - 1] > nr) at--;
		if (at > 0 && sorted[at - 1] == nr) continue;
		for (size_t i = count; i > at; i--) sorted[i] = sorted[i - 1];
		sorted[at] = nr;
		count++;
	}

	struct builder builder = {
		.prog = prog, .cap = prog_cap, .reserved_fd_floor = reserved_fd_floor,
	};
	struct builder *b = &builder;
	EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 4));
	EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, audit_arch, 1, 0));
	EMIT(TAWC_BPF_S(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
	EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 0));
	emit_search(b, sorted, 0, count);

	/* Every trap leaf lands here. tawcroot's own calls come from one stub. */
	const size_t check = b->len;
	EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 8));
	EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, (uint32_t)stub_ret_addr, 0, 3));
	EMIT(TAWC_BPF_S(BPF_LD | BPF_W | BPF_ABS, 12));
	EMIT(TAWC_BPF_J(BPF_JMP | BPF_JEQ | BPF_K, (uint32_t)(stub_ret_addr >> 32), 0, 1));
	EMIT_ALLOW();
	EMIT(TAWC_BPF_S(BPF_RET | BPF_K, SECCOMP_RET_TRAP));
	if (b->failed) return TAWC_E2BIG;
	for (size_t i = 0; i < check; i++)
		if (prog[i].code == (BPF_JMP | BPF_JA) && prog[i].k == TAWC_TRAP_LEAF)
			prog[i].k = (uint32_t)(check - i - 1);
	return (long)b->len;
}
