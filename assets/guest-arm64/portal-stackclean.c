/*
 * Managed by Portal: gives every process a clean stack below main(), and
 * the memory its finished threads freed back to Android.
 *
 * Stack:
 * The dynamic loader leaves its search paths and ld.so.cache fragments in
 * the dead stack below the point where main() starts. Some programs read
 * that memory without initialising it: Steam's steam-launch-wrapper calls
 * readlink("/proc/self/exe") into an uninitialised 4 KiB buffer, ignores
 * the length, and runs strrchr on the result. With three or more preloaded
 * libraries the leftovers sit in that buffer, the wrapper computes a bogus
 * "pw-audio-namespace" path and exits 255 before the game starts.
 *
 * Constructors run after the loader has finished and before main(), so
 * this one zeroes the dead stack the loader used. Main thread only: other
 * threads may have small stacks.
 *
 * Memory: glibc keeps what a program frees anywhere but at the end of a
 * heap. A worker thread that built something large and ended leaves all of
 * that resident for as long as the program runs: Plasma's update notifier
 * used 2 MB and held 103 MB after reading Flathub's catalogue. So when a
 * thread ends and much is free, malloc_trim() returns it, which takes some
 * 0.3 ms per MB. A program that keeps filling its heap again is asked half
 * as often each time.
 *
 * Build (guest-native ARM64 glibc, no libc at link time):
 *   clang --target=aarch64-linux-gnu -shared -fPIC -nostdlib -O2 \
 *       -fuse-ld=lld -ffreestanding -fno-stack-protector \
 *       -Wl,--allow-shlib-undefined -o portal-stackclean.so portal-stackclean.c
 */
#include <stddef.h>

#ifdef __aarch64__
#define CLEAN_BYTES (24 * 1024)
#define GUARD_BYTES 512

static long raw_syscall0(long nr)
{
    register long x8 __asm__("x8") = nr;
    register long x0 __asm__("x0");
    __asm__ volatile("svc 0" : "=r"(x0) : "r"(x8) : "memory");
    return x0;
}

__attribute__((constructor(101))) static void portal_stackclean(void)
{
    /* getpid == gettid only on a process's first thread. */
    if (raw_syscall0(172) != raw_syscall0(178))
        return;
    unsigned long sp;
    __asm__ volatile("mov %0, sp" : "=r"(sp));
    unsigned long hi = (sp - GUARD_BYTES) & ~15UL;
    unsigned long lo = hi - CLEAN_BYTES;
    __asm__ volatile(
        "1: stp xzr, xzr, [%0], #16\n"
        "   cmp %0, %1\n"
        "   b.lo 1b\n"
        : "+r"(lo)
        : "r"(hi)
        : "memory", "cc");
}
#endif

/* Declared here: the build has no glibc headers. */
struct mallinfo2 {
    size_t arena, ordblks, smblks, hblks, hblkhd, usmblks, fsmblks, uordblks, fordblks, keepcost;
};
struct timespec {
    long tv_sec, tv_nsec;
};
typedef void *thread_fn(void *);
typedef int create_fn(unsigned long *, const void *, thread_fn *, void *);
extern void *dlsym(void *, const char *);
extern void *malloc(size_t);
extern void free(void *);
extern int clock_gettime(int, struct timespec *);
extern int pthread_key_create(unsigned *, void (*)(void *));
extern int pthread_setspecific(unsigned, const void *);
/* glibc 2.33; without it nothing is trimmed. */
extern struct mallinfo2 mallinfo2(void) __attribute__((weak));
extern int malloc_trim(size_t) __attribute__((weak));

#define RTLD_NEXT ((void *)-1L)
#define CLOCK_MONOTONIC_COARSE 6
#define WORTH_IT ((size_t)32 << 20)
#define LOOK_SECONDS 1       /* between looks at the heap */
#define TRIM_SECONDS 60      /* between trims, at first */
#define TRIM_SECONDS_MAX 7200

static create_fn *next_create;
static unsigned ending;
static int ready;
static long next_look, next_trim, trim_wait = TRIM_SECONDS;

struct start {
    thread_fn *run;
    void *argument;
};

/* Runs in a thread that ends, after the program's own code. */
static void thread_ended(void *unused)
{
    (void)unused;
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC_COARSE, &now))
        return;
    long due = __atomic_load_n(&next_look, __ATOMIC_RELAXED);
    if (now.tv_sec < due || now.tv_sec < __atomic_load_n(&next_trim, __ATOMIC_RELAXED) ||
        !__atomic_compare_exchange_n(&next_look, &due, now.tv_sec + LOOK_SECONDS, 0,
                                     __ATOMIC_ACQUIRE, __ATOMIC_RELAXED))
        return;
    if (mallinfo2().fordblks < WORTH_IT)
        return;
    /* Free memory still counts as free once it is returned. */
    long wait = __atomic_load_n(&trim_wait, __ATOMIC_RELAXED);
    __atomic_store_n(&next_trim, now.tv_sec + wait, __ATOMIC_RELAXED);
    __atomic_store_n(&trim_wait, wait * 2 < TRIM_SECONDS_MAX ? wait * 2 : TRIM_SECONDS_MAX,
                     __ATOMIC_RELAXED);
    malloc_trim(0);
}

static void *run_thread(void *argument)
{
    struct start start = *(struct start *)argument;
    free(argument);
    pthread_setspecific(ending, &ready);
    return start.run(start.argument);
}

__attribute__((constructor(102))) static void portal_threads(void)
{
    ready = mallinfo2 && malloc_trim && !pthread_key_create(&ending, thread_ended);
}

__attribute__((visibility("default"))) int pthread_create(unsigned long *thread, const void *attributes,
                                                          thread_fn *run, void *argument)
{
    create_fn *create = __atomic_load_n(&next_create, __ATOMIC_RELAXED);
    if (!create) {
        create = (create_fn *)dlsym(RTLD_NEXT, "pthread_create");
        __atomic_store_n(&next_create, create, __ATOMIC_RELAXED);
    }
    struct start *start = ready ? malloc(sizeof *start) : NULL;
    if (!start)
        return create(thread, attributes, run, argument);
    start->run = run;
    start->argument = argument;
    int error = create(thread, attributes, run_thread, start);
    if (error)
        free(start);
    return error;
}
