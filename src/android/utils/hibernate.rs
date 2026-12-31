//! Puts the large apps of a hidden desktop to sleep, so that neither phone
//! makers' and Android's limits on background apps nor a shortage of memory
//! end all of it (see `core::background_memory`).
//!
//! Compressed swap does not help: what an app has swapped out still counts as
//! its own. So a sleeping app is stopped with `ptrace`, which Portal's own
//! processes may use on each other, and its memory moves to a file in memory
//! that belongs to no process. Android compresses that file like any other
//! memory. When it is in the way there, or the desktop stays hidden for long,
//! it moves on to storage. When the desktop is back on screen everything
//! returns to its place before the app goes on, and the app has no way to
//! tell.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::android::guest::hyprland;
use crate::android::utils::ndk;
use crate::core::background_memory::{
    self as memory, Allowed, Blocked, Device, Pace, Process, Recent, Room, Wear,
};
use crate::core::signal::{self, Signal};

/// Long enough that a glance at another app costs nothing.
const FIRST: Duration = Duration::from_secs(15);
/// A desktop above the makers' limits while on screen may be ended at any time
/// after it left. Long enough to tell which apps work.
const SOON: Duration = Duration::from_secs(5);
/// `OxygenOS` looks every two minutes. What was busy at first, or would not
/// stop, gets more than one chance before that.
const EVERY: Duration = Duration::from_secs(30);
/// How soon a shortage of memory is noticed, and a sleeping app that was ended
/// let go, for whoever waits for it.
const GLANCE: Duration = Duration::from_secs(5);
/// Hidden for so long, the desktop leaves the memory to the user's other apps.
const LONG: Duration = Duration::from_mins(10);
/// A thread the kernel does not let go of, such as one that waits for its new
/// child to start, takes longer. Its app stays awake.
const STOPPING: Duration = Duration::from_millis(500);
/// How long to wait for such a thread before it can be let go.
const LETTING_GO: Duration = Duration::from_secs(5);
/// Coming back to the desktop waits for at most one step of this size, and
/// each hand uses memory twice for no more than that.
const STEP: u64 = 32 << 20;
/// Threads that put memory back, where the device has two cores to spare.
const HANDS: usize = 6;
/// Bytes that stay free in storage.
const SPARE_STORAGE: u64 = 4 << 30;
/// Storage that writes fewer bytes a second would have the user wait too long
/// for the apps.
const SLOW: u64 = 200 << 20;
/// In Portal's files: what went to storage lately.
const WEAR: &str = "hibernation-written";
const PTRACE_SEIZE: libc::c_int = 0x4206;
const PTRACE_INTERRUPT: libc::c_int = 0x4207;
const NT_PRSTATUS: libc::c_int = 1;
const NT_ARM_SYSTEM_CALL: libc::c_int = 0x404;
const NT_ARM_SVE: libc::c_int = 0x405;
const NT_ARM_SSVE: libc::c_int = 0x40b;
const PTRACE_EVENT_STOP: libc::c_int = 128;
const SVC: u32 = 0xd400_0001;

static HIDDEN: AtomicBool = AtomicBool::new(false);
static SPARED: Mutex<Vec<i32>> = Mutex::new(Vec::new());
static RECENT: Mutex<Option<Recent>> = Mutex::new(None);
static PACE: Mutex<Pace> = Mutex::new(Pace::FIRST);
/// Bytes of all sleeping apps.
static ASLEEP: AtomicU64 = AtomicU64::new(0);
/// Of those, what is in storage.
static STORED: AtomicU64 = AtomicU64::new(0);
/// Bytes a hidden desktop takes up in memory, sleeping apps included; 0 while
/// it is on screen.
static USED: AtomicU64 = AtomicU64::new(0);
/// Bytes of memory the last time in the background made free.
static FREED: AtomicU64 = AtomicU64::new(0);
/// When sleeping memory goes to storage, in seconds of `awake_and_asleep`.
static MOVES_AT: AtomicU64 = AtomicU64::new(u64::MAX);
static MOVING: AtomicBool = AtomicBool::new(false);
/// Bytes of the apps the user is back for, until they all go on.
static WANTED: AtomicU64 = AtomicU64::new(0);

fn changed() -> &'static Signal {
    static CHANGED: OnceLock<Signal> = OnceLock::new();
    CHANGED.get_or_init(Signal::new)
}

/// The process at the other end draws the desktop, so it must never sleep.
pub fn spare(stream: &impl AsRawFd) {
    // SAFETY: a zeroed `ucred` is valid, and its size is the one given.
    let (result, peer) = unsafe {
        let mut peer: libc::ucred = std::mem::zeroed();
        let mut size = size_of::<libc::ucred>() as libc::socklen_t;
        let result = libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut peer).cast(),
            &raw mut size,
        );
        (result, peer)
    };
    if result != 0 {
        log::warn!("Unknown display client: {}", io::Error::last_os_error());
        return;
    }
    let mut spared = SPARED.lock().unwrap_or_else(PoisonError::into_inner);
    spared.retain(|&pid| pid != peer.pid && Path::new(&format!("/proc/{pid}")).exists());
    spared.push(peer.pid);
}

