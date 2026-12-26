/* Fast cores for programs that run one after another.
 *
 * A shell script is a chain: start a program, wait, start the next. The
 * kernel puts each new process on an idle core, a different one every
 * time, moves it again at exec, and wakes the waiting shell somewhere
 * else. No core is busy long enough for its clock to rise, so the chain
 * runs at the lowest clock for as long as it lasts (0.75 GHz measured on a
 * phone that gives the same work 3.3 GHz on one core).
 *
 * So a chain stays together on one of the fastest cores: the process that
 * starts a program, the program, and the process again when it wakes. The
 * hold is only for the engine's own code, in clone, exec and wait4, and
 * for the few instructions between a vfork and the next trap. Guest code
 * runs with its full mask, so the scheduler may move it at any time. It
 * rarely does, because the core is warm and its clock is up.
 *
 * Left alone:
 *   - work in parallel. The programs of a pipeline share a core, because
 *     it is a chain too, but one that still runs after LANE_YOUNG_MS has
 *     the core to itself. Another chain takes the next fastest. When no
 *     core has room, or a program keeps several others running (make -j,
 *     xargs -P), the kernel chooses, also for what those start.
 *   - occasional programs, such as a status bar's. A chain counts once
 *     LANE_BURST programs started within LANE_BURST_MS, so a fast core
 *     is not woken for one of them.
 *   - threads that may not use every core: the user or the program chose
 *     (taskset), or Android did for an app in the background.
 *
 * The processes of a session share one page through a memfd, inherited
 * like the bind anchors. All of it is a hint: races and leftovers of
 * killed processes cost a slower start at worst. */

#include <stddef.h>
#include <stdint.h>
#include <sys/wait.h>

#include "fdtab.h"
#include "handler.h"
#include "io.h"
#include "lane.h"
#include "loader_map.h"
#include "raw_sys.h"
#include "tawc_uapi.h"
#include "usercopy.h"

#define LANES          8    /* cores in use at most, a power of two */
#define LANE_USERS     8    /* programs remembered for each */
#define LANE_PIPELINE  4    /* programs started together at most */
#define LANE_YOUNG_MS  5    /* counts as running wherever it is */
#define LANE_JOB_MS    100  /* counts as work even while it sleeps */
#define LANE_BURST     4
#define LANE_BURST_MS  500
#define LANE_SLEEPERS  64
#define LANE_PAGE      4096
#define NO_CORE        64   /* cores are bits of a mask word */

struct lane_user {
	int32_t  pid, parent;
	uint32_t ms;
};

struct lane {
	uint32_t core;
	uint32_t next;
	struct lane_user user[LANE_USERS];
};

struct lanes {
	uint64_t all;                   /* mask of every core */
	uint32_t count;
	uint32_t fastest;               /* the first lane of the fastest kind */
	uint32_t next;
	uint32_t started[LANE_BURST];   /* ring of start times, ms */
	int32_t  asleep[LANE_SLEEPERS]; /* threads held in wait4 */
	struct lane lane[LANES];        /* slowest first */
};
_Static_assert(sizeof(struct lanes) <= LANE_PAGE, "one page");

static struct lanes *lanes;
static int lanes_fd = -1;

/* This process. A vfork or posix_spawn child shares this memory, and is
 * told apart by its pid. */
static int32_t own_pid;
/* Where and when it last started a program. A hint, like the page. */
static uint32_t last_core = NO_CORE, last_ms;
/* The programs it started last, and how many since none of them ran. */
static struct { int32_t pid; uint32_t ms; } child[LANE_PIPELINE];
static uint32_t children, together;
/* When it last had too many at once for a pipeline, in ms, or 0. The
 * programs it starts inherit this: they are part of the same work. */
static uint32_t parallel;
/* The one thread that may run or sleep outside the engine while held, and
 * its core. */
int32_t tawcroot_lane_held;
static uint32_t held_core;
static enum {
	FOR_WAIT,
	FOR_VFORK,
	FOR_VFORK_ALONE,        /* its child has its own mask already */
} held_for;

