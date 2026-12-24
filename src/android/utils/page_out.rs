//! Moves a hidden desktop's idle memory into Android's compressed swap, so
//! that phone makers' limits on background apps do not end it (see
//! `core::background_memory`).
//!
//! Only a process itself may page its memory out (`MADV_PAGEOUT`), so each one
//! is made to: Portal's own processes may trace each other. One thread, best
//! one that sleeps in a system call, is stopped, runs the `madvise` calls and
//! goes on where it was; the process's other threads never notice. What it needs again
//! comes back from swap page by page as it touches it.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::background_memory::{self as memory, Blocked, Process};
use crate::core::signal::{self, Signal};

/// Long enough that a glance at another app costs nothing, and short enough to
/// come before the first check after the screen goes off.
const FIRST: Duration = Duration::from_secs(15);
/// OxygenOS looks every two minutes and ends an app that was over each time.
const EVERY: Duration = Duration::from_secs(100);
/// While what was moved out is back and over the limit each time.
const BUSY: Duration = Duration::from_secs(30);
/// Coming back to the desktop waits for at most one step of this size.
const STEP: u64 = 16 << 20;

const PTRACE_SEIZE: libc::c_int = 0x4206;
const PTRACE_INTERRUPT: libc::c_int = 0x4207;
const NT_PRSTATUS: libc::c_int = 1;
const NT_ARM_SYSTEM_CALL: libc::c_int = 0x404;
const NT_ARM_SVE: libc::c_int = 0x405;
const NT_ARM_SSVE: libc::c_int = 0x40b;
const PTRACE_EVENT_STOP: libc::c_int = 128;
const SVC: u32 = 0xd400_0001;

static HIDDEN: AtomicBool = AtomicBool::new(false);

fn changed() -> &'static Signal {
    static CHANGED: OnceLock<Signal> = OnceLock::new();
    CHANGED.get_or_init(Signal::new)
}

/// The desktop left the screen or came back to it.
pub fn display_paused(paused: bool) {
    static WORKER: OnceLock<()> = OnceLock::new();
    if HIDDEN.swap(paused, Ordering::SeqCst) == paused {
        return;
    }
    changed().raise();
    WORKER.get_or_init(|| {
        // One thread for good: a traced process answers only the thread that
        // stopped it.
        let started = thread::Builder::new().name("page-out".into()).spawn(watch);
        if let Err(error) = started {
            log::warn!("Hidden desktops keep their memory: {error}");
        }
    });
}

fn watch() {
    loop {
        changed().take();
        if !HIDDEN.load(Ordering::SeqCst) {
            signal::wait(&[changed()], &[], None);
            continue;
        }
        let mut pause = FIRST;
        let mut squeezed = false;
        while !wait_while_hidden(pause) {
            // Playing apps are spared, and their sound should not stutter.
            if !crate::android::backend::pipewire_standalone_aaudio::media_playing() {
                let busy = squeezed;
                let now = pass(squeezed);
                squeezed |= now;
                pause = if busy && now { BUSY } else { EVERY };
            } else {
                pause = EVERY;
            }
        }
    }
}

/// True once the desktop is no longer hidden. Time the device sleeps counts,
/// so a late step runs as soon as something wakes it.
fn wait_while_hidden(time: Duration) -> bool {
    let end = awake_and_asleep() + time;
    let timer = timer(time);
    loop {
        if !HIDDEN.load(Ordering::SeqCst) {
            return true;
        }
        let Some(left) = end.checked_sub(awake_and_asleep()) else {
            return false;
        };
        changed().take();
        if HIDDEN.load(Ordering::SeqCst) {
            let timer: Vec<_> = timer.iter().map(AsRawFd::as_raw_fd).collect();
            signal::wait(&[changed()], &timer, Some(left));
        }
    }
}

fn awake_and_asleep() -> Duration {
    // SAFETY: zeroed is a valid timespec, and it is writable.
    let now = unsafe {
        let mut now: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now);
        now
    };
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// Readable after a time that goes on while the device sleeps. Without it the
/// wait is only longer.
fn timer(time: Duration) -> Option<OwnedFd> {
    // SAFETY: a fresh descriptor this alone owns, armed with a valid time.
    unsafe {
        let timer = libc::timerfd_create(libc::CLOCK_BOOTTIME, libc::TFD_CLOEXEC);
        if timer < 0 {
            return None;
        }
        let timer = OwnedFd::from_raw_fd(timer);
        let mut spec: libc::itimerspec = std::mem::zeroed();
        spec.it_value.tv_sec = time.as_secs() as libc::time_t;
        libc::timerfd_settime(timer.as_raw_fd(), 0, &spec, std::ptr::null_mut());
        Some(timer)
    }
}