/// Have the kernel end apps before the desktop, should it run out of memory:
/// a browser tab can be loaded again. Done only while little is left.
pub fn protect_desktop() {
    if !device().short() {
        return;
    }
    let spared = SPARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    for (pid, seen) in Look::new().found {
        let path = format!("/proc/{pid}/oom_score_adj");
        let rating = fs::read_to_string(&path).unwrap_or_default();
        if let Some(rating) = memory::end_first(seen.held, &rating) {
            if !draws(pid, &spared) {
                // It may have ended by now.
                let _ = fs::write(path, rating.to_string());
            }
        }
    }
}

/// Tell what each process ran for, in clock ticks. What works while the
/// desktop is on screen is what the user is in.
pub fn note_use(processes: impl Iterator<Item = (i32, u64)>) {
    if !HIDDEN.load(Ordering::SeqCst) {
        with_recent(|recent| recent.note(awake_and_asleep().as_secs_f64(), processes));
    }
}

fn with_recent<T>(then: impl FnOnce(&mut Recent) -> T) -> T {
    let mut recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
    then(recent.get_or_insert_default())
}

/// How long the apps the user would be back for now take to be in place.
pub fn wait_ahead() -> Duration {
    let pace = PACE.lock().unwrap_or_else(PoisonError::into_inner);
    pace.time(WANTED.load(Ordering::Relaxed))
}

/// Bytes of all sleeping apps.
fn asleep() -> u64 {
    ASLEEP.load(Ordering::Relaxed)
}

/// What there is to tell the user, in bytes.
pub struct Figures {
    /// What the desktop takes up in memory.
    pub used: u64,
    pub asleep: u64,
    pub stored: u64,
    pub freed: u64,
    pub written: u64,
    pub writable: u64,
    /// Seconds until what sleeps goes to storage.
    pub moves_in: Option<u64>,
    pub device: Device,
}

/// As of the last look at a hidden desktop. `None` for one on screen, unless
/// asked to `look` now.
pub fn figures(look: bool) -> Option<Figures> {
    let used = match USED.load(Ordering::Relaxed) {
        0 if look => Look::new().taken(),
        0 => return None,
        used => used,
    };
    Some(Figures {
        used,
        asleep: asleep(),
        stored: STORED.load(Ordering::Relaxed),
        freed: FREED.load(Ordering::Relaxed),
        written: read_wear().written(unix_time()),
        writable: Wear::most(storage_room().capacity),
        moves_in: match MOVES_AT.load(Ordering::Relaxed) {
            _ if MOVING.load(Ordering::Relaxed) => Some(0),
            u64::MAX => None,
            at => Some(at.saturating_sub(awake_and_asleep().as_secs())),
        },
        device: device(),
    })
}

/// Whether apps the user is back for still sleep.
pub fn waking() -> bool {
    WANTED.load(Ordering::Relaxed) > 0
}

/// Have the ones the user will want first at the front. Returns how many.
fn line_up(sleeping: &mut [Sleeper]) -> usize {
    let first = with_recent(|recent| recent.sort(sleeping, |one| one.pid, Sleeper::stored));
    let stored = |sleeping: &[Sleeper]| sleeping.iter().map(Sleeper::stored).sum();
    ASLEEP.store(stored(sleeping), Ordering::Relaxed);
    WANTED.store(stored(&sleeping[..first]), Ordering::Relaxed);
    first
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
        // stopped it, and ends with it.
        let started = thread::Builder::new().name("hibernate".into()).spawn(watch);
        if let Err(error) = started {
            log::warn!("Hidden desktops stay awake: {error}");
        }
    });
}

fn watch() {
    let mut sleeping: Vec<Sleeper> = Vec::new();
    let mut storage = Storage::default();
    loop {
        changed().take();
        if !HIDDEN.load(Ordering::SeqCst) {
            wake(&mut sleeping);
            hyprland::apps_asleep(false);
            USED.store(0, Ordering::Relaxed);
            STORED.store(0, Ordering::Relaxed);
            MOVES_AT.store(u64::MAX, Ordering::Relaxed);
            signal::wait(&[changed()], &[], None);
            continue;
        }
        let hidden = awake_and_asleep();
        let mut before = Look::new();
        let ran = before.found.iter().map(|(pid, seen)| (*pid, seen.ran));
        with_recent(|recent| recent.note(before.at.as_secs_f64(), ran));
        USED.store(before.taken(), Ordering::Relaxed);
        FREED.store(0, Ordering::Relaxed);
        let setting = fs::read_to_string(files().join("hibernation")).unwrap_or_default();
        let allowed = Allowed::read(&setting);
        let above = before.held() > Room::new(&device(), stock()).working;
        let mut pause = if above { SOON } else { FIRST };
        let mut short = false;
        let mut unfit = HashSet::new();
        while !wait_while_hidden(pause, &mut short, &mut sleeping) {
            pause = EVERY;
            let mut now = Look::new();
            let music = crate::android::backend::pipewire_standalone_aaudio::media_playing();
            let mut more = false;
            while allowed.sleep
                && put_to_sleep(
                    now.processes(&before, music),
                    music,
                    more,
                    &mut sleeping,
                    &mut unfit,
                )
            {
                more = true;
                now = Look::new();
            }
            let long = LONG.checked_sub(awake_and_asleep().saturating_sub(hidden));
            let long = long.filter(|left| !left.is_zero());
            tell(&now, &mut sleeping);
            if allowed.storage {
                storage.take(&mut sleeping, now.held(), long.is_none());
                MOVING.store(false, Ordering::Relaxed);
            }
            tell(&now, &mut sleeping);
            let moves = long.filter(|_| allowed.storage && storage.takes_more(&sleeping));
            let at = moves.map_or(u64::MAX, |left| (awake_and_asleep() + left).as_secs());
            MOVES_AT.store(at, Ordering::Relaxed);
            // On time for that.
            pause = pause.min(long.unwrap_or(EVERY) + Duration::from_millis(100));
            before = now;
        }
    }
}