static uint32_t now_ms(void)
{
	long ts[2] = { 0, 0 };
	(void)TAWC_RAW(TAWC_SYS_clock_gettime, 1 /* MONOTONIC */, (long)ts, 0, 0, 0, 0);
	return (uint32_t)((uint64_t)ts[0] * 1000 + (uint64_t)ts[1] / 1000000);
}

static uint32_t this_core(void)
{
	uint32_t core = NO_CORE;
	(void)TAWC_RAW(TAWC_SYS_getcpu, (long)&core, 0, 0, 0, 0, 0);
	return core < NO_CORE ? core : NO_CORE;
}

static long set_mask(uint64_t mask)
{
	return TAWC_RAW(TAWC_SYS_sched_setaffinity, 0, sizeof mask, (long)&mask, 0, 0, 0);
}

static uint64_t get_mask(long thread)
{
	uint64_t mask = 0;
	long n = TAWC_RAW(TAWC_SYS_sched_getaffinity, thread, sizeof mask, (long)&mask, 0, 0, 0);
	return n > 0 ? mask : 0;
}

static int unrestricted(void)
{
	return get_mask(0) == lanes->all;
}

static int held_on(uint32_t core)
{
	return get_mask(0) == (uint64_t)1 << core;
}

static struct lane *lane_of(uint32_t core)
{
	for (uint32_t i = 0; i < lanes->count && i < LANES; i++)
		if (lanes->lane[i].core == core) return &lanes->lane[i];
	return 0;
}

/* The number at p[0..n), or -1. */
static long number(const char *p, long n)
{
	long v = -1;
	for (long i = 0; i < n && p[i] >= '0' && p[i] <= '9'; i++)
		v = (v < 0 ? 0 : v * 10) + (p[i] - '0');
	return v;
}

/* Open <before><id><after>, with buf for the name. */
static long open_name(const char *before, long id, const char *after, int flags,
                      char *buf, size_t cap)
{
	size_t at = 0;
	if (tawc_str_append(buf, cap, &at, before) || tawc_str_append_dec(buf, cap, &at, id) ||
	    tawc_str_append(buf, cap, &at, after))
		return -1;
	return tawc_openat(AT_FDCWD, buf, flags | O_CLOEXEC, 0);
}

static long read_text(const char *before, long id, const char *after, char *buf, size_t cap)
{
	long fd = open_name(before, id, after, O_RDONLY, buf, cap);
	if (fd < 0) return -1;
	long n = tawc_read((int)fd, buf, cap);
	tawc_close((int)fd);
	return n;
}

#define CORES "/sys/devices/system/cpu/cpu"

static long core_number(int core, const char *leaf)
{
	char buf[96];
	return number(buf, read_text(CORES, core, leaf, buf, sizeof buf));
}

static int map_lanes(int fd)
{
	long page = tawc_mmap(0, LANE_PAGE, TAWC_MM_PROT_READ | TAWC_MM_PROT_WRITE,
	                      TAWC_MM_MAP_SHARED, fd, 0);
	if (tawc_loader_mmap_is_err((uintptr_t)page)) return -1;
	lanes_fd = fd;
	own_pid = (int32_t)tawc_getpid();
	lanes = (struct lanes *)(uintptr_t)page;
	return 0;
}

void tawcroot_lane_setup(void)
{
	long fd = tawc_memfd_create("tawcroot-lanes", MFD_CLOEXEC);
	if (fd < 0) return;
	/* The reserved descriptor replaces this one. */
	long kept = TAWC_RAW(TAWC_SYS_ftruncate, fd, LANE_PAGE, 0, 0, 0, 0);
	if (!kept) kept = tawcroot_fd_reserve_inheritable((int)fd);
	if (kept < 0) { tawc_close((int)fd); return; }
	if (map_lanes((int)kept) < 0) return;

	long speeds[LANES];
	for (int core = 0; core < NO_CORE; core++) {
		char buf[96];
		long there = open_name(CORES, core, "", O_PATH, buf, sizeof buf);
		if (there < 0) break;
		tawc_close((int)there);
		lanes->all |= (uint64_t)1 << core;
		long speed = core_number(core, "/cpu_capacity");
		if (speed < 0) speed = core_number(core, "/cpufreq/cpuinfo_max_freq");
		/* The fastest go last. */
		uint32_t at = lanes->count;
		if (at == LANES) {
			if (speed < speeds[0]) continue;
			for (at = 0; at + 1 < LANES && speeds[at + 1] <= speed; at++) {
				speeds[at] = speeds[at + 1];
				lanes->lane[at].core = lanes->lane[at + 1].core;
			}
		} else {
			lanes->count++;
			for (; at && speeds[at - 1] > speed; at--) {
				speeds[at] = speeds[at - 1];
				lanes->lane[at].core = lanes->lane[at - 1].core;
			}
		}
		speeds[at] = speed;
		lanes->lane[at].core = (uint32_t)core;
	}
	for (uint32_t i = lanes->count; i && speeds[i - 1] == speeds[lanes->count - 1]; i--)
		lanes->fastest = i - 1;
}

