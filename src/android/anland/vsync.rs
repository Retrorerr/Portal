//! The display's clock: Android's Choreographer (dlopen'd, no NDK
//! dependency), or a timer where it is missing or drives another display.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, OnceLock,
};

use super::sys::{make_eventfd, now_ns};

type FrameCallback64 = unsafe extern "C" fn(frame_time_nanos: i64, data: *mut libc::c_void);
type VsyncCallback =
    unsafe extern "C" fn(callback_data: *const libc::c_void, data: *mut libc::c_void);

/// `AChoreographer_postVsyncCallback` and the frame-timeline getters
/// (API 33). They add what the plain frame callback lacks: the time by which
/// `SurfaceFlinger` must have a frame to show it at the next vsync.
#[derive(Clone, Copy)]
struct VsyncDataApi {
    post_vsync_callback: unsafe extern "C" fn(*mut libc::c_void, VsyncCallback, *mut libc::c_void),
    frame_time: unsafe extern "C" fn(*const libc::c_void) -> i64,
    preferred_index: unsafe extern "C" fn(*const libc::c_void) -> usize,
    deadline: unsafe extern "C" fn(*const libc::c_void, usize) -> i64,
    expected_present: Option<unsafe extern "C" fn(*const libc::c_void, usize) -> i64>,
}

#[derive(Clone, Copy)]
struct ChoreoApi {
    _lib: *mut libc::c_void,
    looper_prepare: unsafe extern "C" fn(i32) -> *mut libc::c_void,
    looper_poll_once: unsafe extern "C" fn(i32, *mut i32, *mut i32, *mut *mut libc::c_void) -> i32,
    looper_release: unsafe extern "C" fn(*mut libc::c_void),
    looper_wake: unsafe extern "C" fn(*mut libc::c_void),
    get_instance: unsafe extern "C" fn() -> *mut libc::c_void,
    post_frame_callback64:
        unsafe extern "C" fn(*mut libc::c_void, FrameCallback64, *mut libc::c_void),
    vsync_data: Option<VsyncDataApi>,
}

// SAFETY: function pointers loaded once, then only called.
unsafe impl Send for ChoreoApi {}
unsafe impl Sync for ChoreoApi {}

fn load_choreo() -> Option<ChoreoApi> {
    // NUL-terminated symbol names as byte strings (no c-string concat needed).
    unsafe fn sym(lib: *mut libc::c_void, name: &[u8]) -> Option<*mut libc::c_void> {
        let p = unsafe { libc::dlsym(lib, name.as_ptr().cast::<libc::c_char>()) };
        if p.is_null() {
            None
        } else {
            Some(p)
        }
    }
    unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        macro_rules! load {
            ($name:expr, $ty:ty) => {
                match sym(lib, $name) {
                    Some(p) => std::mem::transmute::<*mut libc::c_void, $ty>(p),
                    None => {
                        libc::dlclose(lib);
                        return None;
                    }
                }
            };
        }
        let vsync_data = (|| {
            Some(VsyncDataApi {
                post_vsync_callback: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*mut libc::c_void, VsyncCallback, *mut libc::c_void),
                >(sym(
                    lib,
                    b"AChoreographer_postVsyncCallback\0",
                )?),
                frame_time: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*const libc::c_void) -> i64,
                >(sym(
                    lib,
                    b"AChoreographerFrameCallbackData_getFrameTimeNanos\0",
                )?),
                preferred_index: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*const libc::c_void) -> usize,
                >(sym(
                    lib,
                    b"AChoreographerFrameCallbackData_getPreferredFrameTimelineIndex\0",
                )?),
                deadline: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*const libc::c_void, usize) -> i64,
                >(sym(
                    lib,
                    b"AChoreographerFrameCallbackData_getFrameTimelineDeadlineNanos\0",
                )?),
                expected_present: sym(
                    lib,
                    b"AChoreographerFrameCallbackData_getFrameTimelineExpectedPresentationTimeNanos\0",
                )
                .map(|p| {
                    std::mem::transmute::<
                        *mut libc::c_void,
                        unsafe extern "C" fn(*const libc::c_void, usize) -> i64,
                    >(p)
                }),
            })
        })();
        Some(ChoreoApi {
            _lib: lib,
            looper_prepare: load!(
                b"ALooper_prepare\0",
                unsafe extern "C" fn(i32) -> *mut libc::c_void
            ),
            looper_poll_once: load!(
                b"ALooper_pollOnce\0",
                unsafe extern "C" fn(i32, *mut i32, *mut i32, *mut *mut libc::c_void) -> i32
            ),
            looper_release: load!(
                b"ALooper_release\0",
                unsafe extern "C" fn(*mut libc::c_void)
            ),
            looper_wake: load!(b"ALooper_wake\0", unsafe extern "C" fn(*mut libc::c_void)),
            get_instance: load!(
                b"AChoreographer_getInstance\0",
                unsafe extern "C" fn() -> *mut libc::c_void
            ),
            post_frame_callback64: load!(
                b"AChoreographer_postFrameCallback64\0",
                unsafe extern "C" fn(*mut libc::c_void, FrameCallback64, *mut libc::c_void)
            ),
            vsync_data,
        })
    }
}