/// Have the user's figures follow what was done.
fn tell(look: &Look, sleeping: &mut [Sleeper]) {
    line_up(sleeping);
    let in_memory: u64 = sleeping.iter().map(Sleeper::in_memory).sum();
    let compressed: u64 = sleeping.iter().map(Sleeper::compressed).sum();
    let kept = memory::taken(in_memory - compressed, compressed);
    STORED.store(asleep().saturating_sub(in_memory), Ordering::Relaxed);
    USED.store(look.taken() + kept, Ordering::Relaxed);
    FREED.fetch_max(asleep().saturating_sub(kept), Ordering::Relaxed);
}

fn device() -> Device {
    Device::read(&fs::read_to_string("/proc/meminfo").unwrap_or_default())
}

/// True once the desktop is no longer hidden. Returns early when the device
/// gets `short` of memory. Time the device sleeps counts, so a late step runs
/// as soon as something wakes it.
fn wait_while_hidden(time: Duration, short: &mut bool, sleeping: &mut Vec<Sleeper>) -> bool {
    let end = awake_and_asleep() + time;
    let timer = timer(time);
    loop {
        if !HIDDEN.load(Ordering::SeqCst) {
            return true;
        }
        sleeping.retain_mut(Sleeper::is_alive);
        let Some(left) = end.checked_sub(awake_and_asleep()) else {
            return false;
        };
        changed().take();
        if HIDDEN.load(Ordering::SeqCst) {
            let timer: Vec<_> = timer.iter().map(AsRawFd::as_raw_fd).collect();
            signal::wait(&[changed()], &timer, Some(left.min(GLANCE)));
        }
        let was_short = std::mem::replace(short, device().short());
        if *short && !was_short {
            return !HIDDEN.load(Ordering::SeqCst);
        }
    }
}

fn awake_and_asleep() -> Duration {
    // SAFETY: zeroed is a valid timespec, and it is writable.
    let now = unsafe {
        let mut now: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut now);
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
        libc::timerfd_settime(timer.as_raw_fd(), 0, &raw const spec, std::ptr::null_mut());
        Some(timer)
    }
}

/// Everything that counts as Portal at one time: Android hides other apps'
/// processes.
struct Look {
    at: Duration,
    found: HashMap<i32, Seen>,
}

struct Seen {
    parent: i32,
    /// Memory in KiB, and how much of it is compressed.
    held: u64,
    swapped: u64,
    /// Clock ticks it ran for.
    ran: u64,
    /// Bytes it wrote to storage, as a download does with little work.
    wrote: u64,
}

impl Look {
    fn new() -> Self {
        let read = |entry: fs::DirEntry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let file = |name| fs::read_to_string(entry.path().join(name));
            let (parent, ran) = memory::parent_and_ran(&file("stat").ok()?)?;
            let status = file("status").ok()?;
            let seen = Seen {
                parent,
                held: memory::held(&status)?,
                swapped: memory::field(&status, "VmSwap").unwrap_or(0),
                ran,
                wrote: memory::field(&file("io").unwrap_or_default(), "write_bytes").unwrap_or(0),
            };
            Some((pid, seen))
        };
        Self {
            at: awake_and_asleep(),
            found: fs::read_dir("/proc")
                .map_or_default(|entries| entries.flatten().filter_map(read).collect()),
        }
    }

    /// KiB all of them hold.
    fn held(&self) -> u64 {
        self.found.values().map(|seen| seen.held).sum()
    }

    /// Bytes they take up. Android tells no app what the driver keeps for each
    /// process, so that part of graphics memory is missing.
    fn taken(&self) -> u64 {
        let swapped = self.found.values().map(|seen| seen.swapped).sum();
        (memory::taken(self.held().saturating_sub(swapped), swapped) << 10) + self.buffers()
    }

    /// Bytes of the graphics buffers they have open, which no process counts as
    /// its own. Several share most of them.
    fn buffers(&self) -> u64 {
        let mut found = HashMap::new();
        for pid in self.found.keys() {
            let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
                continue;
            };
            for entry in entries.flatten() {
                let link = fs::read_link(entry.path()).unwrap_or_default();
                if !link.to_string_lossy().contains("dmabuf") {
                    continue;
                }
                let info = Path::new("/proc").join(pid.to_string()).join("fdinfo");
                let info = fs::read_to_string(info.join(entry.file_name())).unwrap_or_default();
                let Some((inode, bytes)) = memory::buffer(&info) else {
                    continue;
                };
                let inode = inode.or_else(|| Some(fs::metadata(entry.path()).ok()?.ino()));
                if let Some(inode) = inode {
                    found.insert(inode, bytes);
                }
            }
        }
        found.values().sum()
    }

    fn processes(&self, before: &Self, music: bool) -> Vec<Process> {
        // SAFETY: no pointers are passed.
        let ticks_a_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
        let time = self.at.saturating_sub(before.at).as_millis() as u64;
        let parents: HashMap<i32, i32> = self
            .found
            .iter()
            .map(|(pid, seen)| (*pid, seen.parent))
            .collect();
        let command = |pid| {
            let found = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            String::from_utf8_lossy(&found).into_owned()
        };
        let app = |&pid: &i32| (pid, memory::app(pid, &parents, command));
        let apps: HashMap<i32, i32> = self.found.keys().map(app).collect();
        let mut work = Vec::new();
        // Milliseconds and bytes, by app.
        let mut done: HashMap<i32, (u64, u64)> = HashMap::new();
        for (pid, seen) in &self.found {
            let before = before.found.get(pid);
            let (had_run, had_written) = before.map_or((0, 0), |seen| (seen.ran, seen.wrote));
            let ran = seen.ran.saturating_sub(had_run) * 1000 / ticks_a_second;
            let wrote = seen.wrote.saturating_sub(had_written);
            if before.is_none() || !memory::idle(time, ran, wrote, music) {
                work.push(*pid);
            }
            let done = done.entry(apps[pid]).or_default();
            *done = (done.0 + ran, done.1 + wrote);
        }
        let working = memory::working(&work, &parents);
        let employers = memory::employers(&work, &apps, &parents);
        self.found
            .iter()
            .map(|(pid, seen)| {
                let app = apps[pid];
                let (ran, wrote) = done.get(&app).copied().unwrap_or_default();
                let whole = memory::stoppable(time, ran, wrote, music);
                Process {
                    pid: *pid,
                    held: seen.held,
                    idle: !working.contains(pid),
                    fixed: false,
                    asleep: false,
                    app,
                    whole: whole && !employers.contains(&app),
                }
            })
            .collect()
    }
}