void tawcroot_lane_adopt(uint32_t fd_plus_one, uint32_t in_parallel)
{
	parallel = in_parallel;
	if (!fd_plus_one) return;
	(void)tawcroot_fd_record_reserved((int)(fd_plus_one - 1));
	(void)map_lanes((int)(fd_plus_one - 1));
}

uint32_t tawcroot_lane_fd_plus_one(void)
{
	return (uint32_t)(lanes_fd + 1);
}

uint32_t tawcroot_lane_parallel(void)
{
	return parallel;
}

/* The core that this process runs on or waits for, -1 if it sleeps. */
static long runs(int32_t pid)
{
	char buf[512];
	long n = read_text("/proc/", pid, "/stat", buf, sizeof buf);
	/* "pid (name) R ...", with the core in field 39. */
	long i = n - 1;
	while (i > 0 && buf[i] != ')') i--;
	if (i <= 0 || i + 2 >= n || buf[i + 2] != 'R') return -1;
	int field = 2;
	for (; i < n && field < 39; i++)
		if (buf[i] == ' ') field++;
	return number(buf + i, n - i);
}

static int alive(int32_t pid)
{
	return !TAWC_RAW(TAWC_SYS_kill, pid, 0, 0, 0, 0, 0);
}

/* Has the core room for another program of this process? */
static int has_room(struct lane *lane, uint32_t now)
{
	int32_t ancestor = (int32_t)tawc_getppid();
	uint32_t next = lane->next;
	/* Newest first, so that ancestors come in order. */
	for (uint32_t i = 1; i <= LANE_USERS; i++) {
		struct lane_user *user = &lane->user[(next - i) % LANE_USERS];
		int young = now - user->ms < LANE_YOUNG_MS;
		/* Another chain keeps the core while it starts its next. */
		if (i == 1 && young && user->parent != own_pid && user->parent != ancestor &&
		    alive(user->parent))
			return 0;
		if (user->pid <= 0 || user->pid == own_pid) continue;
		if (user->pid == ancestor) {
			ancestor = user->parent;
		} else if (!alive(user->pid)) {
			user->pid = 0;
		} else if (young) {
			if (user->parent != own_pid) return 0;
		} else if (runs(user->pid) == (long)lane->core) {
			return 0;
		} else {
			user->pid = 0;
		}
	}
	return 1;
}

static void join(struct lane *lane, int32_t pid, int32_t parent, uint32_t now)
{
	uint32_t at = __atomic_fetch_add(&lane->next, 1, __ATOMIC_RELAXED) % LANE_USERS;
	lane->user[at].parent = parent;
	lane->user[at].ms = now;
	lane->user[at].pid = pid;
}

/* Note a start by this process. Is it one of a quick succession? */
static int burst(uint32_t now)
{
	uint32_t at = __atomic_fetch_add(&lanes->next, 1, __ATOMIC_RELAXED) % LANE_BURST;
	uint32_t before = now - lanes->started[at];
	lanes->started[at] = now;
	return before < LANE_BURST_MS;
}

static void started(int32_t pid, uint32_t now)
{
	uint32_t at = children++ % LANE_PIPELINE;
	child[at].ms = now;
	child[at].pid = pid;
}

/* Does this process start its programs in turn, single ones or pipelines?
 * One that keeps several running (make -j, xargs -P) never sees them all
 * end before it starts the next. */