static CHOREO: OnceLock<Option<ChoreoApi>> = OnceLock::new();

fn choreo_api() -> Option<&'static ChoreoApi> {
    CHOREO.get_or_init(load_choreo).as_ref()
}

/// Choreographer frame trampoline: runs on the pump thread's looper, writes
/// one tick per display vsync. `data` is the heap holder for the tick fd,
/// alive exactly while the pump thread runs (reclaimed on thread exit).
/// Callback context: heap holder owned by the pump thread. The trampoline
/// runs on the pump thread's looper, so bumping `count` needs no sync.
struct TickHolder {
    tick_fd: libc::c_int,
    count: u64,
    pending: bool,
    armed: Arc<AtomicBool>,
    vsync_ns: Arc<AtomicU64>,
    deadline_ns: Arc<AtomicU64>,
    expected_present_ns: Arc<AtomicU64>,
    observed_period_ns: Arc<AtomicU64>,
    prev_vsync_ns: u64,
    prev_dt_ns: u64,
    vsync_data: Option<VsyncDataApi>,
}

/// Vsync callback with frame timelines: records the latch deadline and expected
/// presentation time, then ticks like the plain frame callback.
unsafe extern "C" fn vsync_trampoline(callback_data: *const libc::c_void, data: *mut libc::c_void) {
    if data.is_null() || callback_data.is_null() {
        return;
    }
    let holder = unsafe { &mut *data.cast::<TickHolder>() };
    let Some(api) = holder.vsync_data else {
        return;
    };
    let (when_ns, deadline_ns, expected_present_ns) = unsafe {
        let index = (api.preferred_index)(callback_data);
        (
            (api.frame_time)(callback_data),
            (api.deadline)(callback_data, index),
            api.expected_present.map_or(0, |f| f(callback_data, index)),
        )
    };
    holder
        .deadline_ns
        .store(deadline_ns.max(0) as u64, Ordering::Release);
    holder
        .expected_present_ns
        .store(expected_present_ns.max(0) as u64, Ordering::Release);
    unsafe { frame_trampoline(when_ns, data) };
}