/// Whether Android started a process for Portal, as it did this one. Linux
/// programs come from this one, and go to Android's init when it is gone.
fn from_android(pid: i32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    // SAFETY: no pointers are passed.
    memory::parent_and_ran(&stat).is_some_and(|(parent, _)| parent == unsafe { libc::getppid() })
}

/// Whether a process belongs to the desktop itself rather than to an app.
fn draws(pid: i32, spared: &[i32]) -> bool {
    // The compositor waits for the X server it started.
    pid as u32 == std::process::id()
        || spared.contains(&pid)
        || from_android(pid)
        || fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|name| name == "Xwayland\n")
}

/// Makers known to leave the memory of background apps to Android.
fn stock() -> bool {
    static STOCK: OnceLock<bool> = OnceLock::new();
    *STOCK.get_or_init(|| {
        ndk::property(c"ro.product.manufacturer").is_some_and(|maker| maker == "Google")
    })
}

/// True when some did.
fn put_to_sleep(
    mut processes: Vec<Process>,
    music: bool,
    more: bool,
    sleeping: &mut Vec<Sleeper>,
    unfit: &mut HashSet<i32>,
) -> bool {
    let held: u64 = processes.iter().map(|process| process.held).sum();
    let mut room = Room::new(&device(), stock());
    if music {
        room = room.with_music();
    }
    {
        let spared = SPARED.lock().unwrap_or_else(PoisonError::into_inner);
        for process in &mut processes {
            process.fixed = unfit.contains(&process.pid) || draws(process.pid, &spared);
            process.asleep = sleeping.iter().any(|sleeper| sleeper.pid == process.pid);
        }
    }
    let chosen = memory::choose(processes, room, more);
    if chosen.is_empty() {
        return false;
    }
    hyprland::apps_asleep(true);
    let started = Instant::now();
    let (mut count, mut stored) = (0, 0);
    for process in chosen {
        if !HIDDEN.load(Ordering::SeqCst) {
            break;
        }
        match Sleeper::new(process.pid) {
            Ok(Some(mut sleeper)) => {
                if let Err(error) = sleeper.store() {
                    log::warn!("Could not store process {}: {error}", process.pid);
                }
                // Nothing gained: it may as well go on, unless its app sleeps.
                if sleeper.runs.is_empty() && !process.whole {
                    unfit.insert(process.pid);
                    continue;
                }
                count += 1;
                stored += sleeper.stored();
                // Also when it kept some: what is stored has to come back.
                sleeping.push(sleeper);
            }
            // Such as one that is traced. It may do at the next look.
            Ok(None) => {}
            Err(error) => log::debug!("Could not stop process {}: {error}", process.pid),
        }
    }
    if count == 0 {
        return false;
    }
    log::info!(
        "[memory] hidden desktop: {} MB, of which {} MB sleep with {count} processes after {} ms",
        held >> 10,
        stored >> 20,
        started.elapsed().as_millis()
    );
    true
}

