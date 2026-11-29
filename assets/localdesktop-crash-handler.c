// Best-effort in-process crash capture for KWin and plasmashell under
// Android's guest engines.
//
// Nested gdb can be denied by the host tracer before it sees the guest
// process. This preload runs inside that process instead, records the fault
// registers and a glibc backtrace, then re-raises the original signal so the
// wrapper still observes the real exit status.
//
// KDE programs install their own crash handler (KCrash) after this library
// has loaded, which used to replace this one. sigaction() is interposed so a
// later handler for a crash signal runs after the report instead: KCrash
// still restarts the program and starts DrKonqi as before.
//
// LOCALDESKTOP_CRASH_EXE names the one program to watch. Other programs that
// inherit the preload (everything a shell launches) leave it inert.
#define _GNU_SOURCE

#include <dlfcn.h>
#include <errno.h>
#include <execinfo.h>
#include <fcntl.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <ucontext.h>
#include <unistd.h>

#ifndef AT_EMPTY_PATH
#define AT_EMPTY_PATH 0x1000
#endif

int fstat(int fd, struct stat *buf) {
    static int (*real_fstat)(int, struct stat *) = NULL;
    if (real_fstat == NULL) {
        real_fstat = (int (*)(int, struct stat *))dlsym(RTLD_NEXT, "fstat");
    }
    int ret = real_fstat ? real_fstat(fd, buf) : -1;
    if (ret < 0 && errno == ENOENT) {
#if defined(SYS_newfstatat)
        ret = syscall(SYS_newfstatat, fd, "", buf, AT_EMPTY_PATH);
#elif defined(SYS_fstatat64)
        ret = syscall(SYS_fstatat64, fd, "", buf, AT_EMPTY_PATH);
#endif
        if (ret == 0) {
            errno = 0;
        }
    }
    return ret;
}

int fstat64(int fd, struct stat64 *buf) {
    static int (*real_fstat64)(int, struct stat64 *) = NULL;
    if (real_fstat64 == NULL) {
        real_fstat64 = (int (*)(int, struct stat64 *))dlsym(RTLD_NEXT, "fstat64");
    }
    int ret = real_fstat64 ? real_fstat64(fd, buf) : -1;
    if (ret < 0 && errno == ENOENT) {
#if defined(SYS_newfstatat)
        ret = syscall(SYS_newfstatat, fd, "", buf, AT_EMPTY_PATH);
#elif defined(SYS_fstatat64)
        ret = syscall(SYS_fstatat64, fd, "", buf, AT_EMPTY_PATH);
#endif
        if (ret == 0) {
            errno = 0;
        }
    }
    return ret;
}

static char crash_path[512] = "/tmp/localdesktop-kwin-backtrace.log";
static char attempt_id[128] = "unknown";
static volatile sig_atomic_t handling_crash;
static volatile sig_atomic_t handlers_active;

static const int crash_signals[] = {SIGSEGV, SIGABRT, SIGBUS, SIGILL, SIGFPE};
#define CRASH_SIGNAL_COUNT (sizeof(crash_signals) / sizeof(crash_signals[0]))
// The program's own handler for each crash signal, called after the report.
static struct sigaction chained[CRASH_SIGNAL_COUNT];
static volatile sig_atomic_t chained_set[CRASH_SIGNAL_COUNT];

static int crash_signal_index(int signal_number) {
    for (size_t index = 0; index < CRASH_SIGNAL_COUNT; index++) {
        if (crash_signals[index] == signal_number) {
            return (int)index;
        }
    }
    return -1;
}

static void write_all(int fd, const char *text, size_t length) {
    while (length > 0) {
        ssize_t written = write(fd, text, length);
        if (written <= 0) {
            if (written < 0 && errno == EINTR) {
                continue;
            }
            return;
        }
        text += written;
        length -= (size_t)written;
    }
}