static int in_turn(uint32_t now)
{
	if (parallel && now - parallel + 1 <= LANE_BURST_MS) return 0;
	int busy = 0;
	for (int i = 0; i < LANE_PIPELINE && !busy; i++) {
		int32_t pid = child[i].pid;
		if (pid <= 0) continue;
		/* An older one that sleeps is no work, but a daemon. */
		busy = alive(pid) && (now - child[i].ms < LANE_JOB_MS || runs(pid) >= 0);
		if (!busy) child[i].pid = 0;
	}
	together = busy ? together + 1 : 1;
	parallel = together > LANE_PIPELINE ? now | 1 : 0;
	return !parallel;
}

/* Make this thread the held one, before it goes to its core. */
static int claim(void)
{
	int32_t none = 0, thread = (int32_t)TAWC_RAW(TAWC_SYS_gettid, 0, 0, 0, 0, 0, 0);
	return __atomic_compare_exchange_n(&tawcroot_lane_held, &none, thread, 0,
	                                   __ATOMIC_ACQUIRE, __ATOMIC_RELAXED);
}

static void unclaim(void)
{
	__atomic_store_n(&tawcroot_lane_held, 0, __ATOMIC_RELEASE);
}

static struct lane *enter(uint32_t now)
{
	last_core = NO_CORE;
	if (!burst(now) || !in_turn(now) || !unrestricted()) return 0;
	/* Stay if this is one of the fastest cores: its clock is up. */
	struct lane *here = lane_of(this_core());
	if (here && here < &lanes->lane[lanes->fastest & (LANES - 1)]) here = 0;
	if (here && has_room(here, now)) return set_mask((uint64_t)1 << here->core) < 0 ? 0 : here;
	for (uint32_t i = lanes->count < LANES ? lanes->count : LANES; i-- > 0;) {
		struct lane *lane = &lanes->lane[i];
		if (lane != here && lane->core < NO_CORE && has_room(lane, now))
			return set_mask((uint64_t)1 << lane->core) < 0 ? 0 : lane;
	}
	return 0;
}

uint64_t tawcroot_lane_enter_fork(void)
{
	return lanes && enter(now_ms()) ? lanes->all : 0;
}

void tawcroot_lane_leave(uint64_t mask)
{
	if (mask) (void)set_mask(mask);
}

void tawcroot_lane_forked(long result, uint64_t mask)
{
	if (!lanes) return;
	if (result > 0) started((int32_t)result, now_ms());
	if (result > 0 && mask) {
		last_ms = now_ms();
		last_core = this_core();
	} else if (!result) {
		int32_t parent = own_pid;
		own_pid = (int32_t)tawc_getpid();
		last_core = NO_CORE;
		children = together = 0;
		for (int i = 0; i < LANE_PIPELINE; i++) child[i].pid = 0;
		unclaim();
		struct lane *lane = mask ? lane_of(this_core()) : 0;
		if (lane) join(lane, own_pid, parent, now_ms());
	}
	tawcroot_lane_leave(mask);
}

/* In a vfork child: is it here because its parent was held? The parent
 * sleeps until the child starts its program, and stays the held thread. */
static int held_in_vfork(void)
{
	return tawcroot_lane_held && held_for == FOR_VFORK && held_on(held_core);
}

uint64_t tawcroot_lane_enter_exec(void)
{
	if (!lanes) return 0;
	int32_t pid = (int32_t)tawc_getpid();
	if (pid != own_pid) {
		/* A vfork or posix_spawn child, in its parent's memory. */
		started(pid, now_ms());
		struct lane *lane = held_in_vfork() ? lane_of(held_core) : 0;
		if (!lane) return 0;
		join(lane, pid, own_pid, now_ms());
		return lanes->all;
	}
	/* Forked onto a fast core and still there: exec would move it. */
	struct lane *lane = lane_of(this_core());
	for (int i = 0; lane && i < LANE_USERS; i++)
		if (lane->user[i].pid == pid)
			return unrestricted() && set_mask((uint64_t)1 << lane->core) >= 0 ? lanes->all : 0;
	return 0;
}

void tawcroot_lane_vfork(void)
{
	if (!lanes || !claim()) return;
	uint32_t now = now_ms();
	struct lane *lane = enter(now);
	if (!lane) { unclaim(); return; }
	last_ms = now;
	last_core = held_core = lane->core;
	held_for = FOR_VFORK;
}