/// Put everything back, and let each app go on as soon as its own is.
fn wake(sleeping: &mut Vec<Sleeper>) {
    sleeping.retain_mut(Sleeper::is_alive);
    let first = line_up(sleeping);
    if sleeping.is_empty() {
        return;
    }
    let started = Instant::now();
    let all: Vec<_> = sleeping.iter_mut().map(Sleeper::take_stored).collect();
    let work: Vec<_> = all
        .iter()
        .flat_map(|stored| (0..stored.pieces.len()).map(move |index| (stored, index)))
        .collect();
    let next = AtomicUsize::new(0);
    let put_back_next = || {
        let piece = work.get(next.fetch_add(1, Ordering::Relaxed));
        if let Some((stored, index)) = piece {
            stored.put_back(*index);
        }
        piece.is_some()
    };
    // Only this thread can let them go.
    let mut waiting: Vec<_> = sleeping.drain(..).map(Some).collect();
    let mut let_go = |all_done: bool| {
        for (sleeper, stored) in waiting.iter_mut().zip(&all) {
            let left = stored.left.load(Ordering::Acquire);
            if sleeper.is_none() || (left > 0 && !all_done) {
                continue;
            }
            if left > 0 || stored.failed.load(Ordering::Relaxed) {
                // It would go on with holes in its memory.
                log::error!("Could not wake process {}", stored.pid);
                // SAFETY: no pointers are passed.
                unsafe { libc::kill(stored.pid, libc::SIGKILL) };
            }
            *sleeper = None;
        }
        let wanted = waiting[..first].iter().any(Option::is_some);
        if wanted {
            return;
        }
        let bytes = WANTED.swap(0, Ordering::Relaxed);
        if bytes > 0 {
            let time = started.elapsed();
            let mut pace = PACE.lock().unwrap_or_else(PoisonError::into_inner);
            log::info!(
                "[memory] desktop back: {first} processes of {} with {} MB awake after {} ms, {} expected",
                all.len(),
                bytes >> 20,
                time.as_millis(),
                pace.time(bytes).as_millis()
            );
            pace.note(bytes, time);
        }
    };
    let cores = thread::available_parallelism().map_or(1, usize::from);
    let hands = cores.saturating_sub(2).clamp(2, HANDS);
    thread::scope(|scope| {
        for _ in 1..hands.min(work.len()) {
            scope.spawn(|| while put_back_next() {});
        }
        while put_back_next() {
            let_go(false);
        }
    });
    let_go(true);
    log::info!(
        "[memory] desktop back: all {} MB awake after {} ms",
        ASLEEP.swap(0, Ordering::Relaxed) >> 20,
        started.elapsed().as_millis()
    );
}

/// What was moved out of a process.
struct Stored {
    pid: i32,
    runs: Vec<(u64, u64)>,
    pieces: Vec<Piece>,
    file: Option<OwnedFd>,
    /// Where the first so many of the `pieces` are instead.
    storage: Option<OwnedFd>,
    moved: usize,
    /// Pieces that are not back.
    left: AtomicUsize,
    failed: AtomicBool,
}

impl Stored {
    fn put_back(&self, index: usize) {
        if let Err(error) = self.try_put_back(index) {
            log::error!("Part of process {} is lost: {error}", self.pid);
            self.failed.store(true, Ordering::Relaxed);
        }
        self.left.fetch_sub(1, Ordering::Release);
    }

    fn try_put_back(&self, index: usize) -> io::Result<()> {
        let piece = &self.pieces[index];
        let storage = self.storage.as_ref().filter(|_| index < self.moved);
        let file = storage.or(self.file.as_ref());
        let file = file.ok_or(io::ErrorKind::NotFound)?;
        let window = Window::new(file, piece.offset, piece.length)?;
        if storage.is_some() {
            window.fetch();
        }
        window.copy(self.pid, &self.runs[piece.runs.clone()], Direction::In)?;
        if storage.is_none() {
            window.free();
        }
        Ok(())
    }
}

/// A process with every thread stopped. Dropping it lets it go on, which is
/// only right with its memory in place.
struct Sleeper {
    pid: i32,
    threads: Vec<Stopped>,
    /// What was moved out, in the order it lies in `file`.
    runs: Vec<(u64, u64)>,
    file: Option<OwnedFd>,
    /// Where the first so many of the `pieces` are instead.
    storage: Option<File>,
    moved: usize,
    /// Bytes that Android was made to compress.
    compressed: u64,
}

/// Successive runs of about a step's quarter together.
struct Piece {
    offset: u64,
    length: u64,
    runs: std::ops::Range<usize>,
}

impl Sleeper {
    /// `None` when the process should be left alone.
    fn new(pid: i32) -> io::Result<Option<Self>> {
        let directory = format!("/proc/{pid}");
        let directory = Path::new(&directory);
        // A debugger or Wine may be tracing it.
        let status = fs::read_to_string(directory.join("status"))?;
        if memory::field(&status, "TracerPid") != Some(0) {
            return Ok(None);
        }
        let mut sleeper = Self {
            pid,
            threads: Vec::new(),
            runs: Vec::new(),
            file: None,
            storage: None,
            moved: 0,
            compressed: 0,
        };
        let give_up = Instant::now() + STOPPING;
        let mut seen = HashSet::new();
        // Threads that still run can start more.
        loop {
            let mut found = Vec::new();
            for task in fs::read_dir(directory.join("task"))?.flatten() {
                let Some(tid) = task.file_name().to_str().and_then(|name| name.parse().ok()) else {
                    continue;
                };
                if !seen.insert(tid) {
                    continue;
                }
                let call = fs::read_to_string(task.path().join("syscall")).unwrap_or_default();
                // One that is gone by now needs no stopping.
                if let Some(thread) = Stopped::interrupt(tid, memory::blocked(&call))? {
                    found.push(thread);
                }
            }
            if found.is_empty() {
                break;
            }
            for thread in &mut found {
                if !thread.arrive(give_up)? {
                    return Ok(None);
                }
            }
            sleeper.threads.append(&mut found);
        }
        Ok((!sleeper.threads.is_empty()).then_some(sleeper))
    }

    /// False once it was ended, which its parent learns when this has asked.
    fn is_alive(&mut self) -> bool {
        self.threads.retain(|thread| {
            let mut status = 0;
            // SAFETY: `status` is writable.
            let answer =
                unsafe { libc::waitpid(thread.tid, &raw mut status, libc::__WALL | libc::WNOHANG) };
            answer == 0 || (answer == thread.tid && libc::WIFSTOPPED(status))
        });
        !self.threads.is_empty()
    }