static void write_text(int fd, const char *text) {
    if (text != NULL) {
        write_all(fd, text, strlen(text));
    }
}

static void write_unsigned(int fd, uintptr_t value) {
    char digits[2 + sizeof(uintptr_t) * 2];
    size_t index = sizeof(digits);
    const char *hex = "0123456789abcdef";
    do {
        digits[--index] = hex[value & 0xfu];
        value >>= 4;
    } while (value != 0);
    write_all(fd, &digits[index], sizeof(digits) - index);
}

static void write_decimal(int fd, unsigned long value) {
    char digits[3 * sizeof(unsigned long) + 1];
    size_t index = sizeof(digits);
    do {
        digits[--index] = (char)('0' + (value % 10u));
        value /= 10u;
    } while (value != 0);
    write_all(fd, &digits[index], sizeof(digits) - index);
}

static void write_pointer(int fd, const char *label, uintptr_t value) {
    write_text(fd, label);
    write_text(fd, "=0x");
    write_unsigned(fd, value);
    write_text(fd, "\n");
}

static void write_symbol_details(int fd, const char *label, uintptr_t address) {
    Dl_info info;
    if (address != 0 && dladdr((void *)address, &info) != 0) {
        write_text(fd, label);
        write_text(fd, "_object=");
        write_text(fd, info.dli_fname);
        if (info.dli_sname != NULL) {
            write_text(fd, " symbol=");
            write_text(fd, info.dli_sname);
        }
        write_text(fd, "\n");
    }
}

static void write_maps(int fd) {
    int maps = open("/proc/self/maps", O_RDONLY | O_CLOEXEC);
    if (maps < 0) {
        write_text(fd, "maps=unavailable\n");
        return;
    }
    write_text(fd, "maps_begin\n");
    char buffer[4096];
    for (;;) {
        ssize_t length = read(maps, buffer, sizeof(buffer));
        if (length <= 0) {
            break;
        }
        write_all(fd, buffer, (size_t)length);
    }
    write_text(fd, "maps_end\n");
    close(maps);
}