/// Whether there was anything to move out. `again`: not for the first time
/// since the desktop was on screen.
fn pass(again: bool) -> bool {
    let Ok(device) = fs::read_to_string("/proc/meminfo") else {
        return false;
    };
    let before = processes();
    let chosen = memory::choose(
        before.clone(),
        memory::field(&device, "MemTotal").unwrap_or(0),
        again,
    );
    if chosen.is_empty() {
        return false;
    }
    let started = Instant::now();
    let mut free = memory::field(&device, "SwapFree").unwrap_or(0);
    let mut squeezed = 0;
    for process in chosen {
        // The last of the swap belongs to Android.
        if !HIDDEN.load(Ordering::SeqCst) || free < process.resident + (256 << 10) {
            break;
        }
        match squeeze(process.pid) {
            Ok(true) => {
                squeezed += 1;
                free = free.saturating_sub(process.resident);
            }
            Ok(false) => {}
            Err(error) => log::debug!("Could not page out process {}: {error}", process.pid),
        }
    }
    log::info!(
        "[memory] hidden desktop: {} MB resident, {} MB after paging out {squeezed} processes in {} ms",
        resident(&before) >> 10,
        resident(&processes()) >> 10,
        started.elapsed().as_millis()
    );
    true
}

fn resident(processes: &[Process]) -> u64 {
    processes.iter().map(|process| process.resident).sum()
}

/// Everything that counts as Portal: Android hides other apps' processes.
fn processes() -> Vec<Process> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let status = fs::read_to_string(entry.path().join("status")).ok()?;
            Some(Process {
                pid,
                resident: memory::field(&status, "VmRSS")?,
            })
        })
        .collect()
}

/// False when the process has no thread that could do it.
fn squeeze(pid: i32) -> io::Result<bool> {
    if pid as u32 == std::process::id() {
        return Ok(false);
    }
    let directory = format!("/proc/{pid}");
    let directory = Path::new(&directory);
    // A debugger or Wine may be tracing it.
    let status = fs::read_to_string(directory.join("status"))?;
    if memory::field(&status, "TracerPid") != Some(0) {
        return Ok(false);
    }
    let maps = fs::read_to_string(directory.join("maps"))?;
    let Some(code) = memory::vdso(&maps) else {
        return Ok(false);
    };
    let mut threads: Vec<_> = fs::read_dir(directory.join("task"))?
        .flatten()
        .filter_map(|task| {
            let tid = task.file_name().to_str()?.parse().ok()?;
            let call = fs::read_to_string(task.path().join("syscall")).ok()?;
            Some((tid, memory::blocked(&call)))
        })
        .collect();
    // Sleeping ones first: stopping them costs the app nothing.
    threads.sort_by_key(|(_, call)| call.is_none());
    for (tid, call) in threads {
        let Some(thread) = Stopped::new(tid, call)? else {
            continue;
        };
        let Some(entry) = thread.find_svc(code) else {
            return Ok(false);
        };
        for (start, end) in memory::ranges(&maps, STEP) {
            if !HIDDEN.load(Ordering::SeqCst) {
                break;
            }
            // Ranges that cannot be paged out, such as GPU buffers, refuse.
            thread.call(
                entry,
                libc::SYS_madvise as u64,
                [start, end - start, libc::MADV_PAGEOUT as u64],
            )?;
        }
        return Ok(true);
    }
    Ok(false)
}

/// arm64's `struct user_pt_regs`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Registers {
    x: [u64; 31],
    sp: u64,
    pc: u64,
    pstate: u64,
}

/// A thread held where it was. Dropping it lets it go on from there.
struct Stopped {
    tid: i32,
    registers: Registers,
    /// It may run something else, after which it gets these registers back.
    usable: bool,
    /// Signals that came meanwhile, for when it is itself again.
    signals: RefCell<Vec<libc::c_int>>,
}

impl Stopped {
    /// `call` is what the thread sleeps in, if it does. `None` when it woke up
    /// meanwhile, or is in the middle of something that must not be disturbed.
    fn new(tid: i32, call: Option<Blocked>) -> io::Result<Option<Stopped>> {
        ptrace(PTRACE_SEIZE, tid, 0, libc::PTRACE_O_TRACESYSGOOD as usize)?;
        let mut thread = Stopped {
            tid,
            registers: Registers::default(),
            usable: false,
            signals: RefCell::default(),
        };
        ptrace(PTRACE_INTERRUPT, tid, 0, 0)?;
        let status = thread.wait()?;
        if status >> 16 != PTRACE_EVENT_STOP {
            // A signal woke it first.
            thread.signals.get_mut().push(libc::WSTOPSIG(status));
            return Ok(None);
        }
        thread.registers = thread.read()?;
        thread.usable = match call {
            Some(call) => thread.back_to_sleep(call),
            None => thread.keeps_vectors(),
        };
        Ok(thread.usable.then_some(thread))
    }