    fn stored(&self) -> u64 {
        self.runs.iter().map(|(start, end)| end - start).sum()
    }

    /// Move the process's memory out of it, as far as the desktop stays hidden.
    fn store(&mut self) -> io::Result<()> {
        let directory = format!("/proc/{}", self.pid);
        let directory = Path::new(&directory);
        let maps = fs::read_to_string(directory.join("maps"))?;
        let Some(code) = memory::vdso(&maps) else {
            return Ok(());
        };
        let Some(worker) = self.threads.iter().position(Stopped::can_work) else {
            return Ok(());
        };
        let Some(entry) = self.threads[worker].find_svc(code) else {
            return Ok(());
        };
        let pages = File::open(directory.join("pagemap"))?;
        let mut steps = Vec::new();
        for (start, end) in memory::regions(&fs::read_to_string(directory.join("smaps"))?) {
            for at in (start..end).step_by(STEP as usize) {
                let end = end.min(at + STEP);
                let runs = used(&pages, at, end)?;
                if !runs.is_empty() {
                    steps.push((at, end, runs));
                }
            }
        }
        let size: u64 = steps
            .iter()
            .flat_map(|(_, _, runs)| runs)
            .map(|(start, end)| end - start)
            .sum();
        let file = ndk::memory_file(c"portal-sleeping-app", size as usize)?;
        let mut offset = 0;
        for (start, end, runs) in steps {
            if !HIDDEN.load(Ordering::SeqCst) {
                break;
            }
            let length = runs.iter().map(|(start, end)| end - start).sum();
            let window = Window::new(&file, offset, length)?;
            match window.copy(self.pid, &runs, Direction::Out) {
                // There is a page that cannot be read, so all of it stays.
                Err(error) if error.raw_os_error() == Some(libc::EFAULT) => continue,
                copied => copied?,
            }
            if self.file.is_none() {
                self.file = Some(file.try_clone()?);
            }
            // From here on the only copy is the stored one.
            self.runs.extend(runs);
            offset += length;
            self.threads[worker].call(
                entry,
                libc::SYS_madvise as u64,
                [start, end - start, libc::MADV_DONTNEED as u64],
            )?;
            if device().can_swap(length >> 10) && window.compress() {
                self.compressed += length;
            }
        }
        Ok(())
    }

    fn pieces(&self) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let (mut offset, mut length, mut first) = (0, 0, 0);
        for (index, (start, end)) in self.runs.iter().enumerate() {
            length += end - start;
            if length >= STEP / 4 || index + 1 == self.runs.len() {
                pieces.push(Piece {
                    offset,
                    length,
                    runs: first..index + 1,
                });
                offset += length;
                (length, first) = (0, index + 1);
            }
        }
        pieces
    }

    /// Bytes that are not in storage.
    fn in_memory(&self) -> u64 {
        let pieces = self.pieces();
        pieces[self.moved.min(pieces.len())..]
            .iter()
            .map(|piece| piece.length)
            .sum()
    }

    /// Bytes of those that Android compressed.
    fn compressed(&self) -> u64 {
        self.compressed.min(self.in_memory())
    }

    /// Move the rest of what is stored on to `storage`, as far as the desktop
    /// stays hidden and `go_on`, told of the bytes and the time so far, agrees.
    fn move_to_storage(&mut self, go_on: impl Fn(u64, Duration) -> bool) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let pieces = self.pieces();
        let storage = match &mut self.storage {
            Some(storage) => storage,
            none => none.insert(unnamed_file()?),
        };
        let started = Instant::now();
        let mut done = 0;
        for piece in &pieces[self.moved..] {
            if !HIDDEN.load(Ordering::SeqCst) || !go_on(done, started.elapsed()) {
                break;
            }
            let window = Window::new(file, piece.offset, piece.length)?;
            // SAFETY: the window's own range, which nothing writes to.
            let bytes = unsafe { std::slice::from_raw_parts(window.start.cast(), window.length) };
            storage.write_all_at(bytes, piece.offset)?;
            // Only what has arrived may go from memory.
            storage.sync_data()?;
            self.moved += 1;
            window.free();
            forget(storage, piece);
            done += piece.length;
        }
        Ok(())
    }

    fn take_stored(&mut self) -> Stored {
        let pieces = self.pieces();
        Stored {
            pid: self.pid,
            runs: std::mem::take(&mut self.runs),
            left: pieces.len().into(),
            pieces,
            file: self.file.take(),
            storage: self.storage.take().map(OwnedFd::from),
            moved: self.moved,
            failed: false.into(),
        }
    }
}

/// Runs of pages between two addresses that have something in them.
fn used(pages: &File, start: u64, end: u64) -> io::Result<Vec<(u64, u64)>> {
    // SAFETY: no pointers are passed.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    let mut bytes = vec![0; ((end - start) / page * 8) as usize];
    pages.read_exact_at(&mut bytes, start / page * 8)?;
    let entries: Vec<u64> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|&entry| u64::from_ne_bytes(entry))
        .collect();
    Ok(memory::runs(start, page, &entries))
}

/// A new file in storage that goes away with Portal, however it ends.
fn unnamed_file() -> io::Result<File> {
    let path = files().join("sleeping-app");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    fs::remove_file(&path)?;
    Ok(file)
}