static void write_start_marker(void) {
    int fd = open(crash_path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    if (fd < 0) {
        return;
    }
    write_text(fd, "localdesktop-crash-handler-start pid=");
    write_decimal(fd, (unsigned long)getpid());
    write_text(fd, " attempt=");
    write_text(fd, attempt_id);
    write_text(fd, " exe=");
    char executable[256];
    ssize_t length = readlink("/proc/self/exe", executable, sizeof(executable) - 1);
    if (length > 0) {
        write_all(fd, executable, (size_t)length);
    } else {
        write_text(fd, "unavailable");
    }
    write_text(fd, "\n");
    close(fd);
}

static void write_report(int signal_number, siginfo_t *info, void *raw_context);

static void crash_handler(int signal_number, siginfo_t *info, void *raw_context) {
    const int saved_errno = errno;
    const int index = crash_signal_index(signal_number);
    const int has_chain = index >= 0 && chained_set[index];
    if (!handling_crash) {
        handling_crash = 1;
        // The report runs before KCrash: if it blocks, SIGALRM ends the
        // process and the supervisor restarts the shell instead.
        alarm(10);
        write_report(signal_number, info, raw_context);
        alarm(0);
    } else if (!has_chain) {
        _exit(128 + signal_number);
    }

    if (has_chain) {
        // A crash inside the program's handler comes back here too: pass it
        // on again, so KCrash's own recursion guard sees it.
        struct sigaction next = chained[index];
        errno = saved_errno;
        if (next.sa_flags & SA_SIGINFO) {
            next.sa_sigaction(signal_number, info, raw_context);
        } else {
            next.sa_handler(signal_number);
        }
        return;
    }

    signal(signal_number, SIG_DFL);
    sigset_t unblock;
    sigemptyset(&unblock);
    sigaddset(&unblock, signal_number);
    sigprocmask(SIG_UNBLOCK, &unblock, NULL);
    raise(signal_number);
    _exit(128 + signal_number);
}

static void write_report(int signal_number, siginfo_t *info, void *raw_context) {
    int fd = open(crash_path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    if (fd < 0) {
        fd = STDERR_FILENO;
    }
    write_text(fd, "localdesktop-crash-handler signal=");
    write_decimal(fd, (unsigned long)signal_number);
    write_text(fd, " pid=");
    write_decimal(fd, (unsigned long)getpid());
    write_text(fd, " attempt=");
    write_text(fd, attempt_id);
    write_text(fd, "\n");
    if (info != NULL) {
        write_pointer(fd, "fault_address", (uintptr_t)info->si_addr);
    }

    ucontext_t *context = (ucontext_t *)raw_context;
#if defined(__aarch64__)
    if (context != NULL) {
        const uintptr_t pc = (uintptr_t)context->uc_mcontext.pc;
        const uintptr_t lr = (uintptr_t)context->uc_mcontext.regs[30];
        const uintptr_t sp = (uintptr_t)context->uc_mcontext.sp;
        // Write raw register values before calling dladdr/backtrace. Those
        // helpers may allocate or consult partially-unwound loader state.
        write_pointer(fd, "pc", pc);
        write_pointer(fd, "lr", lr);
        write_pointer(fd, "sp", sp);
        write_maps(fd);
        write_symbol_details(fd, "pc", pc);
        write_symbol_details(fd, "lr", lr);
    } else {
        write_text(fd, "registers=unavailable\n");
        write_maps(fd);
    }
#elif defined(__x86_64__)
    if (context != NULL) {
        const uintptr_t pc = (uintptr_t)context->uc_mcontext.gregs[REG_RIP];
        const uintptr_t lr = (uintptr_t)context->uc_mcontext.gregs[REG_RBP];
        const uintptr_t sp = (uintptr_t)context->uc_mcontext.gregs[REG_RSP];
        write_pointer(fd, "pc", pc);
        write_pointer(fd, "lr", lr);
        write_pointer(fd, "sp", sp);
        write_maps(fd);
        write_symbol_details(fd, "pc", pc);
        write_symbol_details(fd, "lr", lr);
    } else {
        write_text(fd, "registers=unavailable\n");
        write_maps(fd);
    }
#elif defined(__arm__)
    if (context != NULL) {
        const uintptr_t pc = (uintptr_t)context->uc_mcontext.arm_pc;
        const uintptr_t lr = (uintptr_t)context->uc_mcontext.arm_lr;
        const uintptr_t sp = (uintptr_t)context->uc_mcontext.arm_sp;
        write_pointer(fd, "pc", pc);
        write_pointer(fd, "lr", lr);
        write_pointer(fd, "sp", sp);
        write_maps(fd);
        write_symbol_details(fd, "pc", pc);
        write_symbol_details(fd, "lr", lr);
    } else {
        write_text(fd, "registers=unavailable\n");
        write_maps(fd);
    }
#else
    write_text(fd, "registers=unsupported-architecture\n");
    write_maps(fd);
#endif

    void *frames[64];
    int frame_count = backtrace(frames, (int)(sizeof(frames) / sizeof(frames[0])));
    write_text(fd, "backtrace_begin\n");
    if (frame_count > 0) {
        backtrace_symbols_fd(frames, frame_count, fd);
    }
    write_text(fd, "backtrace_end\n");
    if (fd != STDERR_FILENO) {
        close(fd);
    }
}

typedef int (*sigaction_function)(int, const struct sigaction *, struct sigaction *);

static sigaction_function real_sigaction(void) {
    static sigaction_function function = NULL;
    if (function == NULL) {
        function = (sigaction_function)dlsym(RTLD_NEXT, "sigaction");
    }
    return function;
}

static int installs_function(const struct sigaction *action) {
    if (action->sa_flags & SA_SIGINFO) {
        return action->sa_sigaction != NULL && action->sa_sigaction != crash_handler;
    }
    return action->sa_handler != SIG_DFL && action->sa_handler != SIG_IGN
        && action->sa_handler != SIG_ERR;
}

int sigaction(int signal_number, const struct sigaction *action, struct sigaction *old_action) {
    sigaction_function real = real_sigaction();
    if (real == NULL) {
        errno = ENOSYS;
        return -1;
    }
    const int index = crash_signal_index(signal_number);
    if (!handlers_active || index < 0) {
        return real(signal_number, action, old_action);
    }
    const int had_chain = chained_set[index];
    const struct sigaction previous = chained[index];
    int result;
    if (action != NULL && installs_function(action)) {
        // Keep the report in front of the program's handler, with its flags
        // and mask.
        struct sigaction wrapped = *action;
        wrapped.sa_sigaction = crash_handler;
        wrapped.sa_flags = action->sa_flags | SA_SIGINFO;
        chained[index] = *action;
        chained_set[index] = 1;
        result = real(signal_number, &wrapped, old_action);
        if (result != 0) {
            chained[index] = previous;
            chained_set[index] = had_chain;
            return result;
        }
    } else {
        // A query, the default, or ignoring the signal: the program takes the
        // signal back. Restoring this library's own handler drops the chain.
        if (action != NULL) {
            chained_set[index] = 0;
        }
        result = real(signal_number, action, old_action);
        if (result != 0 && action != NULL) {
            chained_set[index] = had_chain;
            return result;
        }
    }
    // Callers save and restore handlers: report theirs, not the wrapper.
    if (old_action != NULL && had_chain) {
        *old_action = previous;
    }
    return result;
}

static int watched_program(void) {
    const char *wanted = getenv("LOCALDESKTOP_CRASH_EXE");
    if (wanted == NULL || wanted[0] == '\0') {
        return 1;
    }
    char executable[512];
    ssize_t length = readlink("/proc/self/exe", executable, sizeof(executable) - 1);
    if (length <= 0) {
        return 0;
    }
    executable[length] = '\0';
    const char *wanted_name = strrchr(wanted, '/');
    wanted_name = wanted_name != NULL ? wanted_name + 1 : wanted;
    const char *name = strrchr(executable, '/');
    name = name != NULL ? name + 1 : executable;
    return strcmp(name, wanted_name) == 0;
}

__attribute__((constructor)) static void install_handlers(void) {
    // Resolve now, not on first use: a lazy dlsym after fork in a threaded
    // program can deadlock, and every program the shell starts inherits the
    // interposer.
    sigaction_function real = real_sigaction();
    if (real == NULL || !watched_program()) {
        return;
    }
    // glibc loads its unwinder on the first backtrace(); never do that from
    // inside a crash, where the allocator may be what crashed.
    void *warm[1];
    backtrace(warm, 1);
    const char *configured_path = getenv("LOCALDESKTOP_CRASH_LOG");
    if (configured_path != NULL && configured_path[0] != '\0') {
        strncpy(crash_path, configured_path, sizeof(crash_path) - 1);
        crash_path[sizeof(crash_path) - 1] = '\0';
    }
    const char *configured_attempt = getenv("LOCALDESKTOP_ATTEMPT_ID");
    if (configured_attempt != NULL && configured_attempt[0] != '\0') {
        strncpy(attempt_id, configured_attempt, sizeof(attempt_id) - 1);
        attempt_id[sizeof(attempt_id) - 1] = '\0';
    }
    write_start_marker();

    struct sigaction action;
    memset(&action, 0, sizeof(action));
    sigemptyset(&action.sa_mask);
    action.sa_sigaction = crash_handler;
    action.sa_flags = SA_SIGINFO | SA_RESETHAND;
    for (size_t index = 0; index < CRASH_SIGNAL_COUNT; index++) {
        real(crash_signals[index], &action, NULL);
    }
    handlers_active = 1;
}
