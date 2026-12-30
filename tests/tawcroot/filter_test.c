/* Runs tawcroot's syscall filter against a plain statement of what it must do.
 * Built and started by tests/tawcroot_filter.rs. */
#include "filter_build.h"
#include "sysnr.h"

#define ARCH AUDIT_ARCH_AARCH64
#define FLOOR 1000
#define STUB 0x7123456789abULL
#define ELSEWHERE 0x5500001234ULL

static struct sock_filter prog[4096];
static long length;

/* What the kernel does with a filter. `touched` is set when the answer needed
 * more than the architecture and the number. */
static uint32_t run(const struct seccomp_data *data, int *touched)
{
	uint32_t a = 0;
	*touched = 0;
	for (long pc = 0;; pc++) {
		if (pc < 0 || pc >= length) {
			fprintf(stderr, "ran past the end at %ld\n", pc);
			exit(1);
		}
		const struct sock_filter *f = &prog[pc];
		switch (f->code) {
		case BPF_LD | BPF_W | BPF_ABS:
			if (f->k != offsetof(struct seccomp_data, nr) &&
			    f->k != offsetof(struct seccomp_data, arch))
				*touched = 1;
			a = *(const uint32_t *)((const char *)data + f->k);
			break;
		case BPF_ALU | BPF_AND | BPF_K: a &= f->k; break;
		case BPF_JMP | BPF_JA: pc += f->k; break;
		case BPF_JMP | BPF_JEQ | BPF_K: pc += a == f->k ? f->jt : f->jf; break;
		case BPF_JMP | BPF_JGE | BPF_K: pc += a >= f->k ? f->jt : f->jf; break;
		case BPF_JMP | BPF_JGT | BPF_K: pc += a > f->k ? f->jt : f->jf; break;
		case BPF_JMP | BPF_JSET | BPF_K: pc += a & f->k ? f->jt : f->jf; break;
		case BPF_RET | BPF_K: return f->k;
		default:
			fprintf(stderr, "unknown instruction %#x\n", f->code);
			exit(1);
		}
	}
}

static int must_trap(int nr, const uint64_t *arg, int floor)
{
	const uint32_t first = (uint32_t)arg[0], second = (uint32_t)arg[1];
	switch (nr) {
	case TAWC_SYS_clone:
		return !(first & CLONE_VM) || !(arg[0] & TAWCROOT_CLONE_MARK);
	case TAWC_SYS_close:
	case TAWC_SYS_write:
	case TAWC_SYS_dup:
		return !floor || first >= (uint32_t)floor;
	case TAWC_SYS_fcntl:
		return !floor || first >= (uint32_t)floor || second == 3 || second == 1033 || second == 1034;
	case TAWC_SYS_ioctl:
		return (second & 0xff00) == 'E' << 8 || second == 0x8933 ||
		       ((second & 0xffff) >= 0x542a && (second & 0xffff) <= 0x542d);
	case TAWC_SYS_setrlimit: return first == 15;
	case TAWC_SYS_prlimit64: return second == 15;
	case TAWC_SYS_ptrace: return first == 16;
	case TAWC_SYS_mprotect: return !!(arg[2] & 0x01000000);
	case TAWC_SYS_mmap: return arg[1] >> 32 && arg[0] >> 39;
	default: return 1;
	}
}

static void check(const int *traps, size_t n, int floor)
{
	static const uint64_t values[] = {
		0, 1, 2, 3, 14, 15, 16, 17, FLOOR - 1, FLOOR, FLOOR + 1, 1032, 1033, 1034, 1035,
		CLONE_VM, CLONE_VM | 17, CLONE_VM | CLONE_VFORK, CLONE_VM | CLONE_VFORK | 17 | TAWCROOT_CLONE_MARK, CLONE_VM | CLONE_THREAD | TAWCROOT_CLONE_MARK, 0x4529, 0x542a, 0x542d, 0x542e, 0x8933, 0x80084502, 0xc0104501,
		0x01000000, 0x01000003, 0x100000000ULL, 0x7fffffffffULL, 0x8000000000ULL, UINT32_MAX, UINT64_MAX,
	};
	const size_t count = sizeof values / sizeof *values;
	long always = 0;

	length = tawcroot_build_filter(prog, 4096, traps, n, STUB, floor, ARCH);
	if (length <= 0) {
		fprintf(stderr, "not built: %ld\n", length);
		exit(1);
	}
	for (int nr = -1; nr < 600; nr++) {
		int listed = nr == TAWC_SYS_rt_sigreturn;
		for (size_t t = 0; t < n; t++) listed |= traps[t] == nr;
		for (size_t v = 0; v < count * count * 3; v++) {
			const int touchable = listed;
			struct seccomp_data data = { .nr = nr, .arch = ARCH, .instruction_pointer = ELSEWHERE };
			int touched;
			/* Every pair, in each of the first three arguments. */
			data.args[v % 3] = values[v / 3 % count];
			data.args[(v + 1) % 3] = values[v / 3 / count];
			const int trap = listed && must_trap(nr, (const uint64_t *)data.args, floor);
			const uint32_t got = run(&data, &touched);
			if (got != (trap ? SECCOMP_RET_TRAP : SECCOMP_RET_ALLOW)) {
				fprintf(stderr, "syscall %d (%#llx, %#llx, %#llx): %#x\n", nr,
					data.args[0], data.args[1], data.args[2], got);
				exit(1);
			}
			if (touched && !touchable) {
				fprintf(stderr, "syscall %d is not provably always allowed\n", nr);
				exit(1);
			}
			always += !listed;
			data.instruction_pointer = STUB;
			if (run(&data, &touched) != SECCOMP_RET_ALLOW) {
				fprintf(stderr, "tawcroot's own syscall %d is trapped\n", nr);
				exit(1);
			}
		}
	}
	struct seccomp_data other = { .nr = 63, .arch = AUDIT_ARCH_X86_64, .instruction_pointer = STUB };
	int touched;
	if (run(&other, &touched) != SECCOMP_RET_KILL_PROCESS || !always) exit(1);
	/* Too small a buffer is refused at every size. */
	for (long cap = 0; cap < length; cap += 7)
		if (tawcroot_build_filter(prog, (size_t)cap, traps, n, STUB, floor, ARCH) >= 0) exit(1);
}

int main(void)
{
	static const int special[] = {
		TAWC_SYS_clone, TAWC_SYS_close, TAWC_SYS_write, TAWC_SYS_dup, TAWC_SYS_fcntl, TAWC_SYS_ioctl,
		TAWC_SYS_setrlimit, TAWC_SYS_prlimit64, TAWC_SYS_ptrace, TAWC_SYS_mprotect, TAWC_SYS_mmap,
	};
	int traps[256];
	size_t n = 0;

	check(special, 1, FLOOR);
	/* Unsorted, repeated, and far more than one conditional jump reaches. */
	for (int nr = 451; nr > 0 && n < 200; nr -= 2) traps[n++] = nr;
	for (size_t i = 0; i < sizeof special / sizeof *special; i++) traps[n++] = special[i];
	check(traps, n, FLOOR);
	check(traps, n, 0);
	puts("ok");
	return 0;
}