fn files() -> &'static Path {
    Path::new(crate::core::config::APP_FILES_ROOT)
}

fn unix_time() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.unwrap_or_default().as_secs()
}

/// Kept in a file: Portal may start several times a day.
fn read_wear() -> Wear {
    let kept = fs::read_to_string(files().join(WEAR)).ok();
    kept.and_then(|kept| Wear::read(&kept)).unwrap_or_default()
}

/// Bytes in the storage Portal's files are in.
#[derive(Default)]
struct StorageRoom {
    free: u64,
    capacity: u64,
}

fn storage_room() -> StorageRoom {
    // SAFETY: a valid path and a writable result.
    unsafe {
        let mut found: libc::statvfs64 = std::mem::zeroed();
        let path = std::ffi::CString::new(crate::core::config::APP_FILES_ROOT).unwrap_or_default();
        match libc::statvfs64(path.as_ptr(), &raw mut found) {
            0 => StorageRoom {
                free: found.f_bavail * found.f_frsize,
                capacity: found.f_blocks * found.f_frsize,
            },
            _ => StorageRoom::default(),
        }
    }
}

/// Have Android drop its own copy of what is in storage.
fn forget(storage: &File, piece: &Piece) {
    // SAFETY: no pointers are passed.
    unsafe {
        libc::posix_fadvise64(
            storage.as_raw_fd(),
            piece.offset as libc::off64_t,
            piece.length as libc::off64_t,
            libc::POSIX_FADV_DONTNEED,
        )
    };
}

/// What storage takes, over all desktops this process shows.
#[derive(Default)]
struct Storage {
    slow: bool,
}

impl Storage {
    /// Whether something will move once the user is away for long.
    fn takes_more(&self, sleeping: &[Sleeper]) -> bool {
        let most = sleeping.iter().map(Sleeper::in_memory).max().unwrap_or(0);
        let room = storage_room();
        most > 0
            && !self.slow
            && room.free >= SPARE_STORAGE + most
            && read_wear().left(unix_time(), room.capacity, false) >= STEP
    }

    /// Move sleeping memory to storage where it is in the way: Android 17
    /// counts it as Portal's, the device needs it, or the user is away for
    /// `long`. `held`: KiB the processes still hold.
    fn take(&mut self, sleeping: &mut [Sleeper], held: u64, long: bool) {
        let started = Instant::now();
        let mut total = 0;
        // What has the most to give first.
        sleeping.sort_by_key(|sleeper| std::cmp::Reverse(sleeper.in_memory()));
        for index in 0..sleeping.len() {
            let kept: u64 = sleeping.iter().map(Sleeper::in_memory).sum();
            let device = device();
            let needed =
                device.short() || !device.can_swap(0) || held + (kept >> 10) > device.keeps();
            let sleeper = &mut sleeping[index];
            let amount = sleeper.in_memory();
            if amount == 0 || !(needed || (long && !self.slow)) {
                break;
            }
            let room = storage_room();
            let mut wear = read_wear();
            let left = wear.left(unix_time(), room.capacity, needed);
            if room.free < SPARE_STORAGE + amount || left < STEP {
                log::info!("[memory] storage has no room for {} MB", amount >> 20);
                break;
            }
            let fast = |done: u64, time: Duration| {
                done < 4 * STEP || done as f64 >= SLOW as f64 * time.as_secs_f64()
            };
            MOVING.store(true, Ordering::Relaxed);
            let go_on = |done, time| done < left && (needed || fast(done, time));
            let result = sleeper.move_to_storage(go_on);
            // Also what was written before an error.
            let done = amount - sleeper.in_memory();
            wear.add(unix_time(), done);
            if let Err(error) = fs::write(files().join(WEAR), wear.to_string()) {
                log::warn!("Could not note what went to storage: {error}");
            }
            total += done;
            match result {
                Ok(()) => {
                    self.slow |=
                        !needed && done < amount.min(left) && HIDDEN.load(Ordering::SeqCst);
                }
                Err(error) => {
                    log::warn!("Could not move process {} to storage: {error}", sleeper.pid);
                    break;
                }
            }
        }
        if total > 0 {
            log::info!(
                "[memory] {} MB of it moved to storage after {} ms",
                total >> 20,
                started.elapsed().as_millis()
            );
        }
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Out,
    In,
}

/// Part of the file with stored memory, mapped while something is copied.
struct Window {
    start: *mut libc::c_void,
    length: usize,
}

impl Window {
    fn new(file: &impl AsRawFd, offset: u64, length: u64) -> io::Result<Self> {
        let length = length as usize;
        // SAFETY: a new mapping where the kernel likes.
        let start = unsafe {
            libc::mmap64(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                offset as libc::off64_t,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { start, length })
    }

    /// Copy all of the window from or to the runs of a process's memory.
    fn copy(&self, pid: i32, runs: &[(u64, u64)], direction: Direction) -> io::Result<()> {
        const MOST: u64 = 1 << 20;
        let mut parts = runs.iter().flat_map(|&(start, end)| {
            (start..end)
                .step_by(MOST as usize)
                .map(move |at| libc::iovec {
                    iov_base: at as *mut libc::c_void,
                    iov_len: (end - at).min(MOST) as usize,
                })
        });
        let mut done = 0;
        loop {
            let batch: Vec<_> = parts.by_ref().take(256).collect();
            if batch.is_empty() {
                break;
            }
            let length = batch.iter().map(|part| part.iov_len).sum();
            debug_assert!(done + length <= self.length);
            let local = libc::iovec {
                // SAFETY: the runs are as long as the window together.
                iov_base: unsafe { self.start.byte_add(done) },
                iov_len: length,
            };
            let call = match direction {
                Direction::Out => libc::SYS_process_vm_readv,
                Direction::In => libc::SYS_process_vm_writev,
            };
            // SAFETY: `local` lies in the window, and the other addresses are
            // the stopped process's own.
            let copied = unsafe {
                libc::syscall(
                    call,
                    pid,
                    &raw const local,
                    1usize,
                    batch.as_ptr(),
                    batch.len(),
                    0usize,
                )
            };
            if copied < 0 {
                return Err(io::Error::last_os_error());
            }
            // It ends early where a page cannot be used.
            if copied as usize != length {
                return Err(io::Error::from_raw_os_error(libc::EFAULT));
            }
            done += length;
        }
        Ok(())
    }

    /// Have Android compress it now rather than when memory runs out.
    fn compress(&self) -> bool {
        // SAFETY: the window's own range. Refused before Linux 5.4.
        unsafe { libc::madvise(self.start, self.length, libc::MADV_PAGEOUT) == 0 }
    }

    /// Read all of it from storage at once rather than page by page.
    fn fetch(&self) {
        // SAFETY: the window's own range.
        unsafe { libc::madvise(self.start, self.length, libc::MADV_WILLNEED) };
    }

    /// Give the memory behind it back to Android.
    fn free(&self) {
        // SAFETY: the window's own range, which nothing reads again.
        unsafe { libc::madvise(self.start, self.length, libc::MADV_REMOVE) };
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: mapped by `new` and not used after this.
        unsafe { libc::munmap(self.start, self.length) };
    }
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
    held: bool,
    /// What it slept in when it was asked to stop.
    call: Option<Blocked>,
    registers: Registers,
    /// `registers` are not the ones it has at the moment.
    moved: std::cell::Cell<bool>,
    /// Signals that came while it worked, for when it is itself again.
    signals: RefCell<Vec<libc::c_int>>,
}

impl Stopped {
    /// `None` when there is no such thread any more.
    fn interrupt(tid: i32, call: Option<Blocked>) -> io::Result<Option<Self>> {
        // Without its memory it must not outlive the one who can return it.
        let options = libc::PTRACE_O_TRACESYSGOOD | libc::PTRACE_O_EXITKILL;
        match ptrace(PTRACE_SEIZE, tid, 0, options as usize) {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return Ok(None),
            result => result?,
        }
        let thread = Self {
            tid,
            held: false,
            call,
            registers: Registers::default(),
            moved: false.into(),
            signals: RefCell::default(),
        };
        ptrace(PTRACE_INTERRUPT, tid, 0, 0)?;
        Ok(Some(thread))
    }