    /// Point the registers at the start of the call the thread slept in. False
    /// when it was elsewhere by the time it stopped.
    fn back_to_sleep(&mut self, call: Blocked) -> bool {
        let registers = &mut self.registers;
        // The kernel already moved a restartable call back to its start. One
        // that reports the stop as EINTR instead is moved back here, so the
        // app never sees it.
        let interrupted = registers.x[0] as i64 == -i64::from(libc::EINTR);
        if registers.pc == call.next && interrupted {
            registers.x[0] = call.first_argument;
            registers.pc -= 4;
        }
        registers.sp == call.stack
            && registers.pc + 4 == call.next
            && registers.x[8] == call.number as u64
    }

    /// Whether a system call leaves the thread's vector registers alone. It
    /// keeps the ordinary ones but clears what SVE and SME add to them.
    fn keeps_vectors(&self) -> bool {
        [NT_ARM_SVE, NT_ARM_SSVE].into_iter().all(|kind| {
            // The start of `struct user_sve_header`: sizes, lengths, flags.
            let mut header = [0u16; 8];
            let mut vector = libc::iovec {
                iov_base: header.as_mut_ptr().cast(),
                iov_len: size_of_val(&header),
            };
            let vector_at = (&raw mut vector) as usize;
            let read = ptrace(libc::PTRACE_GETREGSET, self.tid, kind as usize, vector_at);
            // Refused where the processor has no such registers.
            read.is_err() || header[6] & 1 == 0
        })
    }

    fn find_svc(&self, (start, end): (u64, u64)) -> Option<u64> {
        (start..end).step_by(8).find_map(|at| {
            // SAFETY: only reads the traced thread's memory. A failed read
            // looks like all ones, which is no `svc`.
            let word = unsafe { libc::ptrace(libc::PTRACE_PEEKTEXT, self.tid, at as usize, 0) };
            let word = word as u64;
            if word as u32 == SVC {
                Some(at)
            } else if (word >> 32) as u32 == SVC {
                Some(at + 4)
            } else {
                None
            }
        })
    }

    fn call(&self, entry: u64, number: u64, arguments: [u64; 3]) -> io::Result<()> {
        let mut registers = self.registers;
        registers.x[..3].copy_from_slice(&arguments);
        registers.x[8] = number;
        registers.pc = entry;
        set(self.tid, NT_PRSTATUS, &registers)?;
        // Not a restart of the call it slept in.
        set(self.tid, NT_ARM_SYSTEM_CALL, &-1i32)?;
        // Once into the call and once out of it.
        let mut stops = 0;
        while stops < 2 {
            ptrace(libc::PTRACE_SYSCALL, self.tid, 0, 0)?;
            let status = self.wait()?;
            if libc::WSTOPSIG(status) == libc::SIGTRAP | 0x80 {
                stops += 1;
            } else if status >> 16 == 0 {
                self.signals.borrow_mut().push(libc::WSTOPSIG(status));
            }
        }
        Ok(())
    }

    fn wait(&self) -> io::Result<libc::c_int> {
        let mut status = 0;
        loop {
            // SAFETY: `status` is writable.
            if unsafe { libc::waitpid(self.tid, &mut status, libc::__WALL) } == self.tid {
                break;
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if libc::WIFSTOPPED(status) {
            Ok(status)
        } else {
            Err(io::Error::other("the process ended"))
        }
    }

    fn read(&self) -> io::Result<Registers> {
        let mut registers = Registers::default();
        let mut vector = libc::iovec {
            iov_base: (&raw mut registers).cast(),
            iov_len: size_of::<Registers>(),
        };
        let vector_at = (&raw mut vector) as usize;
        ptrace(
            libc::PTRACE_GETREGSET,
            self.tid,
            NT_PRSTATUS as usize,
            vector_at,
        )?;
        // A 32-bit process has fewer.
        if vector.iov_len != size_of::<Registers>() {
            return Err(io::Error::other("not a 64-bit process"));
        }
        Ok(registers)
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        // These fail only when the thread is gone.
        if self.usable {
            let _ = set(self.tid, NT_PRSTATUS, &self.registers);
        }
        let _ = ptrace(libc::PTRACE_DETACH, self.tid, 0, 0);
        for &signal in self.signals.get_mut().iter() {
            // SAFETY: no pointers are passed.
            unsafe { libc::syscall(libc::SYS_tkill, self.tid, signal) };
        }
    }
}

fn set<T>(tid: i32, kind: libc::c_int, value: &T) -> io::Result<()> {
    let mut vector = libc::iovec {
        iov_base: (value as *const T).cast_mut().cast(),
        iov_len: size_of::<T>(),
    };
    let vector_at = (&raw mut vector) as usize;
    ptrace(libc::PTRACE_SETREGSET, tid, kind as usize, vector_at)
}

fn ptrace(request: libc::c_int, tid: i32, address: usize, data: usize) -> io::Result<()> {
    // SAFETY: requests that take a pointer get one to a live iovec, and act
    // only on a thread this one traces.
    match unsafe { libc::ptrace(request, tid, address, data) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}