unsafe extern "C" fn frame_trampoline(when_ns: i64, data: *mut libc::c_void) {
    if data.is_null() {
        return;
    }
    let holder = unsafe { &mut *data.cast::<TickHolder>() };
    holder.pending = false;
    if !holder.armed.load(Ordering::Acquire) {
        holder.prev_vsync_ns = 0;
        holder.prev_dt_ns = 0;
        return;
    }
    holder.count += 1;
    let vsync = when_ns.max(0) as u64;
    if vsync != 0 {
        if holder.prev_vsync_ns != 0 && vsync > holder.prev_vsync_ns {
            let dt = vsync - holder.prev_vsync_ns;
            // Plausible display refresh period: 20 Hz (50 ms) to 250 Hz (4 ms).
            if (4_000_000..=50_000_000).contains(&dt) {
                if holder.prev_dt_ns != 0
                    && dt.abs_diff(holder.prev_dt_ns).saturating_mul(8) <= dt.max(holder.prev_dt_ns)
                {
                    holder
                        .observed_period_ns
                        .store(u64::midpoint(dt, holder.prev_dt_ns), Ordering::Release);
                }
                holder.prev_dt_ns = dt;
            } else {
                holder.prev_dt_ns = 0;
            }
        }
        holder.prev_vsync_ns = vsync;
    }
    holder.vsync_ns.store(vsync, Ordering::Release);
    let one: u64 = 1;
    unsafe {
        libc::write(holder.tick_fd, (&raw const one).cast::<libc::c_void>(), 8);
    }
}