    /// Wait for it to stop. False when it does not in time.
    fn arrive(&mut self, give_up: Instant) -> io::Result<bool> {
        loop {
            let mut status = 0;
            // SAFETY: `status` is writable.
            let answer =
                unsafe { libc::waitpid(self.tid, &raw mut status, libc::__WALL | libc::WNOHANG) };
            if answer < 0 {
                return Err(io::Error::last_os_error());
            }
            if answer == 0 {
                if Instant::now() >= give_up {
                    return Ok(false);
                }
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            if !libc::WIFSTOPPED(status) {
                return Err(io::Error::other("the process ended"));
            }
            if status >> 16 == PTRACE_EVENT_STOP {
                self.held = true;
                break;
            }
            // A signal came first, and is the app's to handle.
            ptrace(
                libc::PTRACE_CONT,
                self.tid,
                0,
                libc::WSTOPSIG(status) as usize,
            )?;
        }
        self.registers = self.read()?;
        self.back_to_sleep();
        Ok(true)
    }

    /// The kernel moved a restartable call back to its start. Have one that
    /// reports the stop as EINTR instead start over too, so the app never sees
    /// it.
    fn back_to_sleep(&mut self) {
        let registers = &mut self.registers;
        let interrupted = registers.x[0] as i64 == -i64::from(libc::EINTR);
        let Some(call) = self.call else {
            return;
        };
        if interrupted
            && registers.sp == call.stack
            && registers.pc == call.next
            && registers.x[8] == call.number as u64
        {
            registers.x[0] = call.first_argument;
            registers.pc -= 4;
            self.moved.set(true);
        }
    }

    /// Whether it may run a system call for someone else.
    fn can_work(&self) -> bool {
        let asleep = self.call.is_some_and(|call| {
            self.registers.sp == call.stack && self.registers.pc + 4 == call.next
        });
        asleep || self.keeps_vectors()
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
        self.moved.set(true);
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
            if unsafe { libc::waitpid(self.tid, &raw mut status, libc::__WALL) } == self.tid {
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
        // Only a stopped thread can be let go.
        if !self.held {
            match self.arrive(Instant::now() + LETTING_GO) {
                Ok(true) => {}
                Ok(false) => {
                    log::warn!("Thread {} neither stopped nor went on", self.tid);
                    return;
                }
                Err(_) => return,
            }
        }
        // These fail only when the thread is gone.
        if self.moved.get() {
            let _ = set(self.tid, NT_PRSTATUS, &self.registers);
            let _ = set(self.tid, NT_ARM_SYSTEM_CALL, &-1i32);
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
        iov_base: std::ptr::from_ref::<T>(value).cast_mut().cast(),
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