/* The place of a thread among those asleep. */
static int32_t *sleeper(int32_t thread)
{
	for (int i = 0; i < LANE_SLEEPERS; i++)
		if (__atomic_load_n(&lanes->asleep[i], __ATOMIC_RELAXED) == thread) return &lanes->asleep[i];
	return 0;
}

static int lie_down(int32_t thread)
{
	for (int i = 0; i < LANE_SLEEPERS; i++) {
		int32_t other = __atomic_load_n(&lanes->asleep[i], __ATOMIC_RELAXED);
		/* Those killed in their sleep leave their place behind. */
		if ((!other || !alive(other)) &&
		    __atomic_compare_exchange_n(&lanes->asleep[i], &other, thread, 0,
		                                __ATOMIC_RELAXED, __ATOMIC_RELAXED))
			return 1;
	}
	return 0;
}

/* sched_getaffinity and sched_setaffinity(thread, size, mask). The trap gave
 * a held thread its mask back already. A vfork child may still be held, and
 * what it asks for itself counts from here on. */
long tawcroot_lane_affinity(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	(void)uc;
	if (lanes && tawcroot_lane_held && (int32_t)tawc_getpid() != own_pid && held_in_vfork()) {
		(void)set_mask(lanes->all);
		held_for = FOR_VFORK_ALONE;
	}
	/* Another thread, held while it sleeps. */
	int32_t *other = lanes && args->a > 0 ? sleeper((int32_t)args->a) : 0;
	uint64_t mask = other ? get_mask(args->a) : 0;
	/* Somebody new under the number of one that was killed. */
	if (mask & (mask - 1)) other = 0;
	int set = args->nr == TAWC_SYS_sched_setaffinity;
	/* A choice made for it counts, and it no longer frees itself. */
	if (other && set) *other = 0;
	long result = TAWC_RAW(args->nr, args->a, args->b, args->c, 0, 0, 0);
	if (other && set && result < 0)
		(void)TAWC_RAW(TAWC_SYS_sched_setaffinity, args->a, sizeof lanes->all, (long)&lanes->all, 0, 0, 0);
	if (other && !set && result >= (long)sizeof lanes->all)
		(void)tawc_copy_to_guest((void *)args->c, &lanes->all, sizeof lanes->all);
	return result;
}

/* Go to the core this thread's last program was started on. */
static int follow(uint32_t core)
{
	return core < NO_CORE && now_ms() - last_ms < LANE_BURST_MS &&
	       unrestricted() && set_mask((uint64_t)1 << core) >= 0;
}

long tawcroot_lane_wait(const tawcroot_syscall_args *args, ucontext_t *uc)
{
	if (args->c & WNOHANG) {
		/* A shell that read the output of $(...) first. It woke
		 * wherever, and is about to start its next program. */
		long result = TAWC_RAW(TAWC_SYS_wait4, args->a, args->b, args->c, args->d, 0, 0);
		if (result > 0 && lanes && follow(last_core)) (void)set_mask(lanes->all);
		return result;
	}
	int held = lanes && last_core < NO_CORE && claim();
	if (held) {
		int32_t thread = tawcroot_lane_held;
		held_for = FOR_WAIT;
		held = lie_down(thread);
		if (held && !follow(last_core)) {
			int32_t *place = sleeper(thread);
			if (place) *place = 0;
			held = 0;
		}
		if (!held) unclaim();
	}
	long result = tawcroot_waiting_syscall(uc, TAWC_SYS_wait4, args->a, args->b,
	                                       args->c, args->d);
	if (held) tawcroot_lane_wake();
	return result;
}

void tawcroot_lane_wake(void)
{
	int32_t thread = (int32_t)TAWC_RAW(TAWC_SYS_gettid, 0, 0, 0, 0, 0, 0);
	if (tawcroot_lane_held != thread) return;
	int32_t *place = sleeper(thread);
	/* Without a place, somebody chose its cores while it slept. */
	if (place || held_for != FOR_WAIT) (void)set_mask(lanes->all);
	if (place) *place = 0;
	unclaim();
}