fn pump_thread_choreo(
    api: ChoreoApi,
    tick_fd: libc::c_int,
    running: Arc<AtomicBool>,
    gate: VsyncGate,
) {
    #[cfg(target_os = "android")]
    crate::android::utils::frame_pacing::prioritize_current_render_thread();
    unsafe {
        let looper = (api.looper_prepare)(1); // ALOOPER_PREPARE_ALLOW_NON_CALLBACKS
        if looper.is_null() {
            log::warn!("anland.vsync looper_prepare failed; timer fallback");
            pump_thread_timer(tick_fd, running, 16_666_666, gate.vsync_ns);
            return;
        }
        *gate.looper.lock().unwrap() = looper as usize;
        let choreo = (api.get_instance)();
        if choreo.is_null() {
            *gate.looper.lock().unwrap() = 0;
            log::warn!("anland.vsync choreographer instance null; timer fallback");
            (api.looper_release)(looper);
            pump_thread_timer(tick_fd, running, 16_666_666, gate.vsync_ns);
            return;
        }
        // Holder owned by this thread; the callback only ever runs here.
        let holder = Box::new(TickHolder {
            tick_fd,
            count: 0,
            pending: false,
            armed: gate.armed.clone(),
            vsync_ns: gate.vsync_ns.clone(),
            deadline_ns: gate.deadline_ns.clone(),
            expected_present_ns: gate.expected_present_ns.clone(),
            observed_period_ns: gate.observed_period_ns.clone(),
            prev_vsync_ns: 0,
            prev_dt_ns: 0,
            vsync_data: api.vsync_data,
        });
        let holder_ptr = Box::into_raw(holder).cast::<libc::c_void>();
        let mut last_count: u64 = 0;
        let mut logged_callbacks = true;
        let mut last_log_ns = now_ns();
        while running.load(Ordering::Acquire) {
            // Disarmed (nothing to present): no callback, so the display's
            // vsync stops waking this thread and the render loop. Arming
            // wakes the looper, and the next vsync ticks again.
            // ALooper may return for a wake, another fd, or a timeout before
            // the callback fires. Posting again in that case accumulates
            // callbacks, eventually writing multiple ticks on every vsync.
            let holder = &mut *holder_ptr.cast::<TickHolder>();
            if gate.armed.load(Ordering::Acquire) && !holder.pending {
                holder.pending = true;
                match api.vsync_data {
                    Some(vsync) => {
                        (vsync.post_vsync_callback)(choreo, vsync_trampoline, holder_ptr);
                    }
                    None => (api.post_frame_callback64)(choreo, frame_trampoline, holder_ptr),
                }
            }
            // Returns on callback dispatch or wake, or after 250ms so stop()
            // stays bounded.
            let r = (api.looper_poll_once)(
                250,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            // ALOOPER_POLL_WAKE=-1, CALLBACK=-2, TIMEOUT=-3, ERROR=-4.
            let now = now_ns();
            if now.wrapping_sub(last_log_ns) >= 5_000_000_000 {
                let total = (*holder_ptr.cast::<TickHolder>()).count;
                let callbacks = total.wrapping_sub(last_count);
                // An idle desktop logs that once, not every five seconds.
                if callbacks != 0 || logged_callbacks {
                    log::info!("anland.vsync alive callbacks_5s={callbacks} poll_last={r}");
                }
                logged_callbacks = callbacks != 0;
                last_count = total;
                last_log_ns = now;
            }
        }
        // A callback posted but never dispatched (stop raced it) simply never
        // fires: the looper is no longer pumped after this thread exits.
        // Serialize with set_armed: no thread may wake this looper after
        // its last reference is released.
        *gate.looper.lock().unwrap() = 0;
        let _ = Box::from_raw(holder_ptr.cast::<TickHolder>());
        (api.looper_release)(looper);
    }
}

fn pump_thread_timer(
    tick_fd: libc::c_int,
    running: Arc<AtomicBool>,
    period_ns: u64,
    vsync_ns: Arc<AtomicU64>,
) {
    // Absolute CLOCK_MONOTONIC deadlines: one tick per period with no drift
    // (the old 50ms sleep step only ever ticked at 20 Hz).
    let mut ticks: u64 = 0;
    let mut last_log_ns = now_ns();
    let mut deadline_ns = now_ns();
    while running.load(Ordering::Acquire) {
        deadline_ns = deadline_ns.wrapping_add(period_ns);
        let now = now_ns();
        if deadline_ns < now {
            // Fell behind (freezer, suspend): resync instead of bursting.
            deadline_ns = now.wrapping_add(period_ns);
        }
        let ts = libc::timespec {
            tv_sec: (deadline_ns / 1_000_000_000) as libc::time_t,
            tv_nsec: (deadline_ns % 1_000_000_000) as libc::c_long,
        };
        unsafe {
            libc::clock_nanosleep(
                libc::CLOCK_MONOTONIC,
                libc::TIMER_ABSTIME,
                &raw const ts,
                std::ptr::null_mut(),
            );
        }
        ticks += 1;
        vsync_ns.store(deadline_ns, Ordering::Release);
        let one: u64 = 1;
        unsafe {
            libc::write(tick_fd, (&raw const one).cast::<libc::c_void>(), 8);
        }
        let now = now_ns();
        if now.wrapping_sub(last_log_ns) >= 5_000_000_000 {
            log::info!("anland.vsync alive ticks_5s={ticks} mode=timer");
            ticks = 0;
            last_log_ns = now;
        }
    }
}

/// External surfaces have their own cadence. A kernel timer can wake the
/// render loop directly, without a second thread or handset-frame deadlines.
struct DisplayTimer {
    fd: Arc<OwnedFd>,
    period_ns: AtomicU64,
}

impl DisplayTimer {
    fn arm(&self, armed: bool) -> io::Result<()> {
        let ns = if armed {
            self.period_ns.load(Ordering::Relaxed)
        } else {
            0
        };
        let period = libc::timespec {
            tv_sec: (ns / 1_000_000_000) as libc::time_t,
            tv_nsec: (ns % 1_000_000_000) as libc::c_long,
        };
        let spec = libc::itimerspec {
            it_interval: period,
            it_value: period,
        };
        let result = unsafe {
            libc::timerfd_settime(
                self.fd.as_raw_fd(),
                0,
                &raw const spec,
                std::ptr::null_mut(),
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// Arms and disarms a [`VsyncPump`]'s display ticks from another thread.
#[derive(Clone)]
pub struct VsyncGate {
    armed: Arc<AtomicBool>,
    /// The Choreographer pump's `ALooper` (0 before it exists).
    looper: Arc<Mutex<usize>>,
    timer: Option<Arc<DisplayTimer>>,
    /// `CLOCK_MONOTONIC` time of the latest tick's vsync (0 before the first).
    vsync_ns: Arc<AtomicU64>,
    /// A time at which `SurfaceFlinger` latches frames, from the latest tick
    /// (0 when the platform does not report frame timelines).
    deadline_ns: Arc<AtomicU64>,
    /// Expected display presentation time for the latest tick's preferred
    /// frame timeline (0 when unavailable).
    expected_present_ns: Arc<AtomicU64>,
    /// Live vsync spacing observed from consecutive Choreographer ticks (0
    /// while disarmed or before two consistent ticks arrive).
    observed_period_ns: Arc<AtomicU64>,
}

impl VsyncGate {
    fn new() -> Self {
        Self {
            armed: Arc::new(AtomicBool::new(true)),
            looper: Arc::new(Mutex::new(0)),
            timer: None,
            vsync_ns: Arc::new(AtomicU64::new(0)),
            deadline_ns: Arc::new(AtomicU64::new(0)),
            expected_present_ns: Arc::new(AtomicU64::new(0)),
            observed_period_ns: Arc::new(AtomicU64::new(0)),
        }
    }

    /// One of `SurfaceFlinger`'s latch times: a frame queued, with its fence
    /// signalled, by this time or a whole number of display periods from it
    /// is shown at the following vsync. 0 when unknown.
    pub fn deadline_ns(&self) -> u64 {
        self.deadline_ns.load(Ordering::Acquire)
    }

    /// Expected display presentation time for the preferred Choreographer
    /// timeline (0 when unavailable).
    pub fn expected_present_ns(&self) -> u64 {
        self.expected_present_ns.load(Ordering::Acquire)
    }

    /// Live display vsync period observed from Choreographer, or `fallback_ns`
    /// when not yet established (or on external display timers).
    pub fn live_period_ns(&self, fallback_ns: u64) -> u64 {
        let observed = self.observed_period_ns.load(Ordering::Acquire);
        if observed != 0 {
            observed
        } else {
            fallback_ns
        }
    }

    /// The vsync of the latest tick (Choreographer frame time).
    pub fn vsync_ns(&self) -> u64 {
        self.vsync_ns.load(Ordering::Acquire)
    }

    /// Request display ticks (`true`), or let the pump sleep until re-armed.
    pub fn set_armed(&self, armed: bool) {
        if self.armed.swap(armed, Ordering::AcqRel) == armed {
            return;
        }
        if let Some(timer) = &self.timer {
            if let Err(error) = timer.arm(armed) {
                log::warn!("anland.vsync could not change display timer state: {error}");
            }
            return;
        }
        if !armed {
            self.observed_period_ns.store(0, Ordering::Release);
            return;
        }
        let looper = self.looper.lock().unwrap();
        if *looper != 0 {
            if let Some(api) = choreo_api() {
                // Thread-safe; the looper lives until the pump clears it.
                unsafe { (api.looper_wake)(*looper as *mut libc::c_void) };
            }
        }
    }

    pub fn set_refresh_millihz(&self, refresh_mhz: u32) {
        if let Some(timer) = &self.timer {
            let period = refresh_period_ns(refresh_mhz);
            if timer.period_ns.swap(period, Ordering::Relaxed) != period
                && self.armed.load(Ordering::Acquire)
            {
                if let Err(error) = timer.arm(true) {
                    log::warn!("anland.vsync could not retime display timer: {error}");
                }
            }
        }
    }
}

fn refresh_period_ns(refresh_mhz: u32) -> u64 {
    1_000_000_000_000
        / u64::from(if refresh_mhz == 0 {
            60_000
        } else {
            refresh_mhz
        })
}

/// Display ticks polled by the render loop alongside its damage and input
/// wakeups. The built-in display uses Choreographer's real frame timelines.
/// External displays use their own mode cadence and `BufferQueue` fences.
pub struct VsyncPump {
    tick: Arc<OwnedFd>,
    gate: VsyncGate,
    running: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    mode: &'static str,
    period_ns: u64,
}

impl VsyncPump {
    pub fn start(refresh_mhz: u32, external: bool) -> io::Result<Self> {
        let period_ns = refresh_period_ns(refresh_mhz);
        if external {
            match Self::start_display_timer(period_ns) {
                Ok(pump) => return Ok(pump),
                Err(error) => log::warn!("anland.vsync display timer unavailable: {error}"),
            }
        }
        let tick = Arc::new(make_eventfd()?);
        let running = Arc::new(AtomicBool::new(true));
        let gate = VsyncGate::new();
        let tick_fd = tick.as_raw_fd();
        let (mode, handle) = if let Some(api) = choreo_api() {
            let api = *api;
            let running = running.clone();
            let gate = gate.clone();
            let h = std::thread::Builder::new()
                .name("anland-vsync".into())
                .spawn(move || pump_thread_choreo(api, tick_fd, running, gate))
                .map_err(|e| io::Error::other(e.to_string()))?;
            ("choreographer", h)
        } else {
            let running = running.clone();
            let vsync_ns = gate.vsync_ns.clone();
            let h = std::thread::Builder::new()
                .name("anland-vsync-timer".into())
                .spawn(move || pump_thread_timer(tick_fd, running, period_ns, vsync_ns))
                .map_err(|e| io::Error::other(e.to_string()))?;
            ("timer", h)
        };
        log::info!("anland.vsync mode={mode} period_ns={period_ns}");
        Ok(Self {
            tick,
            gate,
            running,
            handle: Some(handle),
            mode,
            period_ns,
        })
    }

    fn start_display_timer(period_ns: u64) -> io::Result<Self> {
        let fd = unsafe {
            libc::timerfd_create(
                libc::CLOCK_MONOTONIC,
                libc::TFD_CLOEXEC | libc::TFD_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: timerfd_create returned a fresh descriptor.
        let tick = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
        let timer = Arc::new(DisplayTimer {
            fd: tick.clone(),
            period_ns: AtomicU64::new(period_ns),
        });
        timer.arm(true)?;
        let gate = VsyncGate {
            timer: Some(timer),
            ..VsyncGate::new()
        };
        let mode = "external-display-timer";
        log::info!("anland.vsync mode={mode} period_ns={period_ns}");
        Ok(Self {
            tick,
            gate,
            running: Arc::new(AtomicBool::new(true)),
            handle: None,
            mode,
            period_ns,
        })
    }

    pub fn tick_fd(&self) -> &OwnedFd {
        &self.tick
    }

    pub fn gate(&self) -> VsyncGate {
        self.gate.clone()
    }

    pub fn mode(&self) -> &'static str {
        self.mode
    }

    pub fn period_ns(&self) -> u64 {
        self.period_ns
    }

    pub fn stop(mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(h) = self.handle.take() {
            // Bounded by construction (250ms looper poll / 50ms timer step).
            let _ = h.join();
        }
    }
}

/// Whether the render thread should wait for this vsync's input batch before
/// it selects. Allow one empty tick within a stream. At 120 Hz input on
/// a 144 Hz display, regularly receiving no batch is expected. Going early
/// on the next tick and waiting on the following one merges two positions
/// into one selection. The latch/GPU deadline still limits both waits.
pub fn awaiting_input_batch(last_flush_ns: u64, vsync_ns: u64, period_ns: u64) -> bool {
    vsync_ns != 0
        && last_flush_ns < vsync_ns
        && last_flush_ns != 0
        && last_flush_ns >= vsync_ns.saturating_sub(period_ns.saturating_mul(5) / 2)
}

/// Minimum spacing of damage-driven selects while nobody interacts, on a
/// panel refreshing every `period_ns`. Browsers playing video repaint on every
/// frame callback, so presenting every vsync of a 144 Hz panel runs them at
/// 144 fps for a 24 or 60 fps video. Skipping vsyncs only helps while the rate
/// left over still shows 60 fps evenly: on a multiple of 60 Hz the selects keep
/// a 60 Hz grid (every 2nd vsync at 120 Hz); any other rate presents every
/// vsync, since 72 fps at 144 Hz shows one frame of a 60 fps video twice in
/// every six.
pub fn idle_select_interval_ns(period_ns: u64) -> u64 {
    if period_ns == 0 {
        return 0;
    }
    let refresh_hz = 1e9 / period_ns as f64;
    let per_60 = (refresh_hz / 60.0).round();
    let vsyncs = if per_60 >= 2.0 && (refresh_hz - per_60 * 60.0).abs() < 1.0 {
        per_60 as u64
    } else {
        1
    };
    // Half a period of slack, so tick jitter never skips one more vsync.
    (vsyncs - 1) * period_ns + period_ns / 2
}

/// The vsync a frame selected at `now_ns` starts from: the latest one the
/// pump reported, or the next one once it is due within `due_ns`. A slot's
/// release fence can hold the render thread until the next hardware vsync,
/// which comes just before the pump's tick (and that vsync's input batch).
/// None when the latest report is too old to extrapolate from.
pub fn current_vsync(latest_ns: u64, now_ns: u64, period_ns: u64, due_ns: u64) -> Option<u64> {
    if latest_ns == 0
        || period_ns == 0
        || now_ns > latest_ns.saturating_add(period_ns.saturating_mul(2))
    {
        return None;
    }
    let next = latest_ns + period_ns;
    Some(if now_ns.saturating_add(due_ns) >= next {
        next
    } else {
        latest_ns
    })
}

#[cfg(test)]
mod tests {
    use super::super::sys::{eventfd_read, poll_readable};
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn idle_selects_keep_an_even_60_hz_grid_or_every_vsync() {
        // Every vsync passes when the interval is under one period.
        let selects_every = |hz: f64| {
            let period = (1e9 / hz) as u64;
            let interval = idle_select_interval_ns(period);
            (1..=8).find(|n| n * period >= interval).unwrap()
        };
        assert_eq!(selects_every(120.0), 2);
        assert_eq!(selects_every(119.88), 2);
        assert_eq!(selects_every(240.0), 4);
        assert_eq!(selects_every(180.0), 3);
        assert_eq!(selects_every(144.0), 1);
        assert_eq!(selects_every(165.0), 1);
        assert_eq!(selects_every(90.0), 1);
        assert_eq!(selects_every(60.0), 1);
        assert_eq!(selects_every(50.0), 1);
        assert_eq!(idle_select_interval_ns(0), 0);
    }

    #[test]
    fn external_clock_follows_the_mode_and_sleeps_without_damage() {
        let pump = VsyncPump::start(60_000, true).unwrap();
        assert_eq!(pump.mode(), "external-display-timer");
        let gate = pump.gate();
        let interval = || {
            let mut spec = unsafe { std::mem::zeroed::<libc::itimerspec>() };
            assert_eq!(
                unsafe { libc::timerfd_gettime(pump.tick_fd().as_raw_fd(), &raw mut spec) },
                0
            );
            spec.it_interval.tv_nsec
        };
        assert_eq!(interval(), 16_666_666);
        gate.set_armed(false);
        gate.set_refresh_millihz(120_000);
        assert_eq!(interval(), 0);
        assert!(!poll_readable(pump.tick_fd(), 0).unwrap());
        gate.set_armed(true);
        assert_eq!(interval(), 8_333_333);
        gate.set_refresh_millihz(59_940);
        assert_eq!(interval(), 16_683_350);
    }

    #[test]
    fn waits_only_for_the_input_batch_of_a_streaming_vsync() {
        let period = 8_333_333;
        let vsync = 1_000_000_000;
        // The previous vsync's batch arrived after it: wait for this one.
        assert!(awaiting_input_batch(
            vsync - period + 700_000,
            vsync,
            period
        ));
        // This vsync's batch is already with KWin.
        assert!(!awaiting_input_batch(vsync + 400_000, vsync, period));
        // Input stopped frames ago, or never came: never wait.
        assert!(!awaiting_input_batch(vsync - 3 * period, vsync, period));
        assert!(!awaiting_input_batch(0, vsync, period));
        // No vsync time yet.
        assert!(!awaiting_input_batch(5, 0, period));
    }

    #[test]
    fn a_frame_starts_from_the_vsync_that_is_due() {
        let period = 6_944_444;
        let due = 1_000_000;
        let vsync = 1_000_000_000;
        // Selected right after the tick: that vsync.
        assert_eq!(
            current_vsync(vsync, vsync + 300_000, period, due),
            Some(vsync)
        );
        // Held by a release fence until the next hardware vsync, before the
        // pump reported it: the next vsync, whose input batch is coming.
        assert_eq!(
            current_vsync(vsync, vsync + period - 150_000, period, due),
            Some(vsync + period)
        );
        // Ticks stopped long ago: no grid to extrapolate.
        assert_eq!(current_vsync(vsync, vsync + 3 * period, period, due), None);
        assert_eq!(current_vsync(0, vsync, period, due), None);
    }

    struct FakeLooper {
        pending: Vec<(FrameCallback64, usize)>,
        max_pending: usize,
        polls: usize,
        running: Arc<AtomicBool>,
        gate: VsyncGate,
    }

    thread_local! {
        static LOOPER: RefCell<Option<FakeLooper>> = const { RefCell::new(None) };
    }

    unsafe extern "C" fn prepare(_: i32) -> *mut libc::c_void {
        std::ptr::dangling_mut()
    }
    unsafe extern "C" fn instance() -> *mut libc::c_void {
        std::ptr::dangling_mut()
    }
    unsafe extern "C" fn noop(_: *mut libc::c_void) {}
    unsafe extern "C" fn post(_: *mut libc::c_void, cb: FrameCallback64, data: *mut libc::c_void) {
        LOOPER.with(|state| {
            let mut state = state.borrow_mut();
            let state = state.as_mut().unwrap();
            state.pending.push((cb, data as usize));
            state.max_pending = state.max_pending.max(state.pending.len());
        });
    }
    unsafe extern "C" fn poll(_: i32, _: *mut i32, _: *mut i32, _: *mut *mut libc::c_void) -> i32 {
        let callbacks = LOOPER.with(|state| {
            let mut state = state.borrow_mut();
            let state = state.as_mut().unwrap();
            state.polls += 1;
            // Disarm while a callback is in flight, then re-arm after it
            // fires. The disarmed callback must not leave a stale tick.
            if state.polls == 2 {
                state.gate.armed.store(false, Ordering::Release);
            }
            if state.polls == 4 {
                state.gate.armed.store(true, Ordering::Release);
            }
            if state.polls == 12 {
                state.running.store(false, Ordering::Release);
            }
            if state.polls.is_multiple_of(3) {
                std::mem::take(&mut state.pending)
            } else {
                Vec::new()
            }
        });
        for (cb, data) in callbacks {
            unsafe { cb(0, data as *mut libc::c_void) };
        }
        -1 // Wakes and unrelated fd callbacks are not display frames.
    }

    #[test]
    fn looper_wakes_do_not_duplicate_vsync_callbacks() {
        let tick = make_eventfd().unwrap();
        let running = Arc::new(AtomicBool::new(true));
        let gate = VsyncGate::new();
        LOOPER.with(|state| {
            *state.borrow_mut() = Some(FakeLooper {
                pending: Vec::new(),
                max_pending: 0,
                polls: 0,
                running: running.clone(),
                gate: gate.clone(),
            });
        });
        pump_thread_choreo(
            ChoreoApi {
                _lib: std::ptr::null_mut(),
                looper_prepare: prepare,
                looper_poll_once: poll,
                looper_release: noop,
                looper_wake: noop,
                get_instance: instance,
                post_frame_callback64: post,
                vsync_data: None,
            },
            tick.as_raw_fd(),
            running,
            gate.clone(),
        );
        let state = LOOPER.with(|state| state.borrow_mut().take().unwrap());
        assert_eq!(state.max_pending, 1, "only one callback may be outstanding");
        assert_eq!(
            eventfd_read(&tick).unwrap(),
            3,
            "no tick from the disarmed callback"
        );
        assert_eq!(
            *gate.looper.lock().unwrap(),
            0,
            "retired loopers cannot be woken"
        );
    }
}
