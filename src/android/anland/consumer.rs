//! Anland GPU consumer session (Android-only).
//!
//! Portal absorbs the reference consumer role (`display_consumer.c`) and the
//! daemon role ([`crate::anland::broker`]) in-process. Buffers are owned by
//! the `ANativeWindow` itself: the session dequeues window slots, hands their
//! dma-buf fds to the guest KWin (`BUFS_READY`), then per frame
//! dequeue → select → fence → `queueBuffer`, handing KWin's render fence to
//! SurfaceFlinger GPU-side. No `wl_shm`, no `glReadPixels`, no `glFinish`.
//!
//! Design mirror: `lfdevs/anland-termux` `native_consumer.c`
//! (see `third_party/anland/ATTRIBUTION.md`).

use std::ffi::c_void;
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::anw::{self, ANativeWindowBuffer, AnwApi};
use super::broker::{Broker, Deposit};
use super::protocol::*;
use super::sys;
use crate::core::surface_geometry;

const FENCE_WAIT_MS: i32 = 5000;
/// How long one input event may wait for a compositor whose buffer is full,
/// before the connection counts as stalled and is replaced.
const INPUT_SEND_TIMEOUT: Duration = Duration::from_millis(250);
/// Cold-start patience, software-fallback sessions ONLY (see
/// `Inner::software_gl`): llvmpipe plus cold shader-cache compilation can
/// need minutes before anything is queued. The production GPU path keeps
/// the tight 5s detector unconditionally: a presenting session that stalls
/// is genuinely wedged within seconds, and a cold GPU boot that cannot
/// produce a frame in seconds is broken, not slow.
const COLD_FIRST_FRAME_WAIT_MS: i64 = 150_000;
/// Acquire-fence wait: blocking, generous. The dequeue only returns slots
/// SurfaceFlinger considers free, and the fence is near-always signaled
/// already; the wait sleeps in the fence ioctl on this dedicated thread
/// (no CPU spin). A short quantum + queue-back was tried and REVERTED: it
/// presents stale buffers early, collapsing the SF/KWin phase separation —
/// KWin then renders into scanout-active dma-bufs (SKIP_IMPLICIT_SYNC_WAIT
/// disables the implicit guard), hanging KGSL so later fences never signal
/// and every subsequent acquire pends forever. Invariant restored: every
/// buffer handed to `queueBuffer` was just rendered by KWin into a properly
/// released slot. On (near-impossible) timeout the buffer is CANCELLED back
/// to the free pool, never presented.
const ACQUIRE_WAIT_MS: i32 = 1000;

// Demand-driven presentation budgets (see render_loop).
/// Full-rate window after any forwarded input event (touch/pointer/key).
const INPUT_BURST_MS: u64 = 1500;
/// Once the accelerated producer signals damage, keep three 50 Hz
/// opportunities for the last input. Later animation runs on its hints.
const HINTED_INPUT_MS: u64 = 60;
/// Full-rate tail after client-CPU activity (video/animation without touch).
const SELF_SUSTAIN_MS: u64 = 2000;
/// Full-rate window after producer connect and session start (window mapping,
/// startup animation).
const CONNECT_BURST_MS: u64 = 3000;
const START_BURST_MS: u64 = 5000;
/// Idle ceiling: at most one select per second (clock minute-updates land
/// within a second — fine for a clock; cursor blink resumes on input).
const HEARTBEAT_NS: u64 = 1_000_000_000;
/// Presentation demand granted per KWin damage hint. Continuous animations
/// re-hint every frame (each presented frame releases the client's next
/// frame callback), so this only needs to bridge one frame at the slowest
/// panel rate (50 Hz). A hint after the burst lapsed wakes the loop at once
/// (see `damage_listener`), and a hint stays pending past its burst until a
/// frame serves it, so a late frame costs no heartbeat. KWin's
/// catch-up repaints of the other window buffers need no extra selects: they
/// render with the next one. 40 ms bursts presented ~6 identical frames at
/// 144 Hz for every isolated hint (clock, tray widgets).
const DAMAGE_BURST_NS: u64 = 20_000_000;
/// Rendered frames closer together than this belong to one animation.
/// 24 fps video (41.67 ms) with one vsync of jitter at 120 Hz lands on
/// 50.0 ms (6 vsyncs), and a QML Loader frame on first drawer open can take
/// 60-80 ms; 90 ms keeps both in their streak while staying well below
/// cursor blink (500 ms) and idle heartbeats (1000 ms).
const FRAME_STREAK_GAP_NS: u64 = 90_000_000;
/// Rendered frames for this long count as an animation, which keeps the
/// high-refresh display mode while the user interacts. 35 ms (3-5 frames)
/// locks in peak refresh immediately at the start of short 350-500 ms spring
/// curves instead of dropping back to 60 Hz mid-animation. Damage hints are no
/// evidence: a page that only asks for frame callbacks hints every frame
/// while KWin renders nothing.
const FRAME_STREAK_HIGH_REFRESH_NS: u64 = 35_000_000;
/// Extra peak-refresh grace granted on explicit user input (on top of
/// `HIGH_REFRESH_HOLD_NS`), totalling 500 ms: covers a full tap-triggered
/// spring animation even across a cold QML load while still releasing well
/// before OxygenOS's ~800 ms idle-drop decision.
const INPUT_HIGH_REFRESH_LEAD_NS: u64 = 200_000_000;
/// How long the window keeps its high-refresh display-mode request after
/// demand lapses (see `display_mode_request`), counted from the latest input
/// or rendered frame of an interactive animation. OxygenOS decides once,
/// about 0.8 s after the last touch or frame, whether the panel may drop to
/// its idle rate, and does not look again when the request goes later: a
/// request held past that kept the panel at its peak rate on an idle desktop
/// until the next touch. A touch raises the rate again at once.
const HIGH_REFRESH_HOLD_NS: u64 = 300_000_000;
/// Rendered frames for this long without a break are content playing by
/// itself (video, an animation, a page's own motion), which asks for the
/// content display mode: an even cadence for 24/30/60 fps (see
/// `display_mode_request::Refresh::Content`). The idle 50-60 Hz panel dropped
/// or doubled frames of a 60 fps stream.
const FRAME_STREAK_CONTENT_NS: u64 = 400_000_000;
/// How long the content mode outlasts the latest frame of such a streak:
/// a stream that stalls for a moment keeps its rate.
const CONTENT_REFRESH_HOLD_NS: u64 = 500_000_000;
/// How long after the user's last touch, pointer, key, text or gamepad input
/// presentation stays interactive (full panel rate for damage, and sustained
/// damage may request the high-refresh mode). Outlasts `INPUT_BURST_MS` so
/// kinetic scrolling and fling tails keep the full rate.
const INTERACTIVE_HOLD_NS: u64 = 3_000_000_000;

/// Latest gamepad input (monotonic ns) and whether any pad is held off
/// neutral. Pads reach the guest through their own evdev ptys, not through
/// the session, so `gamepad` reports them here.
static PAD_INPUT_NS: AtomicU64 = AtomicU64::new(0);
static PAD_ENGAGED: AtomicBool = AtomicBool::new(false);
/// Cumulative non-overlapping GPU render time (ns) observed via KGSL sync
/// fences. Read by `guest_procfs` to publish `/sys/class/drm/card0/device/gpu_busy_percent`.
static GPU_BUSY_TOTAL_NS: AtomicU64 = AtomicU64::new(0);

/// Cumulative non-overlapping GPU busy duration in nanoseconds.
pub fn gpu_busy_total_ns() -> u64 {
    GPU_BUSY_TOTAL_NS.load(Ordering::Relaxed)
}
/// KWin damage hints are arriving from the running KWin. While they are, they
/// carry every visible change and the CPU sampler stays out of presentation
/// demand. Surface suspends and rebinds leave it set: the same KWin stays, and
/// its resume repaint sends no hint. Losing the producer ends it (see
/// `enter_fallback` and `note_desktop_session_ended`). Static because the
/// guest session can end with no surface and no one holding this session.
static DAMAGE_LIVE: AtomicBool = AtomicBool::new(false);
/// Latched when UBWC allocation or producer import fails on this device, so
/// subsequent surface configures/rebinds stay on the linear fallback.
static UBWC_FALLBACK_LINEAR: AtomicBool = AtomicBool::new(false);

fn want_ubwc(software_gl: bool) -> bool {
    if software_gl || UBWC_FALLBACK_LINEAR.load(Ordering::Acquire) {
        return false;
    }
    match tuning_value("ubwc") {
        Some(choice) => choice != 0,
        None => session_ubwc_driver().is_some_and(|driver| {
            std::fs::read_to_string(ubwc_refused_path()).map_or(true, |refused| refused != driver)
        }),
    }
}

/// The driver this workspace's compositor loads, if it can draw into UBWC
/// buffers. One that cannot refuses them, which costs a start 3 s of skipped
/// frames, so it is never asked.
fn session_ubwc_driver() -> Option<String> {
    use crate::core::mesa_layer::{compressed_buffer_driver, LAYER_LIB_REL};
    let files = std::path::Path::new(crate::core::config::APP_FILES_ROOT);
    if crate::core::config::active_distro().uses_host_mesa_layer() {
        return compressed_buffer_driver(&files.join("mesa-kgsl-layer").join(LAYER_LIB_REL));
    }
    let rootfs = crate::core::config::rootfs();
    // Omarchy keeps Portal's driver beside its own.
    let beside = rootfs.join("usr/local/lib/portal/gpu/current/usr/lib");
    let lib = if beside.is_dir() {
        beside
    } else {
        rootfs.join("usr/lib")
    };
    compressed_buffer_driver(&lib)
}

/// Names the driver that refused UBWC buffers here, so only the first start
/// with it pays for finding out. A new driver is asked again.
fn ubwc_refused_path() -> std::path::PathBuf {
    std::path::Path::new(crate::core::config::APP_FILES_ROOT).join("ubwc-refused")
}

fn remember_ubwc_refusal() {
    if let Some(driver) = session_ubwc_driver() {
        if let Err(error) = std::fs::write(ubwc_refused_path(), driver) {
            log::warn!("anland.ubwc cannot remember the refusal: {error}");
        }
    }
}

/// `GRALLOC_USAGE_SW_READ_OFTEN | SW_WRITE_OFTEN`: the usage the CPU connect
/// ritual (`ANativeWindow_lock`) leaves on the window, which linear buffers
/// have always been allocated with.
const USAGE_CPU_RITUAL: u64 = 0x33;

/// Set once UBWC usage was put on a window in this process, so a linear
/// window afterwards gets its original usage back.
static UBWC_EVER_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Request UBWC allocation for the window's buffers. Returns whether the
/// platform accepted the usage. A linear window keeps the usage it has unless
/// UBWC was requested before, which is undone.
fn request_buffer_usage(anw: &AnwApi, window: *mut c_void, use_ubwc: bool, what: &str) -> bool {
    if !use_ubwc {
        if UBWC_EVER_REQUESTED.load(Ordering::Acquire) {
            let usage_res = unsafe { anw.set_usage(window, USAGE_CPU_RITUAL) };
            log::info!(
                "anland.usage {what} linear usage=0x{USAGE_CPU_RITUAL:x} result={usage_res:?}"
            );
        }
        return false;
    }
    UBWC_EVER_REQUESTED.store(true, Ordering::Release);
    let usage_res = unsafe { anw.set_usage(window, anw::USAGE_GPU_UBWC) };
    let requested = matches!(usage_res, Some(0));
    log::info!(
        "anland.usage {what} requested_ubwc={requested} usage=0x{:x} result={usage_res:?}",
        anw::USAGE_GPU_UBWC
    );
    requested
}

/// The guest session is gone, with its KWin, possibly while the surface was
/// suspended and no connection could notice.
pub fn note_desktop_session_ended() {
    DAMAGE_LIVE.store(false, Ordering::Release);
}

/// A gamepad event reached the guest; `engaged` = a pad is still held.
pub fn note_gamepad_input(engaged: bool) {
    PAD_INPUT_NS.store(sys::now_ns(), Ordering::Release);
    PAD_ENGAGED.store(engaged, Ordering::Release);
}

/// The user is driving the desktop: recent input, or a key, button or pad
/// held down (a held throttle sends no events).
fn interactive(inner: &Inner, now: u64) -> bool {
    let last = inner
        .user_input_ns
        .load(Ordering::Acquire)
        .max(PAD_INPUT_NS.load(Ordering::Acquire));
    (last != 0 && now.saturating_sub(last) < INTERACTIVE_HOLD_NS)
        || PAD_ENGAGED.load(Ordering::Acquire)
        || !inner.held_inputs.lock().unwrap().is_empty()
}
/// Longest wait after a vsync for that vsync's input batch before selecting
/// (see `wait_for_input_batch`). Android dispatches batched input right after
/// the vsync; the cap keeps a frame well ahead of SurfaceFlinger's latch when
/// no batch comes (a finger at rest). `input_wait_us` in anland-tuning
/// overrides it.
const INPUT_BATCH_WAIT_NS: u64 = 1_500_000;
/// How close a vsync has to be for a frame to start from it (see
/// `sys::current_vsync`): the hardware vsync that releases a slot comes about
/// 0.15 ms before the pump's tick on the OnePlus Pad 3.
const VSYNC_DUE_NS: u64 = 1_000_000;
/// One input event on the data channel: `DataMsg` header plus `InputEvent`.
const INPUT_WIRE_LEN: usize = 8 + 20;

thread_local! {
    /// Android sample time of the input this thread is forwarding, 0 if none
    /// (see [`AnlandSession::stamp_input`]).
    static INPUT_TIME_NS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Restores the previous input time stamp when dropped.
pub struct InputStamp(u64);

impl Drop for InputStamp {
    fn drop(&mut self) {
        INPUT_TIME_NS.with(|time| time.set(self.0));
    }
}

fn encode_input(wire: &mut [u8], ev: &InputEvent) {
    wire[0..4].copy_from_slice(&DATA_MSG_INPUT_EVENT.to_ne_bytes());
    wire[4..8].copy_from_slice(&20u32.to_ne_bytes());
    wire[8..12].copy_from_slice(&ev.ev_type.to_ne_bytes());
    wire[12..28].copy_from_slice(&ev.payload);
}

/// Instrumentation window for the `anland.fps` line.
const FPS_WINDOW_NS: u64 = 2_000_000_000;

/// Producer slots from which the render loop never waits for a buffer (see
/// `window_buffer_count`).
const FREE_RUNNING_SLOTS: usize = 4;

/// BufferQueue size for the presentation window: SurfaceFlinger's
/// `min_undequeued` slots, the held stop-time spare, and the producer slots.
///
/// With three producer slots SurfaceFlinger holds two (on screen and next)
/// and the third is the one it released at the latest vsync: every frame
/// starts with a wait for that release, and 3-6% of frames at 120 Hz slipped
/// a vsync (~7% at 144 Hz). A fourth slot is always free when a frame starts
/// (0 of 125 slipped). It also lets SurfaceFlinger hold a frame more than it
/// shows, which is a frame of latency; the render loop detects and drains
/// that (see `sys::backlogged`). Costs one more buffer (~32 MB at 3392x2400).
fn window_buffer_count(min_undequeued: i32, external_display: bool) -> usize {
    // The monitor is paced independently of handset vsync. Leave room for
    // the current render and the stop-time spare above Android's minimum.
    // Another slot lets a full refresh of already-rendered content queue up.
    let default_slack = if external_display { 2 } else { 3 };
    let slack = tuning_value("slack")
        .map(|v| v as i32)
        .unwrap_or(default_slack);
    (min_undequeued + slack).clamp(3, MAX_BUFS as i32) as usize
}

/// Optional presentation overrides for on-device tuning, read from
/// `<files>/anland-tuning` (`key=value` lines) when a surface is configured.
/// Absent file or key: the built-in policy applies.
pub(crate) fn tuning_value(key: &str) -> Option<i64> {
    parse_tuning(&read_tuning(), key)
}

fn read_tuning() -> String {
    let path = std::path::Path::new(crate::core::config::APP_FILES_ROOT).join("anland-tuning");
    std::fs::read_to_string(path).unwrap_or_default()
}

fn parse_tuning(text: &str, key: &str) -> Option<i64> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().parse().ok()).flatten()
    })
}

struct Spare {
    anb: *mut ANativeWindowBuffer,
    fence: Option<OwnedFd>,
}

/// One collected window slot handed to the producer.
struct SlotInfo {
    anb: *mut ANativeWindowBuffer,
    fd: OwnedFd,
    info: BufInfo,
}

// SAFETY: slots are only touched by the render thread while their surface
// generation lives, and the spare is cancelled before the window is released.
unsafe impl Send for SlotInfo {}

struct ActiveGen {
    id: u64,
    buf_ready: OwnedFd,
    fence_read: Arc<OwnedFd>,
    data: OwnedFd,
    _shm_fd: OwnedFd,
    /// Shared selected-index mapping; written only under `io_lock`.
    shm_ptr: usize,
    /// Audio slot peer (unused while the guest disables its audio engine).
    /// Held open so the producer never sees HUP on hello slot 4.
    _audio: OwnedFd,
}

struct Inner {
    /// The current Android presentation surface. This is `None` while the
    /// Activity is suspended. It is never read by a surface-bound worker
    /// unless `window_live` is true and the worker has been started for that
    /// surface generation.
    window: Mutex<Option<*mut c_void>>,
    anw: AnwApi,
    broker: Arc<Broker>,
    running: AtomicBool,
    window_live: AtomicBool,
    broker_stop: Arc<AtomicBool>,
    /// Current connection generation (None = fallback, no producer fds).
    gen: Mutex<Option<ActiveGen>>,
    /// Serializes all quick fd ops on the masters (select writes, input
    /// sends, BUFS_READY, teardown close/munmap). Blocking ops retain their
    /// own socket reference and never hold this lock.
    io_lock: Mutex<()>,
    next_gen: Mutex<u64>,
    buffers: Mutex<Vec<SlotInfo>>,
    spare: Mutex<Option<Spare>>,
    screen: Mutex<(u32, u32)>,
    /// Advertised output refresh (millihertz). Re-resolved on every surface
    /// attachment so a changed Android peak-refresh setting reaches KWin's
    /// RenderLoop/OutputMode through the existing DISPLAY_REFRESH seed.
    refresh_mhz: AtomicU32,
    external_display: AtomicBool,
    /// Native-window epoch minted for each surface attachment (see
    /// [`surface_geometry::mint_surface_epoch`]). Delayed resize events from
    /// a destroyed surface carry the old epoch and are rejected as stale.
    surface_epoch: AtomicU64,
    /// Converged presentation surface generation. 1 = session start; each
    /// rotation rebind mints exactly one more. Input anchors and readiness
    /// are tagged against this: nothing from an older generation may mutate
    /// newer state or present into the new BufferQueue.
    surface_gen: Mutex<u64>,
    /// True while a requested render-thread surface rebind is outstanding. The
    /// render loop selects nothing (SurfaceFlinger holds its last frame),
    /// input is dropped, and fallback re-deposits are skipped: the rebind
    /// owns the next generation.
    rebind_active: AtomicBool,
    /// Latest requested geometry; consumed only between frames by the render
    /// thread. Android's lifecycle thread never operates on live queue slots.
    rebind_request: Mutex<Option<(u32, u32, u64)>>,
    /// `NATIVE_WINDOW_TRANSFORM_*` set on the window's buffers. The buffers
    /// are `screen` turned by it (see `pre_rotated_size`).
    buffer_transform: AtomicU32,
    /// `follow_transform_hint` state: last check, consecutive mismatches.
    transform_checked_ns: AtomicU64,
    transform_mismatches: AtomicU32,
    /// Serializes reconnect/fallback generation replacement.
    transition_lock: Mutex<()>,
    /// Generation that completed its BUFS_READY push. Input events are only
    /// sent for this generation: anything earlier would land in the data
    /// channel ahead of BUFS_READY and desync the producer's handshake.
    connected_gen: Mutex<Option<u64>>,
    /// Monotonic timestamp (ns) when `connected_gen` was set, for initial UBWC
    /// import-failure detection.
    connected_ns: AtomicU64,
    // Proof counters.
    frames_queued: AtomicU64,
    /// KWin damage hints received (content repaints), for the fps line.
    damage_hints: AtomicU64,
    frames_fenced: AtomicU64,
    frames_bare: AtomicU64,
    fallback_count: AtomicU64,
    /// Surface generation the plasma-ready marker + Compose latch were
    /// recorded for. Reset on every rebind: readiness re-latches only after
    /// a valid frame from the new generation is actually presented (an old
    /// generation's completion can never mark the new surface ready).
    ready_surface_gen: Mutex<Option<u64>>,
    /// Emergency software-GL fallback active (guest kwin-glmode flag).
    /// Hardware (default): tight 5s fence watchdog, fenced READY evidence.
    /// Software: bare frames prove liveness honestly; the first frame gets
    /// a long cold budget (llvmpipe + cold shader cache need minutes).
    software_gl: bool,
    /// True when the current surface generation's buffers were verified and
    /// published as Qualcomm UBWC (`DRM_FORMAT_MOD_QCOM_COMPRESSED`).
    ubwc_active: AtomicBool,
    /// GUI-client CPU sampler state: (total watched jiffies, sample ns,
    /// consecutive busy windows). Updated only by the event thread.
    client_prev: Mutex<(u64, u64, u32)>,
    /// Watched-PID cache: (pids, last full-scan ns). A full /proc scan runs
    /// at most every 5s; between scans only cached PIDs are re-statted (with
    /// cmdline re-verification against PID reuse). Keeps the 500ms sampler
    /// at ~0.3% instead of 3%.
    client_cache: Mutex<(Vec<u32>, u64)>,
    /// Transition latch for busy logging (quiet -> active).
    client_active: AtomicBool,
    /// Kick channel: input forwarding and busy composites write here so the
    /// render loop wakes for an immediate select (input latency), then falls
    /// back to VSYNC-gated pacing. Only the render thread reads.
    wake: OwnedFd,
    /// Monotonic-nanos deadline (CLOCK_MONOTONIC) until which the loop
    /// selects every vsync tick. Past it, only the 1Hz heartbeat selects.
    demand_until_ns: AtomicU64,
    /// Monotonic-nanos deadline for the window's high-refresh display-mode
    /// request. Input and client activity extend it together with demand;
    /// KWin damage hints only extend it once they are sustained (an actual
    /// animation), so an isolated repaint such as a blinking text cursor
    /// renders promptly without pinning the panel at its peak refresh.
    high_refresh_until_ns: AtomicU64,
    /// Until when content playing by itself keeps the content display mode
    /// (see `FRAME_STREAK_CONTENT_NS`).
    content_refresh_until_ns: AtomicU64,
    /// Deadline of explicit full-rate presentation (input, connect and start
    /// bursts): every vsync selects. Past it, damage-only demand selects one
    /// frame per hint.
    full_rate_until_ns: AtomicU64,
    hinted_input_ms: AtomicU64,
    /// A KWin damage hint arrived since the last select.
    damage_pending: AtomicBool,
    /// Latest forwarded user input (monotonic ns), see `interactive`.
    user_input_ns: AtomicU64,
    /// A touch point went out since the last touch frame.
    touch_frame_pending: AtomicBool,
    /// Stamped Android input went out since the last flush.
    input_unflushed: AtomicBool,
    input_batch_id: AtomicU64,
    /// When the latest batch of Android input was flushed to KWin (ns).
    input_flush_ns: AtomicU64,
    input_wake: sys::BatchWake,
    /// Compatibility path for a kernel without private timed futex waits.
    input_flush: OwnedFd,
    /// Selects KWin rendered nothing for (slot returned unpresented).
    frames_skipped: AtomicU64,
    /// Last forwarded pointer position (buffer pixels) for relative-delta
    /// synthesis, tagged with the observing surface generation. The KWin
    /// backend emits both absolute and relative motion from each
    /// POINTER_MOTION (`pointerMotion(pos, delta, delta)`), and relative
    /// clients (games, kinetic velocity) need real dx/dy — winit only
    /// carries absolute positions, so the session tracks them. The anchor
    /// never crosses a geometry boundary: a rebind clears it and any
    /// generation change re-anchors with zero delta (no first-motion jump).
    last_pointer: Mutex<Option<surface_geometry::PointerAnchor>>,
    /// Active touchpad finger-scroll axes as a bitmask (bit 0 = vertical,
    /// bit 1 = horizontal). Scroll-stop events go only to live streams.
    finger_axes: Mutex<u8>,
    /// Unsent fractions of a wheel click per axis. High-resolution wheels
    /// (Logitech G305) report steps of 1/8 click, which truncated to zero.
    wheel_carry: Mutex<[f32; 2]>,
    /// Key/button presses actually delivered to KWin, released before resize.
    held_inputs: Mutex<std::collections::BTreeSet<(u32, i32)>>,
    /// What `held_inputs` held when its connection ended. KWin may outlive
    /// the connection with these still pressed, as it cancels only touches,
    /// so the next connection releases them. The user may have long let go,
    /// so `interactive` does not look here.
    undelivered_releases: Mutex<std::collections::BTreeSet<(u32, i32)>>,
    /// Display-VSYNC tick source (Choreographer, timer fallback).
    vsync: Mutex<Option<sys::VsyncPump>>,
    /// Surface generation the once-per-generation first-motion diagnostic
    /// ran for (first pointer event after convergence + expected bounds).
    motion_logged_gen: Mutex<u64>,
}

/// A frame KWin rendered was queued. Sustained animation keeps the
/// high-refresh request only while the user drives the desktop: a video or
/// animation nobody interacts with gains nothing from the panel's peak rate.
fn note_rendered_frame(inner: &Inner, streak: &mut (u64, u64), now: u64) {
    if now.wrapping_sub(streak.1) > FRAME_STREAK_GAP_NS {
        streak.0 = now;
    }
    streak.1 = now;
    if now.wrapping_sub(streak.0) >= FRAME_STREAK_HIGH_REFRESH_NS && interactive(inner, now) {
        inner
            .high_refresh_until_ns
            .fetch_max(now.wrapping_add(FRAME_STREAK_GAP_NS), Ordering::AcqRel);
    }
    if now.wrapping_sub(streak.0) >= FRAME_STREAK_CONTENT_NS {
        inner
            .content_refresh_until_ns
            .fetch_max(now.wrapping_add(CONTENT_REFRESH_HOLD_NS), Ordering::AcqRel);
    }
}

fn kick_input(inner: &Arc<Inner>) {
    // Startup, reconnection, software rendering and the legacy CPU monitor
    // retain their longer deadlines. kick() never shortens another deadline.
    let ms = if !inner.software_gl && DAMAGE_LIVE.load(Ordering::Acquire) {
        inner.hinted_input_ms.load(Ordering::Relaxed)
    } else {
        INPUT_BURST_MS
    };
    kick(inner, ms);
}

/// Extend full-rate presentation, waking immediately only from idle.
/// Continuous input must stay on the display's vsync grid: waking on every
/// sample fills the BufferQueue with extra frames and increases drag latency.
fn kick(inner: &Arc<Inner>, burst_ms: u64) {
    let now = sys::now_ns();
    let until = now.wrapping_add(burst_ms.wrapping_mul(1_000_000));
    // The display-mode request follows the input itself, not the burst: see
    // `HIGH_REFRESH_HOLD_NS` and `INPUT_HIGH_REFRESH_LEAD_NS`. Frames the
    // input causes extend it further.
    inner.high_refresh_until_ns.fetch_max(
        now.wrapping_add(INPUT_HIGH_REFRESH_LEAD_NS),
        Ordering::AcqRel,
    );
    inner.full_rate_until_ns.fetch_max(until, Ordering::AcqRel);
    if sys::extend_demand_until(&inner.demand_until_ns, until) {
        let _ = sys::eventfd_write(&inner.wake, 1);
    }
}

unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

pub struct AnlandSession {
    inner: Arc<Inner>,
    render_thread: Option<JoinHandle<()>>,
    event_thread: Option<JoinHandle<()>>,
    broker_thread: Option<JoinHandle<()>>,
    /// Session-scoped KWin damage-hint listener (see `damage_listener`).
    damage_thread: Option<JoinHandle<()>>,
    damage_socket: std::path::PathBuf,
    /// The winit holder is surface-scoped. The broker/session remains alive
    /// while this is `None` between Android surface lifetimes.
    window_holder: Option<Arc<winit::window::Window>>,
}

pub struct AnlandConfig {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub external_display: bool,
    pub socket_path: std::path::PathBuf,
}

fn dup_owned(fd: &OwnedFd) -> std::io::Result<OwnedFd> {
    fd.try_clone()
}

fn current_window(inner: &Arc<Inner>) -> Option<*mut c_void> {
    inner.window.lock().ok().and_then(|window| *window)
}

fn install_window(inner: &Arc<Inner>, window: *mut c_void) -> Result<(), String> {
    let mut current = inner
        .window
        .lock()
        .map_err(|_| "Anland surface state is poisoned".to_string())?;
    if current.is_some() {
        return Err("Anland surface is already attached".into());
    }
    *current = Some(window);
    Ok(())
}

fn remove_window(inner: &Arc<Inner>) -> Option<*mut c_void> {
    inner
        .window
        .lock()
        .ok()
        .and_then(|mut window| window.take())
}

fn release_window(inner: &Arc<Inner>) {
    if let Some(window) = remove_window(inner) {
        unsafe { anw::release(window, &inner.anw) };
    }
}

/// Size the window's buffers for a `w`x`h` window and choose how they are
/// presented. Returns the buffer transform now set on the window.
///
/// When the display is a quarter turn from the panel, the buffers keep the
/// panel's orientation and carry the inverse rotation (see
/// [`pre_rotation`]); KWin renders rotated into them. The frame then shows
/// correctly whatever the display does next, because SurfaceFlinger applies
/// the buffer transform itself: a stale hint only costs the optimisation
/// until [`follow_transform_hint`] notices.
fn set_window_geometry(
    window: *mut c_void,
    anw: &AnwApi,
    w: u32,
    h: u32,
    previous: Option<(u32, u32, u32)>,
) -> Result<u32, String> {
    let hint = unsafe { anw.transform_hint(window) };
    let mut transform = wanted_buffer_transform(hint);
    // A quarter turn swaps the window's sides and changes whether the display
    // is turned from the panel, but the window can resize before its hint
    // follows. Acting on the old hint would build buffers the display
    // controller cannot take, and build them again when the hint arrived.
    // So a quarter turn that the hint does not show yet is assumed: back to
    // the panel's orientation, or away from it the way this device last
    // went. A wrong guess still shows upright (the buffer transform says how
    // the buffers lie) and `follow_transform_hint` corrects it.
    let quarter = |t: u32| t == BUFFER_TRANSFORM_ROT_90 || t == BUFFER_TRANSFORM_ROT_270;
    if let Some((old_w, old_h, old_transform)) = previous {
        if w != h && (w, h) == (old_h, old_w) && quarter(transform) == quarter(old_transform) {
            transform = if quarter(old_transform) {
                BUFFER_TRANSFORM_NONE
            } else {
                LAST_QUARTER_TRANSFORM.load(Ordering::Relaxed)
            };
        }
    }
    if tuning_value("prerotate") == Some(0) {
        transform = BUFFER_TRANSFORM_NONE;
    }
    if quarter(transform) {
        LAST_QUARTER_TRANSFORM.store(transform, Ordering::Relaxed);
    }
    if unsafe { anw.set_buffers_transform(window, transform) } != 0 {
        // Without the entry point (or on failure) nothing was set.
        transform = BUFFER_TRANSFORM_NONE;
    }
    let (bw, bh) = pre_rotated_size(w, h, transform);
    let r = unsafe {
        anw::set_buffers_geometry(window, anw, bw as i32, bh as i32, anw::FORMAT_RGBA_8888)
    };
    if r != 0 {
        return Err(format!(
            "ANativeWindow_setBuffersGeometry({bw}x{bh}) failed: {r}"
        ));
    }
    log::info!(
        "anland.geometry window={w}x{h} buffers={bw}x{bh} transform_hint={hint:?} buffer_transform={transform}"
    );
    Ok(transform)
}

/// The pre-rotation last used for a display turned a quarter from the panel
/// (until one was, the commonest: a panel a quarter turn clockwise).
static LAST_QUARTER_TRANSFORM: AtomicU32 = AtomicU32::new(BUFFER_TRANSFORM_ROT_90);

/// `prerotate=0` in anland-tuning keeps window-sized buffers (SurfaceFlinger
/// rotates them); `prerotate=2` uses the hint itself instead of its inverse,
/// for telling the two quarter turns apart on a new device.
fn wanted_buffer_transform(hint: Option<u32>) -> u32 {
    let Some(hint) = hint else {
        return BUFFER_TRANSFORM_NONE;
    };
    match tuning_value("prerotate") {
        Some(0) => BUFFER_TRANSFORM_NONE,
        Some(2) => pre_rotation(pre_rotation(hint)),
        _ => pre_rotation(hint),
    }
}

/// Acquire and configure one Android surface. Every failure after acquire
/// releases the reference again, so a failed resume cannot leak or leave a
/// half-configured surface owned by the persistent session.
fn configure_window(
    window: *mut c_void,
    anw: &AnwApi,
    cfg: &AnlandConfig,
    use_ubwc: bool,
) -> Result<(u32, u32, usize, u32, bool), String> {
    unsafe { anw::acquire(window, anw) };
    let result = (|| {
        let (win_w, win_h) = unsafe { (anw::get_width(window, anw), anw::get_height(window, anw)) };
        // Connect to the CPU API via the lock/unlock ritual (see anw.rs):
        // the in-object perform() slot is not trusted for indirect calls
        // (its supposed address disagrees with every dlsym'd entry on this
        // device), while the dlsym'd dequeue/queue path is proven working.
        // The buffer it leaves in the queue is kept, so it is a tiny one.
        unsafe {
            let (side, format) = (TINY_BUFFER, anw::FORMAT_RGBA_8888);
            anw::set_buffers_geometry(window, anw, side, side, format);
            anw.connect_cpu_ritual(window)?;
        }
        let (w, h) = if win_w > 0 && win_h > 0 {
            (win_w as u32, win_h as u32)
        } else {
            (cfg.width, cfg.height)
        };
        if w == 0 || h == 0 {
            return Err("Android surface has zero geometry".into());
        }
        log::info!(
            "anland.renderer=anland-gpu window={w}x{h} requested={}x{}",
            cfg.width,
            cfg.height
        );
        let transform = set_window_geometry(window, anw, w, h, None)?;
        let requested_ubwc = request_buffer_usage(anw, window, use_ubwc, "configure");
        let min_undequeued = unsafe { anw.query_min_undequeued(window) }?;
        let total = window_buffer_count(min_undequeued, cfg.external_display);
        let r = unsafe { anw.set_buffer_count(window, total) };
        if r != 0 {
            return Err(format!("ANativeWindow_setBufferCount({total}) failed: {r}"));
        }
        if let Some(interval) = tuning_value("swap_interval") {
            let r = unsafe { anw.set_swap_interval(window, interval as i32) };
            log::info!("anland.tuning swap_interval={interval} result={r:?}");
        }
        Ok((w, h, total, transform, requested_ubwc))
    })();
    if result.is_err() {
        unsafe { anw::release(window, anw) };
    }
    result
}

impl AnlandSession {
    fn spawn_broker_thread(inner: &Arc<Inner>) -> Result<JoinHandle<()>, String> {
        let broker = inner.broker.clone();
        let shutdown = inner.broker_stop.clone();
        thread::Builder::new()
            .name("anland-broker".into())
            .spawn(move || {
                if let Err(error) = broker.serve(shutdown) {
                    log::warn!("anland.broker serve ended: {error}");
                }
            })
            .map_err(|error| format!("spawn broker thread: {error}"))
    }

    fn ensure_broker_thread(&mut self) -> Result<(), String> {
        if self
            .broker_thread
            .as_ref()
            .is_some_and(|thread| thread.is_finished())
        {
            if let Some(thread) = self.broker_thread.take() {
                join_surface_thread(thread, "broker-recovery");
            }
            self.inner.broker_stop.store(false, Ordering::Release);
            self.broker_thread = Some(Self::spawn_broker_thread(&self.inner)?);
            log::info!("anland.broker listener restarted before surface resume");
        }
        if self.broker_thread.is_none() {
            return Err("Anland broker listener is unavailable".into());
        }
        Ok(())
    }

    /// Take over `window` for zero-copy GPU presentation.
    ///
    /// `window_holder` keeps the winit Window alive for this surface lifetime.
    ///
    /// # Safety
    ///
    /// `window` must be a valid, current `ANativeWindow*`, and the caller
    /// must call [`Self::stop`] while it is still valid (Portal's
    /// `suspended()` runs while the lifecycle window is alive).
    pub unsafe fn start(
        window: *mut c_void,
        window_holder: Arc<winit::window::Window>,
        cfg: &AnlandConfig,
    ) -> Result<Self, String> {
        let anw = unsafe { AnwApi::load() }?;
        if let Some(parent) = cfg.socket_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create anland socket dir: {e}"))?;
        }
        let software_gl = super::software_gl_fallback_requested();
        let (w, h, total, transform, requested_ubwc) =
            configure_window(window, &anw, cfg, want_ubwc(software_gl))?;
        let screen = ScreenInfo {
            width: w,
            height: h,
            format: PIXEL_FORMAT_RGBA_8888,
            refresh: cfg.refresh_mhz,
        };
        let broker = Arc::new(Broker::new(screen, cfg.socket_path.clone()));
        // Demand pacing: kick channel + display-VSYNC tick source. Pump
        // failure fails the session loudly (never a silent free-spin).
        let wake = match sys::make_eventfd() {
            Ok(wake) => wake,
            Err(error) => {
                unsafe { anw::release(window, &anw) };
                return Err(format!("wake eventfd: {error}"));
            }
        };
        let input_flush = match sys::make_eventfd() {
            Ok(fd) => fd,
            Err(error) => {
                unsafe { anw::release(window, &anw) };
                return Err(format!("input eventfd: {error}"));
            }
        };
        let vsync = match sys::VsyncPump::start(cfg.refresh_mhz, cfg.external_display) {
            Ok(vsync) => vsync,
            Err(error) => {
                unsafe { anw::release(window, &anw) };
                return Err(format!("vsync pump: {error}"));
            }
        };
        // Surface epoch for rotation convergence: delayed resize events from
        // a previous native window carry the old epoch and are rejected.
        // This session converges as surface generation 1; rotations mint 2+.
        let surface_epoch = surface_geometry::mint_surface_epoch();
        let inner = Arc::new(Inner {
            window: Mutex::new(Some(window)),
            anw,
            broker: broker.clone(),
            running: AtomicBool::new(true),
            window_live: AtomicBool::new(true),
            broker_stop: Arc::new(AtomicBool::new(false)),
            gen: Mutex::new(None),
            io_lock: Mutex::new(()),
            next_gen: Mutex::new(1),
            buffers: Mutex::new(Vec::new()),
            spare: Mutex::new(None),
            screen: Mutex::new((w, h)),
            buffer_transform: AtomicU32::new(transform),
            transform_checked_ns: AtomicU64::new(0),
            transform_mismatches: AtomicU32::new(0),
            refresh_mhz: AtomicU32::new(cfg.refresh_mhz),
            external_display: AtomicBool::new(cfg.external_display),
            surface_epoch: AtomicU64::new(surface_epoch),
            surface_gen: Mutex::new(1),
            rebind_active: AtomicBool::new(false),
            rebind_request: Mutex::new(None),
            transition_lock: Mutex::new(()),
            connected_gen: Mutex::new(None),
            connected_ns: AtomicU64::new(0),
            frames_queued: AtomicU64::new(0),
            damage_hints: AtomicU64::new(0),
            frames_fenced: AtomicU64::new(0),
            frames_bare: AtomicU64::new(0),
            fallback_count: AtomicU64::new(0),
            ready_surface_gen: Mutex::new(None),
            software_gl,
            ubwc_active: AtomicBool::new(false),
            client_prev: Mutex::new((0, 0, 0)),
            client_cache: Mutex::new((Vec::new(), 0)),
            client_active: AtomicBool::new(false),
            wake,
            demand_until_ns: AtomicU64::new(0),
            high_refresh_until_ns: AtomicU64::new(0),
            content_refresh_until_ns: AtomicU64::new(0),
            full_rate_until_ns: AtomicU64::new(0),
            hinted_input_ms: AtomicU64::new(HINTED_INPUT_MS),
            damage_pending: AtomicBool::new(false),
            user_input_ns: AtomicU64::new(0),
            touch_frame_pending: AtomicBool::new(false),
            input_unflushed: AtomicBool::new(false),
            input_batch_id: AtomicU64::new(0),
            input_flush_ns: AtomicU64::new(0),
            input_wake: sys::BatchWake::default(),
            input_flush,
            frames_skipped: AtomicU64::new(0),
            last_pointer: Mutex::new(None),
            finger_axes: Mutex::new(0),
            wheel_carry: Mutex::new([0.0; 2]),
            held_inputs: Mutex::new(std::collections::BTreeSet::new()),
            undelivered_releases: Mutex::new(std::collections::BTreeSet::new()),
            vsync: Mutex::new(Some(vsync)),
            motion_logged_gen: Mutex::new(0),
        });
        // Collect window slots (dup dma-buf fds, hold one spare back).
        if let Err(error) = collect_buffers(&inner, total, w, h, requested_ubwc) {
            cleanup_failed_session(&inner);
            return Err(error);
        }
        // First generation: fresh fds + deposit at the broker.
        if let Err(error) = deposit_generation(&inner) {
            cleanup_failed_session(&inner);
            return Err(error);
        }
        // The broker is session-scoped. Its listener intentionally outlives
        // the presentation surface so KWin's producer can remain alive and
        // use its normal fallback/reconnect path while Android owns no
        // window.
        let broker_thread = match Self::spawn_broker_thread(&inner) {
            Ok(thread) => thread,
            Err(error) => {
                cleanup_failed_session(&inner);
                return Err(error);
            }
        };
        let damage_thread = spawn_damage_listener(&inner, &cfg.socket_path);
        let mut session = Self {
            inner,
            render_thread: None,
            event_thread: None,
            broker_thread: Some(broker_thread),
            damage_thread,
            damage_socket: damage_socket_path(&cfg.socket_path),
            window_holder: Some(window_holder),
        };
        if let Err(error) = session.start_surface_threads() {
            session.stop();
            return Err(error);
        }
        let inner = session.inner.clone();
        log::info!(
            "anland.session=start screen={}x{} fmt=RGBA_8888 refresh_mhz={} bufs={} socket={} epoch={surface_epoch} sgen=1",
            w,
            h,
            cfg.refresh_mhz,
            inner.buffers.lock().map(|b| b.len()).unwrap_or(0),
            cfg.socket_path.display()
        );
        log::info!("anland.qpainter_path=disabled (Smithay SHM upload not used in Anland mode)");
        // Session-start burst covers window mapping + startup animation;
        // the loop then lapses to heartbeat unless input/work sustains it.
        kick(&inner, START_BURST_MS);
        session.log_pacing();
        Ok(session)
    }

    fn start_surface_threads(&mut self) -> Result<(), String> {
        let inner = self.inner.clone();
        let render_thread = thread::Builder::new()
            .name("anland-render".into())
            .spawn({
                let inner = inner.clone();
                move || render_loop(inner)
            })
            .map_err(|e| format!("spawn render thread: {e}"))?;
        self.render_thread = Some(render_thread);

        let event_thread = thread::Builder::new()
            .name("anland-event".into())
            .spawn(move || event_loop(inner))
            .map_err(|e| format!("spawn event thread: {e}"))?;
        self.event_thread = Some(event_thread);
        Ok(())
    }

    fn log_pacing(&self) {
        if let Ok(vsync) = self.inner.vsync.lock() {
            if let Some(pump) = vsync.as_ref() {
                log::info!(
                    "anland.pacing demand-driven vsync={} period_ns={}",
                    pump.mode(),
                    pump.period_ns()
                );
            }
        }
    }

    /// Reattach a newly-created Android surface to this still-running
    /// Anland session. The broker, KWin producer and guest Plasma process are
    /// deliberately not recreated here; only the surface generation is.
    ///
    /// # Safety
    ///
    /// Same contract as [`Self::start`]: `window` must be a valid, current
    /// `ANativeWindow*` that stays valid until the surface is suspended.
    pub unsafe fn resume_surface(
        &mut self,
        window: *mut c_void,
        window_holder: Arc<winit::window::Window>,
        cfg: &AnlandConfig,
    ) -> Result<(u32, u32), String> {
        let inner = self.inner.clone();
        if !inner.running.load(Ordering::Acquire) {
            return Err("Anland session is permanently stopped".into());
        }
        if inner.window_live.load(Ordering::Acquire) || current_window(&inner).is_some() {
            return Err("Anland surface is already attached".into());
        }
        self.ensure_broker_thread()?;
        let (w, h, total, transform, requested_ubwc) =
            configure_window(window, &inner.anw, cfg, want_ubwc(inner.software_gl))?;
        inner.buffer_transform.store(transform, Ordering::Release);
        inner.transform_mismatches.store(0, Ordering::Release);
        if let Err(error) = install_window(&inner, window) {
            unsafe { anw::release(window, &inner.anw) };
            return Err(error);
        }
        inner.window_live.store(true, Ordering::Release);

        let epoch = surface_geometry::mint_surface_epoch();
        inner.surface_epoch.store(epoch, Ordering::Release);
        *inner.surface_gen.lock().unwrap() = 1;
        *inner.last_pointer.lock().unwrap() = None;
        *inner.finger_axes.lock().unwrap() = 0;
        *inner.ready_surface_gen.lock().unwrap() = None;
        *inner.motion_logged_gen.lock().unwrap() = 0;
        *inner.rebind_request.lock().unwrap() = None;
        inner.rebind_active.store(false, Ordering::Release);
        inner.demand_until_ns.store(0, Ordering::Release);
        inner.high_refresh_until_ns.store(0, Ordering::Release);
        inner.content_refresh_until_ns.store(0, Ordering::Release);
        inner.full_rate_until_ns.store(0, Ordering::Release);
        *inner.screen.lock().unwrap() = (w, h);
        inner.refresh_mhz.store(cfg.refresh_mhz, Ordering::Release);
        inner
            .external_display
            .store(cfg.external_display, Ordering::Release);
        inner.broker.set_screen(ScreenInfo {
            width: w,
            height: h,
            format: PIXEL_FORMAT_RGBA_8888,
            refresh: cfg.refresh_mhz,
        });

        let vsync = match sys::VsyncPump::start(cfg.refresh_mhz, cfg.external_display) {
            Ok(vsync) => vsync,
            Err(error) => {
                self.suspend_surface();
                return Err(format!("vsync pump after Android surface resume: {error}"));
            }
        };
        *inner.vsync.lock().unwrap() = Some(vsync);

        // The producer is already alive in the guest. Withdrawn generation
        // fds make it enter its normal fallback; this fresh set lets its
        // existing try_exit_fallback/reconnect path recover onto the new
        // BufferQueue without another launch() call.
        if let Err(error) = collect_buffers(&inner, total, w, h, requested_ubwc) {
            self.suspend_surface();
            return Err(format!(
                "collect buffers after Android surface resume: {error}"
            ));
        }
        if let Err(error) = deposit_generation(&inner) {
            self.suspend_surface();
            return Err(format!(
                "deposit Anland generation after surface resume: {error}"
            ));
        }
        if let Err(error) = self.start_surface_threads() {
            self.suspend_surface();
            return Err(error);
        }

        self.window_holder = Some(window_holder);
        log::info!(
            "anland.surface=resumed epoch={epoch} sgen=1 screen={w}x{h} bufs={total}; guest session preserved"
        );
        self.log_pacing();
        kick(&inner, CONNECT_BURST_MS);
        Ok((w, h))
    }

    pub fn release_surface_inputs(&self) {
        if !self.inner.window_live.load(Ordering::Acquire) {
            return;
        }
        self.send_finger_stops();
        let held = std::mem::take(&mut *self.inner.held_inputs.lock().unwrap());
        for (kind, code) in held {
            self.send_input(&release_event(kind, code));
        }
        self.send_input(&InputEvent::touch_frame());
        // That frame also closed any batch still waiting for flush_input.
        self.inner
            .touch_frame_pending
            .store(false, Ordering::Release);
    }

    /// Retire only the current Android presentation surface. This is
    /// intentionally distinct from [`Self::stop`]: broker/listener state and
    /// the guest KWin/Plasma process survive the Android suspend callback.
    pub fn suspend_surface(&mut self) {
        let has_surface = current_window(&self.inner).is_some()
            || self.render_thread.is_some()
            || self.event_thread.is_some()
            || self
                .inner
                .vsync
                .lock()
                .map(|vsync| vsync.is_some())
                .unwrap_or(false);
        if !has_surface {
            self.inner.window_live.store(false, Ordering::Release);
            return;
        }

        // The old channel is still live here, so all delivered keys/buttons
        // and active finger axes get their matching release/stop events.
        self.release_surface_inputs();
        self.inner.window_live.store(false, Ordering::Release);
        self.inner.rebind_active.store(false, Ordering::Release);
        self.inner.rebind_request.lock().unwrap().take();
        self.inner.demand_until_ns.store(0, Ordering::Release);
        self.inner.high_refresh_until_ns.store(0, Ordering::Release);
        self.inner
            .content_refresh_until_ns
            .store(0, Ordering::Release);
        self.inner.full_rate_until_ns.store(0, Ordering::Release);
        let _ = sys::eventfd_write(&self.inner.wake, 1);

        // Return the one dequeued spare before joining. This is the explicit
        // unblock for a render thread that is inside dequeueBuffer. The
        // render thread is joined before the native pointer is released;
        // detaching a surface-bound worker would make use-after-destroy
        // possible.
        if let Some(window) = current_window(&self.inner) {
            if let Ok(mut spare) = self.inner.spare.lock() {
                if let Some(Spare { anb, fence }) = spare.take() {
                    unsafe { self.inner.anw.cancel(window, anb, fence) };
                }
            }
        }
        if let Some(handle) = self.render_thread.take() {
            join_surface_thread(handle, "render");
        }
        if let Ok(mut vsync) = self.inner.vsync.lock() {
            if let Some(pump) = vsync.take() {
                pump.stop();
            }
        }
        // Closing the generation after render quiescence withdraws the
        // producer deposit and wakes its existing fallback/reconnect logic.
        teardown_generation(&self.inner);
        if let Some(handle) = self.event_thread.take() {
            join_surface_thread(handle, "event");
        }
        // These slots were queued back to Android; clear only our duplicate
        // dma-buf metadata. Never cancel the collected queued slots.
        self.inner.buffers.lock().unwrap().clear();
        *self.inner.ready_surface_gen.lock().unwrap() = None;
        *self.inner.last_pointer.lock().unwrap() = None;
        *self.inner.finger_axes.lock().unwrap() = 0;
        *self.inner.surface_gen.lock().unwrap() = 0;

        // No worker can touch the pointer now. Release our reference and
        // remove it from the persistent session before dropping the winit
        // holder, so later callbacks cannot observe the old surface.
        release_window(&self.inner);
        self.window_holder.take();
        self.inner.surface_epoch.store(0, Ordering::Release);
        log::info!("anland.surface=suspended broker=preserved guest=preserved");
    }

    /// Forward one fixed-size input event to the producer. No-op unless the
    /// current generation completed its BUFS_READY push.
    pub fn send_input(&self, ev: &InputEvent) {
        send_input_inner(&self.inner, ev);
    }

    /// Keep the axes, timestamp and tool in one generation and socket write.
    pub fn send_pen(&self, axes: InputEvent, tool: InputEvent) {
        send_sample(&self.inner, Some(&axes), &tool, None);
    }

    /// Stamp the input this thread forwards, until the guard drops, with the
    /// time Android sampled it (`CLOCK_MONOTONIC` ns; 0 for none).
    pub fn stamp_input(&self, time_ns: i64) -> InputStamp {
        InputStamp(INPUT_TIME_NS.with(|time| time.replace(time_ns.max(0) as u64)))
    }

    /// One touch point. The points of one Android batch share the touch frame
    /// that [`Self::flush_input`] sends; a new contact starts a frame of its
    /// own, so a lifted id reused in the same batch never shares one.
    pub fn send_touch(&self, action: i32, x: f32, y: f32, id: i32) {
        if action == INPUT_ACTION_DOWN
            && self.inner.touch_frame_pending.swap(false, Ordering::AcqRel)
        {
            self.send_input(&InputEvent::touch_frame());
        }
        self.send_input(&InputEvent::touch(action, x, y, id));
        self.inner
            .touch_frame_pending
            .store(true, Ordering::Release);
    }

    /// End of a batch of Android input: send the touch frame its points
    /// share, and tell the render thread the batch is with KWin.
    pub fn flush_input(&self) {
        if self.inner.touch_frame_pending.swap(false, Ordering::AcqRel) {
            self.send_input(&InputEvent::touch_frame());
        }
        if self.inner.input_unflushed.swap(false, Ordering::AcqRel) {
            notify_input_flush(&self.inner);
        }
    }

    /// Mouse wheel motion in clicks, positive down or right.
    pub fn send_wheel(&self, axis: u32, value: f32) {
        send_wheel_inner(&self.inner, axis, value, None);
    }

    /// A thread-safe handle for key edges, so the accessibility service can
    /// forward keys from its binder thread without waking the event loop.
    pub fn key_sink(&self) -> AnlandKeySink {
        AnlandKeySink(self.inner.clone())
    }

    /// A thread-safe handle for captured pointer input, which arrives on the
    /// Java UI thread while Android pointer capture is on.
    pub fn pointer_sink(&self) -> AnlandPointerSink {
        AnlandPointerSink(self.inner.clone())
    }
}

/// Pointer input handle for Android pointer capture. Like [`AnlandKeySink`],
/// a sink that outlives its session is harmless.
#[derive(Clone)]
pub struct AnlandPointerSink(Arc<Inner>);

impl AnlandPointerSink {
    /// Raw relative motion. KWin keeps a locked pointer where it is, so the
    /// position stays at the last host cursor position and only dx/dy move.
    pub fn send_relative(&self, dx: f32, dy: f32, time_ns: i64) {
        let anchor = *self.0.last_pointer.lock().unwrap();
        let (x, y) = anchor.map_or((0.0, 0.0), |a| (a.x, a.y));
        send_sample(
            &self.0,
            None,
            &InputEvent::pointer_motion(x, y, dx, dy),
            Some(time_ns),
        );
    }

    pub fn send_button(&self, code: u32, pressed: bool, time_ns: i64) {
        send_sample(
            &self.0,
            None,
            &InputEvent::pointer_button(code, pressed),
            Some(time_ns),
        );
    }

    pub fn send_wheel(&self, axis: u32, value: f32, time_ns: i64) {
        send_wheel_inner(&self.0, axis, value, Some(time_ns));
    }
}

/// Key-only input handle shared with the accessibility bridge. A sink that
/// outlives its session is harmless: `send_input_inner` drops input once the
/// session stops running.
#[derive(Clone)]
pub struct AnlandKeySink(Arc<Inner>);

impl AnlandKeySink {
    pub fn send_key(&self, scancode: u32, pressed: bool) {
        let action = if pressed {
            INPUT_ACTION_DOWN
        } else {
            INPUT_ACTION_UP
        };
        send_input_inner(&self.0, &InputEvent::key(action, scancode as i32));
    }
}

/// Wheel motion in clicks (axis 0 = vertical, 1 = horizontal).
/// KWin takes whole clicks, so fractions add up until they make
/// one; a direction change drops the leftover.
fn send_wheel_inner(inner: &Arc<Inner>, axis: u32, value: f32, direct_ns: Option<i64>) {
    if !value.is_finite() {
        return;
    }
    let Some(clicks) = inner.wheel_carry.lock().ok().and_then(|mut carry| {
        let slot = carry.get_mut(axis as usize)?;
        if *slot * value < 0.0 {
            *slot = 0.0;
        }
        *slot += value;
        let clicks = slot.trunc();
        *slot -= clicks;
        Some(clicks)
    }) else {
        return;
    };
    if clicks != 0.0 {
        send_sample(
            inner,
            None,
            &InputEvent::pointer_axis(axis, clicks, clicks as i32),
            direct_ns,
        );
    }
}

/// The event that lets go of a `held_inputs` entry.
fn release_event(kind: u32, code: i32) -> InputEvent {
    if kind == INPUT_TYPE_KEY {
        InputEvent::key(INPUT_ACTION_UP, code)
    } else if kind == INPUT_TYPE_TOUCH {
        InputEvent::touch(INPUT_ACTION_UP, 0.0, 0.0, code)
    } else {
        InputEvent::pointer_button(code as u32, false)
    }
}

/// One untimed event. Caller holds `io_lock`.
fn send_input_event(data: &OwnedFd, ev: &InputEvent) -> std::io::Result<()> {
    let mut wire = [0u8; INPUT_WIRE_LEN];
    encode_input(&mut wire, ev);
    sys::send_all(data, &wire)
}

fn send_input_inner(inner: &Arc<Inner>, ev: &InputEvent) {
    send_sample(inner, None, ev, None);
}

fn notify_input_flush(inner: &Inner) {
    let batch = inner.input_batch_id.fetch_add(1, Ordering::AcqRel) + 1;
    sys::trace::counter(c"anland.flushedBatch", batch as i64);
    inner
        .input_flush_ns
        .fetch_max(sys::now_ns(), Ordering::SeqCst);
    inner.input_wake.notify(&inner.input_flush);
}

fn send_sample(
    inner: &Arc<Inner>,
    axes: Option<&InputEvent>,
    ev: &InputEvent,
    direct_ns: Option<i64>,
) {
    if !inner.running.load(Ordering::Acquire) || !inner.window_live.load(Ordering::Acquire) {
        return;
    }
    if inner.rebind_active.load(Ordering::Acquire) {
        // A rotation rebind owns the surface right now: events observed
        // against the obsolete geometry must not mutate the new state.
        log::debug!("anland.input dropped during surface rebind");
        return;
    }
    let started = sys::now_ns();
    let _guard = inner.io_lock.lock().unwrap();
    let gen_guard = inner.gen.lock().unwrap();
    let Some(gen) = gen_guard.as_ref() else {
        return;
    };
    if inner.connected_gen.lock().unwrap().as_ref() != Some(&gen.id) {
        return;
    }
    let stamp = if ev.is_timed() {
        direct_ns.map_or_else(
            || INPUT_TIME_NS.with(|time| time.get()),
            |ns| ns.max(0) as u64,
        )
    } else {
        0
    };
    let mut wire = [0u8; 3 * INPUT_WIRE_LEN];
    let mut len = 0;
    if let Some(axes) = axes {
        encode_input(&mut wire[..INPUT_WIRE_LEN], axes);
        len += INPUT_WIRE_LEN;
    }
    if stamp != 0 {
        encode_input(
            &mut wire[len..len + INPUT_WIRE_LEN],
            &InputEvent::event_time(stamp),
        );
        len += INPUT_WIRE_LEN;
    }
    encode_input(&mut wire[len..len + INPUT_WIRE_LEN], ev);
    len += INPUT_WIRE_LEN;
    // One write, so KWin reads the stamp together with its event.
    let writing = sys::now_ns();
    if sys::send_all(&gen.data, &wire[..len]).is_err() {
        let failed_gen = gen.id;
        drop(gen_guard);
        drop(_guard);
        enter_fallback(inner, failed_gen, "input send failed");
        return;
    }
    let sent = sys::now_ns();
    if let Some((code, pressed)) = ev.press_edge() {
        let mut held = inner.held_inputs.lock().unwrap();
        if pressed {
            held.insert((ev.ev_type, code));
        } else {
            held.remove(&(ev.ev_type, code));
        }
    }
    if stamp != 0 {
        if direct_ns.is_some() {
            // JNI bypasses winit. Publish this complete packet without
            // clearing a simultaneous touch batch on the app thread.
            notify_input_flush(inner);
        } else {
            inner.input_unflushed.store(true, Ordering::Release);
        }
    }
    // Points are sent immediately, but the frame marker closes their batch.
    // Publish that boundary before releasing io_lock, so an idle kick cannot
    // select a half-delivered batch. A new contact may close a frame early.
    if ev.ev_type == INPUT_TYPE_TOUCH_FRAME && inner.input_unflushed.swap(false, Ordering::AcqRel) {
        notify_input_flush(inner);
    }
    inner.user_input_ns.store(sent, Ordering::Release);
    drop(gen_guard);
    drop(_guard);
    if ev.ev_type != INPUT_TYPE_TOUCH {
        kick_input(inner);
    }
    // Log only slow samples and never their values. Age starts at Android
    // sampling, so it includes time before entry into this function.
    static LAST_REPORT: AtomicU64 = AtomicU64::new(0);
    if sent.saturating_sub(started) >= 4_000_000
        && sent.saturating_sub(LAST_REPORT.load(Ordering::Relaxed)) >= 1_000_000
    {
        LAST_REPORT.store(sent, Ordering::Relaxed);
        crate::android::diagnostics::host_event(
            "anland-input",
            &format!(
                "lock_us={} write_us={} age_us={}",
                (writing - started) / 1000,
                (sent - writing) / 1000,
                if stamp == 0 {
                    0
                } else {
                    sent.saturating_sub(stamp) / 1000
                }
            ),
        );
    }
}

impl AnlandSession {
    /// Forward absolute pointer motion with session-synthesized relative
    /// deltas. winit carries only absolute positions; the KWin backend emits
    /// both absolute and relative motion per event, and relative clients
    /// (plus KWin's velocity/kinetic path) need real dx/dy — zeroed deltas
    /// left the touchpad cursor frozen. First motion after session start (or
    /// a jump) reports zero delta, never a spike.
    pub fn send_pointer_motion(&self, x: f32, y: f32) {
        let inner = &self.inner;
        if !inner.running.load(Ordering::Acquire) || !inner.window_live.load(Ordering::Acquire) {
            return;
        }
        if inner.rebind_active.load(Ordering::Acquire) {
            log::debug!("anland.input motion dropped during surface rebind");
            return;
        }
        // Single event-loop thread: every event processed between rebinds
        // belongs to the converged generation, and each rebind clears the
        // anchor — so the pure anchor fold below only ever re-anchors on a
        // genuine generation change (session restart or missed clear),
        // reporting zero delta instead of a cross-boundary jump.
        let cur = self.surface_gen();
        let (next, decision) = {
            let prev = *inner.last_pointer.lock().unwrap();
            surface_geometry::anchor_motion(prev, x, y, cur, cur)
        };
        *inner.last_pointer.lock().unwrap() = next;
        let surface_geometry::MotionDecision::Send { dx, dy } = decision else {
            return;
        };
        {
            let mut logged = inner.motion_logged_gen.lock().unwrap();
            if *logged != cur {
                *logged = cur;
                let (sw, sh) = *inner.screen.lock().unwrap();
                log::info!(
                    "anland.rotate sgen={cur} first-motion x={x:.1} y={y:.1} bounds=0,0-{sw}x{sh}"
                );
            }
        }
        self.send_input(&InputEvent::pointer_motion(x, y, dx, dy));
    }

    /// Forward committed IME text (UTF-8) to KWin's input method
    /// (`inputMethod()->commitText()`). Framing: the type-9 header plus the
    /// raw bytes as a second write, mirroring the clipboard convention the
    /// producer's `poll_input_event_extend_data` expects. Returns false when
    /// no generation is connected (caller falls back: bridge FIFO, keys).
    pub fn send_text(&self, text: &str) -> bool {
        if text.is_empty() || text.len() > 4096 {
            return false;
        }
        let inner = &self.inner;
        if !inner.running.load(Ordering::Acquire) || !inner.window_live.load(Ordering::Acquire) {
            return false;
        }
        if inner.rebind_active.load(Ordering::Acquire) {
            return false;
        }
        let _guard = inner.io_lock.lock().unwrap();
        let gen_guard = inner.gen.lock().unwrap();
        let Some(gen) = gen_guard.as_ref() else {
            return false;
        };
        if inner.connected_gen.lock().unwrap().as_ref() != Some(&gen.id) {
            return false;
        }
        let mut wire = [0u8; INPUT_WIRE_LEN];
        encode_input(&mut wire, &InputEvent::text_input(text.len() as u32));
        if sys::send_all(&gen.data, &wire).is_err()
            || sys::send_all(&gen.data, text.as_bytes()).is_err()
        {
            let failed_gen = gen.id;
            drop(gen_guard);
            drop(_guard);
            enter_fallback(inner, failed_gen, "text send failed");
            return false;
        }
        inner.user_input_ns.store(sys::now_ns(), Ordering::Release);
        drop(gen_guard);
        drop(_guard);
        kick_input(inner);
        log::info!("anland.input text committed ({} bytes)", text.len());
        true
    }

    /// Forward one touchpad finger-scroll value (axis 0 = vertical,
    /// 1 = horizontal) and mark the stream live for stop events.
    pub fn send_finger_axis(&self, axis: u32, value: f32) {
        if !self.surface_active() {
            return;
        }
        if axis < 2 {
            if let Ok(mut live) = self.inner.finger_axes.lock() {
                *live |= 1u8 << axis;
            }
        }
        self.send_input(&InputEvent::finger_axis(axis, value));
    }

    /// Terminate live touchpad finger-scroll streams (both axes if active).
    /// Called on scroll end/cancel so KWin emits axis-stop and kinetic
    /// scrolling settles instead of hanging mid-gesture.
    pub fn send_finger_stops(&self) {
        let live = self
            .inner
            .finger_axes
            .lock()
            .map(|mut live| std::mem::replace(&mut *live, 0))
            .unwrap_or(0);
        for axis in 0..2u32 {
            if live & (1u8 << axis) != 0 {
                self.send_input(&InputEvent::finger_stop(axis));
            }
        }
    }

    pub fn screen_size(&self) -> (u32, u32) {
        *self.inner.screen.lock().unwrap()
    }

    /// Native-window epoch minted at each surface attachment (stale-event
    /// rejection). Zero means the persistent session is surface-suspended.
    pub fn surface_epoch(&self) -> u64 {
        self.inner.surface_epoch.load(Ordering::Acquire)
    }

    /// Currently converged presentation surface generation.
    pub fn surface_gen(&self) -> u64 {
        *self.inner.surface_gen.lock().unwrap()
    }

    /// Whether a valid Android presentation surface is currently attached.
    /// The broker and guest session remain alive while this is false.
    pub fn surface_active(&self) -> bool {
        self.inner.window_live.load(Ordering::Acquire)
    }

    /// Whether the attached surface still has all of its session-owned
    /// workers. A worker can terminate because of an unexpected pacing or
    /// broker failure; treating that dead session as an active surface would
    /// make a later resume a no-op and leave a black BufferQueue.
    pub fn surface_healthy(&self) -> bool {
        self.surface_active()
            && self
                .render_thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
            && self
                .event_thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
            && self
                .broker_thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
    }

    /// Raw `ANativeWindow*` this session owns for the current surface. It is
    /// null between Android surface lifetimes and must never be retained by a
    /// caller after the next suspend callback.
    pub fn native_window_ptr(&self) -> *mut c_void {
        current_window(&self.inner).unwrap_or(std::ptr::null_mut())
    }

    /// Live `ANativeWindow` size. Read on every rotation transaction: the
    /// winit event size and this must agree before the new geometry is
    /// treated as authoritative.
    pub fn native_window_size(&self) -> (i32, i32) {
        if !self.surface_active() {
            return (0, 0);
        }
        let Some(window) = current_window(&self.inner) else {
            return (0, 0);
        };
        unsafe {
            (
                anw::get_width(window, &self.inner.anw),
                anw::get_height(window, &self.inner.anw),
            )
        }
    }

    /// winit's view of the window size, if the holder is still alive.
    pub fn window_inner_size(&self) -> Option<(u32, u32)> {
        self.window_holder.as_ref().map(|w| {
            let s = w.inner_size();
            (s.width, s.height)
        })
    }

    /// Screen size currently published to producers via the broker.
    pub fn broker_screen(&self) -> ScreenInfo {
        self.inner.broker.screen()
    }

    /// Queue a resize for the render thread, which owns native buffer operations.
    pub fn rebind_surface(&self, w: u32, h: u32, gen: u64) -> Result<u64, String> {
        let inner = &self.inner;
        if w == 0
            || h == 0
            || !inner.running.load(Ordering::Acquire)
            || !inner.window_live.load(Ordering::Acquire)
            || current_window(inner).is_none()
        {
            return Err("invalid geometry or session stopping".into());
        }
        // End scroll streams while the old channel is still valid.
        self.send_finger_stops();
        let held = std::mem::take(&mut *inner.held_inputs.lock().unwrap());
        for (kind, code) in held {
            self.send_input(&release_event(kind, code));
        }
        self.send_input(&InputEvent::touch_frame());
        // That frame also closed any batch still waiting for flush_input.
        self.inner
            .touch_frame_pending
            .store(false, Ordering::Release);
        let mut request = inner.rebind_request.lock().unwrap();
        inner.rebind_active.store(true, Ordering::Release);
        *request = Some((w, h, gen));
        kick(inner, CONNECT_BURST_MS);
        Ok(gen)
    }

    pub fn presented_surface_gen(&self) -> Option<u64> {
        *self.inner.ready_surface_gen.lock().unwrap()
    }

    /// Render-thread-only transaction. Shutdown the old connection, release
    /// our spare, resize and recollect, then publish one complete buffer set.
    /// KWin resizes its existing output from BUFS_READY buffer dimensions on
    /// import; SCREEN_INFO is only used by a new producer's initial hello.
    fn rebind_surface_inner(inner: &Arc<Inner>, w: u32, h: u32, gen: u64) -> Result<u64, String> {
        let Some(window) = current_window(inner) else {
            return Err("Android surface is no longer attached".into());
        };
        if !inner.window_live.load(Ordering::Acquire) {
            return Err("Android surface is suspended".into());
        }
        let (old_w, old_h) = *inner.screen.lock().unwrap();
        let cur_sgen = *inner.surface_gen.lock().unwrap();
        if gen < cur_sgen {
            // Obsolete attempt (a newer transition already converged or is
            // being attempted): never rewind the generation.
            return Err(format!("stale rebind gen={gen} current={cur_sgen}"));
        }
        // Packed struct: copy fields to locals before use (no field borrows).
        let (bw, bh) = {
            let p = inner.broker.screen();
            (p.width, p.height)
        };
        log::info!(
            "anland.rotate sgen={gen} begin old={old_w}x{old_h} new={w}x{h} ptr={:p} epoch={} broker={bw}x{bh}",
            window,
            inner.surface_epoch.load(Ordering::Acquire),
        );
        // No frame is in flight: this runs between render-loop iterations.
        teardown_generation(inner);
        // Only the held spare is dequeued and may be cancelled.
        if let Ok(mut spare) = inner.spare.lock() {
            if let Some(Spare { anb, fence }) = spare.take() {
                unsafe { inner.anw.cancel(window, anb, fence) };
            }
        }
        // Collected slots are QUEUED, not owned/dequeued: cancelling them
        // violates BufferQueue's ownership contract. Only the spare is ours.
        inner.buffers.lock().unwrap().clear();
        // Publish the new size before touching the queue: any producer hello
        // from here on (reconnect, fresh KWin, wrapper relaunch) observes
        // the current geometry. Plasma scale is untouched (still governed
        // by kwinoutputconfig, synced on the resize path as before).
        inner.broker.set_screen(ScreenInfo {
            width: w,
            height: h,
            format: PIXEL_FORMAT_RGBA_8888,
            refresh: inner.refresh_mhz.load(Ordering::Acquire),
        });
        let old_transform = inner.buffer_transform.load(Ordering::Acquire);
        let transform = set_window_geometry(
            window,
            &inner.anw,
            w,
            h,
            Some((old_w, old_h, old_transform)),
        )?;
        inner.buffer_transform.store(transform, Ordering::Release);
        inner.transform_mismatches.store(0, Ordering::Release);
        let requested_ubwc =
            request_buffer_usage(&inner.anw, window, want_ubwc(inner.software_gl), "rebind");
        let min_undequeued = unsafe { inner.anw.query_min_undequeued(window) }
            .map_err(|e| format!("ANativeWindow query min-undequeued after resize: {e}"))?;
        let total = window_buffer_count(
            min_undequeued,
            inner.external_display.load(Ordering::Acquire),
        );
        let r = unsafe { inner.anw.set_buffer_count(window, total) };
        if r != 0 {
            return Err(format!("ANativeWindow_setBufferCount({total}) failed: {r}"));
        }
        // Fresh slots for the new geometry (old handles are all returned
        // above; a failed collect leaves the failure pending so the next
        // event retries with the producer waiting in fallback).
        collect_buffers(inner, total, w, h, requested_ubwc)
            .map_err(|e| format!("collect after resize to {w}x{h}: {e}"))?;
        *inner.screen.lock().unwrap() = (w, h);
        *inner.surface_gen.lock().unwrap() = gen;
        *inner.last_pointer.lock().unwrap() = None;
        *inner.finger_axes.lock().unwrap() = 0;
        *inner.ready_surface_gen.lock().unwrap() = None;
        *inner.motion_logged_gen.lock().unwrap() = 0;
        deposit_generation(inner).map_err(|e| format!("re-deposit generation: {e}"))?;
        kick(inner, CONNECT_BURST_MS);
        let bufs = inner.buffers.lock().map(|b| b.len()).unwrap_or(0);
        log::info!(
            "anland.rotate sgen={gen} bound bufs={bufs} screen={w}x{h}; awaiting producer attach + first frame"
        );
        Ok(gen)
    }

    /// Permanently stop the session. Unlike [`Self::suspend_surface`], this
    /// also tears down the persistent broker/listener. Normal Android
    /// suspend/resume must never call this method.
    pub fn stop(mut self) {
        self.suspend_surface();
        let inner = self.inner.clone();
        inner.running.store(false, Ordering::Release);
        if let Some(h) = self.broker_thread.take() {
            inner.broker_stop.store(true, Ordering::Release);
            inner.broker.wake();
            join_surface_thread(h, "broker");
        }
        if let Some(h) = self.damage_thread.take() {
            // Any datagram ends its wait.
            let _ = std::os::unix::net::UnixDatagram::unbound()
                .and_then(|socket| socket.send_to(&[0], &self.damage_socket));
            join_surface_thread(h, "damage");
        }
        let (q, f, b, fb) = (
            inner.frames_queued.load(Ordering::Relaxed),
            inner.frames_fenced.load(Ordering::Relaxed),
            inner.frames_bare.load(Ordering::Relaxed),
            inner.fallback_count.load(Ordering::Relaxed),
        );
        log::info!("anland.session=stop queued={q} fenced={f} bare={b} fallbacks={fb}");
    }
}

/// Clean up a session whose surface was configured but whose persistent
/// session could not finish starting. This path is only used before a fully
/// constructed [`AnlandSession`] is returned, so it may stop the session
/// state outright. It mirrors the normal surface teardown ordering: workers
/// are absent, the generation is withdrawn before the native window is
/// released, and any detached handshake waiter observes `running=false`.
fn cleanup_failed_session(inner: &Arc<Inner>) {
    inner.running.store(false, Ordering::Release);
    inner.window_live.store(false, Ordering::Release);
    inner.broker_stop.store(true, Ordering::Release);
    inner.broker.wake();
    inner.rebind_active.store(false, Ordering::Release);
    inner.rebind_request.lock().unwrap().take();
    if let Ok(mut vsync) = inner.vsync.lock() {
        if let Some(pump) = vsync.take() {
            pump.stop();
        }
    }
    if let Some(window) = current_window(inner) {
        if let Ok(mut spare) = inner.spare.lock() {
            if let Some(Spare { anb, fence }) = spare.take() {
                unsafe { inner.anw.cancel(window, anb, fence) };
            }
        }
    }
    teardown_generation(inner);
    inner.buffers.lock().unwrap().clear();
    *inner.surface_gen.lock().unwrap() = 0;
    *inner.ready_surface_gen.lock().unwrap() = None;
    *inner.last_pointer.lock().unwrap() = None;
    *inner.finger_axes.lock().unwrap() = 0;
    release_window(inner);
    inner.surface_epoch.store(0, Ordering::Release);
}

/// Surface-bound threads are joined rather than detached. A detached render
/// worker could retain an old `ANativeWindow*` past Android's destruction of
/// the surface, which is never an acceptable recovery strategy.
fn join_surface_thread(handle: JoinHandle<()>, what: &str) {
    if let Err(error) = handle.join() {
        log::error!("anland.{what} thread panicked while stopping: {error:?}");
    }
}

/// One pass of rotating through the window slots to collect producer dma-bufs.
/// Returns `(slots, ubwc_verified)`. When `requested_ubwc` is true and any
/// slot fails Qualcomm UBWC verification, returns `(Vec::new(), false)` after
/// returning every dequeued slot so the caller can cleanly switch the queue to
/// linear allocation without mixing UBWC and linear slots.
fn collect_window_slots(
    inner: &Arc<Inner>,
    window: *mut c_void,
    total: usize,
    width: u32,
    height: u32,
    requested_ubwc: bool,
) -> Result<(Vec<SlotInfo>, bool), String> {
    let need_producer = total.saturating_sub(1).max(2);
    let mut found: Vec<SlotInfo> = Vec::new();
    for attempt in 0..total * 4 + 2 {
        if found.len() >= need_producer {
            break;
        }
        let (anb, fence) = unsafe { inner.anw.dequeue(window) }
            .map_err(|r| format!("collect dequeueBuffer failed on attempt {attempt}: {r}"))?;
        let Some((dma_fd, stride_px, bw, bh, usage)) = (unsafe { AnwApi::buffer_dma_info(anb) })
        else {
            unsafe { inner.anw.cancel(window, anb, fence) };
            continue;
        };
        if bw != width as i32 || bh != height as i32 {
            unsafe { inner.anw.cancel(window, anb, fence) };
            return Err(format!(
                "buffer geometry {bw}x{bh} differs from requested {width}x{height}"
            ));
        }
        // Dedup by slot pointer (stable per queue slot).
        if found.iter().any(|s: &SlotInfo| s.anb == anb) {
            let r = unsafe { inner.anw.queue(window, anb, fence) };
            if r != 0 {
                return Err(format!("collect duplicate queueBuffer failed: {r}"));
            }
            continue;
        }
        let fd_size = sys::dmabuf_size(dma_fd);
        let modifier = classify_rgba8888_buffer_modifier(
            bw as u32,
            bh as u32,
            stride_px as u32,
            fd_size,
            usage,
            requested_ubwc,
        );
        // Duplicate while the handle is still ours. Forward any pending
        // acquire fence with this unchanged buffer, without blocking.
        // SAFETY: buffer_dma_info checked the native handle and fd. The
        // window keeps the handle live until we return this dequeued buffer.
        let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(dma_fd) }.try_clone_to_owned();
        let r = unsafe { inner.anw.queue(window, anb, fence) };
        if r != 0 {
            return Err(format!("collect queueBuffer failed: {r}"));
        }
        if requested_ubwc && modifier != DRM_FORMAT_MOD_QCOM_COMPRESSED {
            log::warn!(
                "anland.ubwc slot verification failed ({bw}x{bh} stride_px={stride_px} fd_size={fd_size:?} expected={:?} usage=0x{usage:x}); falling back to linear",
                ubwc_rgba8888_expected_size(bw as u32, bh as u32, stride_px as u32)
            );
            return Ok((Vec::new(), false));
        }
        if modifier != DRM_FORMAT_MOD_QCOM_COMPRESSED
            && found.is_empty()
            && fd_size.is_some()
            && fd_size < mesa_linear_rgba8888_size(bh as u32, stride_px as u32)
        {
            log::warn!(
                "anland.collect buffer too small for Mesa: {bw}x{bh} stride_px={stride_px} fd_size={fd_size:?} usage=0x{usage:x}"
            );
        }
        let fd = fd.map_err(|e| format!("collect dup dma-buf: {e}"))?;
        let info = BufInfo {
            stride: (stride_px as u32).wrapping_mul(4),
            width: bw as u32,
            height: bh as u32,
            format: PIXEL_FORMAT_RGBA_8888,
            modifier,
            offset: 0,
        };
        log::info!(
            "anland.collect buf[{}]: {}x{} stride_px={} fd={} fd_size={:?} usage=0x{:x} mod=0x{:x}",
            found.len(),
            bw,
            bh,
            stride_px,
            fd.as_raw_fd(),
            fd_size,
            usage,
            modifier
        );
        found.push(SlotInfo { anb, fd, info });
    }
    if found.len() < need_producer {
        return Err(format!(
            "collect_buffers: only {}/{} producer slots (need {})",
            found.len(),
            total,
            need_producer
        ));
    }
    Ok((found, requested_ubwc))
}

/// Side of a buffer nothing is drawn into.
const TINY_BUFFER: i32 = 64;

/// Hold one slot dequeued as the stop-time spare: with it in our hands,
/// stop() can always cancelBuffer to unblock a stuck dequeue. It never
/// reaches the producer and is never queued mid-run, so it is allocated tiny
/// (a full one is ~32 MB at 3392x2400); taken before the producer's slots,
/// it cannot be one of those.
fn take_spare(anw: &AnwApi, window: *mut c_void, width: u32, height: u32) -> Option<Spare> {
    let geometry =
        |w, h| unsafe { anw::set_buffers_geometry(window, anw, w, h, anw::FORMAT_RGBA_8888) };
    geometry(TINY_BUFFER, TINY_BUFFER);
    let spare = unsafe { anw.dequeue(window) };
    geometry(width as i32, height as i32);
    match spare {
        Ok((anb, fence)) => Some(Spare { anb, fence }),
        Err(r) => {
            log::warn!("anland.collect no spare slot available ({r}); stop may block briefly");
            None
        }
    }
}

/// Dequeue/rotate all window slots, dup their dma-buf fds, and hold one
/// spare dequeued (in our hands, never queued) for stop-time unblocking.
fn collect_buffers(
    inner: &Arc<Inner>,
    total: usize,
    width: u32,
    height: u32,
    requested_ubwc: bool,
) -> Result<(), String> {
    let Some(window) = current_window(inner) else {
        return Err("cannot collect buffers without an Android surface".into());
    };
    // The window's size; its buffers may be a quarter turn from it.
    let (width, height) = pre_rotated_size(
        width,
        height,
        inner.buffer_transform.load(Ordering::Acquire),
    );
    let spare = take_spare(&inner.anw, window, width, height);
    let collected = (|| {
        let (slots, compressed) =
            collect_window_slots(inner, window, total, width, height, requested_ubwc)?;
        if compressed || !requested_ubwc {
            return Ok((slots, compressed));
        }
        UBWC_FALLBACK_LINEAR.store(true, Ordering::Release);
        request_buffer_usage(&inner.anw, window, false, "fallback");
        let r = unsafe { inner.anw.set_buffer_count(window, total) };
        if r != 0 {
            return Err(format!(
                "ANativeWindow_setBufferCount({total}) linear fallback failed: {r}"
            ));
        }
        collect_window_slots(inner, window, total, width, height, false)
    })();
    let (found, ubwc_active) = match collected {
        Ok(collected) => collected,
        Err(error) => {
            if let Some(Spare { anb, fence }) = spare {
                unsafe { inner.anw.cancel(window, anb, fence) };
            }
            return Err(error);
        }
    };
    inner.ubwc_active.store(ubwc_active, Ordering::Release);
    log::info!(
        "anland.ubwc active={ubwc_active} bufs={} size={}x{}",
        found.len(),
        width,
        height
    );
    *inner.buffers.lock().unwrap() = found;
    *inner.spare.lock().unwrap() = spare;
    Ok(())
}

/// Build fresh connection fds, install the generation, deposit producer ends
/// at the broker, and spawn the one-shot BUFS_READY waiter.
fn deposit_generation(inner: &Arc<Inner>) -> Result<(), String> {
    let buf_ready = sys::make_eventfd().map_err(|e| format!("eventfd: {e}"))?;
    let (fence_read, fence_write) =
        sys::socketpair(true).map_err(|e| format!("fence socketpair: {e}"))?;
    let (data_ours, data_theirs) =
        sys::socketpair(true).map_err(|e| format!("data socketpair: {e}"))?;
    // Input is sent from the UI thread. A compositor that stopped reading for
    // so long that its buffer is full must not stop Android's side too.
    sys::set_send_timeout(&data_ours, INPUT_SEND_TIMEOUT)
        .map_err(|e| format!("data socket: {e}"))?;
    let (audio_ours, audio_theirs) =
        sys::socketpair(false).map_err(|e| format!("audio socketpair: {e}"))?;
    let (shm_fd, shm_ptr) = sys::make_shm_index().map_err(|e| format!("shm index: {e}"))?;
    // The broker owns independent masters for its per-pickup dup()s. Copied
    // before the generation is installed: one without a deposit never connects.
    let (buf_ready_dup, shm_dup) = match (dup_owned(&buf_ready), dup_owned(&shm_fd)) {
        (Ok(buf_ready), Ok(shm)) => (buf_ready, shm),
        (Err(e), _) | (_, Err(e)) => {
            sys::munmap_index(shm_ptr);
            return Err(format!("dup generation fds: {e}"));
        }
    };
    let id = {
        let mut next = inner.next_gen.lock().unwrap();
        let id = *next;
        *next += 1;
        id
    };
    {
        let _guard = inner.io_lock.lock().unwrap();
        let mut gen = inner.gen.lock().unwrap();
        *gen = Some(ActiveGen {
            id,
            buf_ready,
            fence_read: Arc::new(fence_read),
            data: data_ours,
            _shm_fd: shm_fd,
            shm_ptr: shm_ptr as usize,
            _audio: audio_ours,
        });
    }
    let deposit = Deposit {
        generation: id,
        fds: [
            buf_ready_dup,
            fence_write,
            data_theirs,
            shm_dup,
            audio_theirs,
        ],
    };
    // One-shot waiter: on producer attach, push the dma-buf set.
    let waiter_inner = inner.clone();
    let attach_rx = inner.broker.subscribe_attach();
    // Subscribe BEFORE publishing: pickup can happen immediately on reconnect.
    inner.broker.deposit(deposit);
    thread::Builder::new()
        .name(format!("anland-handshake-{id}"))
        .spawn(move || handshake_waiter(waiter_inner, id, attach_rx))
        .map_err(|e| format!("spawn handshake waiter: {e}"))?;
    log::info!("anland.session deposit generation={id}");
    Ok(())
}

/// Close generation masters + unmap. Caller must hold no other locks.
fn teardown_generation(inner: &Arc<Inner>) {
    inner.broker.withdraw();
    *inner.connected_gen.lock().unwrap() = None;
    let _guard = inner.io_lock.lock().unwrap();
    let mut gen = inner.gen.lock().unwrap();
    if let Some(g) = gen.take() {
        // Polling threads can still hold socket references. Shutdown wakes
        // them and the producer even on an idle desktop.
        unsafe {
            libc::shutdown(g.data.as_raw_fd(), libc::SHUT_RDWR);
            libc::shutdown(g.fence_read.as_raw_fd(), libc::SHUT_RDWR);
            libc::shutdown(g._audio.as_raw_fd(), libc::SHUT_RDWR);
        }
        sys::munmap_index(g.shm_ptr as *mut u32);
        // OwnedFds drop here (under io_lock, so no select/send races).
    }
    // Their releases have nowhere to go until the next connection. Left held,
    // these would keep `interactive` true. Under gen, so no sender can still
    // add one after.
    let held = std::mem::take(&mut *inner.held_inputs.lock().unwrap());
    inner.undelivered_releases.lock().unwrap().extend(held);
}

/// Drop to fallback and immediately re-deposit (reference `enter_fallback`).
/// Whether KWin should be producing frames. After a planned stop (a system
/// update, Retry Plasma) or a crash the producer is gone; the stop is logged
/// by `launch`, so the stall it causes here is no warning of its own.
fn producer_expected() -> bool {
    crate::android::guest::launch::is_running()
}

fn enter_fallback(inner: &Arc<Inner>, expected: u64, reason: &str) {
    let _transition = inner.transition_lock.lock().unwrap();
    if inner.rebind_active.load(Ordering::Acquire) {
        // A rotation rebind owns the next generation (teardown + deposit):
        // a concurrent fallback must not withdraw it or deposit a spare.
        log::info!("anland.fallback suppressed during surface rebind reason={reason}");
        return;
    }
    if inner.gen.lock().unwrap().as_ref().map(|g| g.id) != Some(expected) {
        return; // An old failed operation cannot tear down its replacement.
    }
    let was_connected = *inner.connected_gen.lock().unwrap() == Some(expected)
        || reason.contains("BUFS_READY")
        || reason.contains("display transform");
    let never_presented = inner.ready_surface_gen.lock().unwrap().is_none();
    let fallback_ubwc = was_connected
        && never_presented
        && inner.ubwc_active.load(Ordering::Acquire)
        && !UBWC_FALLBACK_LINEAR.swap(true, Ordering::AcqRel);
    inner.fallback_count.fetch_add(1, Ordering::Relaxed);
    if producer_expected() {
        log::warn!("anland.fallback reason={reason}");
    } else {
        log::info!("anland.fallback reason={reason} (no desktop session)");
    }
    teardown_generation(inner);
    // The producer went away or stalled: a restarted KWin that never sends
    // hints gets the sampler back, and its first hint stands it down again.
    // Silence from a running KWin stays live on purpose: a static screen sends
    // none, and a busy client must not then hold full rate.
    DAMAGE_LIVE.store(false, Ordering::Release);
    if inner.running.load(Ordering::Acquire) && inner.window_live.load(Ordering::Acquire) {
        if fallback_ubwc {
            log::warn!(
                "anland.ubwc producer rejected UBWC buffers ({reason}); rebinding to linear fallback"
            );
            let (w, h) = *inner.screen.lock().unwrap();
            let sgen = *inner.surface_gen.lock().unwrap();
            let mut request = inner.rebind_request.lock().unwrap();
            if request.is_none() {
                inner.rebind_active.store(true, Ordering::Release);
                *request = Some((w, h, sgen));
            }
            drop(request);
            kick(inner, CONNECT_BURST_MS);
            return;
        }
        if let Err(e) = deposit_generation(inner) {
            log::error!("anland.fallback re-deposit failed: {e}");
            retry_deposit(inner.clone());
        }
    }
}

/// Without a deposit no producer can connect and the screen stays frozen. The
/// usual cause, too many open files, passes: try again for a while.
fn retry_deposit(inner: Arc<Inner>) {
    let retry = move || {
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(500));
            let _transition = inner.transition_lock.lock().unwrap();
            if !inner.running.load(Ordering::Acquire)
                || !inner.window_live.load(Ordering::Acquire)
                || inner.rebind_active.load(Ordering::Acquire)
                || inner.gen.lock().unwrap().is_some()
            {
                return; // Stopped, or a rebind deposits the next generation.
            }
            match deposit_generation(&inner) {
                Ok(()) => return,
                Err(e) => log::warn!("anland.fallback re-deposit retry failed: {e}"),
            }
        }
    };
    if let Err(e) = thread::Builder::new()
        .name("anland-redeposit".into())
        .spawn(retry)
    {
        log::error!("anland.fallback re-deposit retry thread: {e}");
    }
}

fn handshake_waiter(inner: Arc<Inner>, generation: u64, attach_rx: mpsc::Receiver<u64>) {
    // Wait for the broker to serve our generation (producer picked up fds).
    loop {
        if !inner.running.load(Ordering::Acquire) || !inner.window_live.load(Ordering::Acquire) {
            return;
        }
        match attach_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(gen) if gen == generation => break,
            Ok(_) => continue, // stale/other generation
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Still current? Otherwise exit.
                let cur = inner.gen.lock().unwrap().as_ref().map(|g| g.id);
                if cur != Some(generation) {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
    // Push BUFS_READY: header + infos, fds as SCM_RIGHTS, then infos bytes.
    let _guard = inner.io_lock.lock().unwrap();
    let gen_guard = inner.gen.lock().unwrap();
    let Some(gen) = gen_guard.as_ref() else {
        return;
    };
    if gen.id != generation {
        return;
    }
    let buffers = inner.buffers.lock().unwrap();
    if buffers.is_empty() {
        return;
    }
    let count = buffers.len().min(MAX_BUFS) as u32;
    let mut hdr = [0u8; 8];
    hdr[0..4].copy_from_slice(&DATA_MSG_BUFS_READY.to_ne_bytes());
    hdr[4..8].copy_from_slice(&(count * 28).to_ne_bytes());
    let fds: Vec<i32> = buffers
        .iter()
        .take(count as usize)
        .map(|s| s.fd.as_raw_fd())
        .collect();
    // SAFETY: wire bytes for packed structs via raw copy.
    let infos: Vec<u8> = {
        let mut v = Vec::with_capacity(count as usize * 28);
        for s in buffers.iter().take(count as usize) {
            let bytes: &[u8; 28] = unsafe { &*(&s.info as *const BufInfo as *const [u8; 28]) };
            v.extend_from_slice(bytes);
        }
        v
    };
    drop(buffers);
    if sys::send_fds(&gen.data, &hdr, &fds).is_err() {
        drop(gen_guard);
        drop(_guard);
        enter_fallback(&inner, generation, "BUFS_READY send failed");
        return;
    }
    if sys::send_all(&gen.data, &infos).is_err() {
        drop(gen_guard);
        drop(_guard);
        enter_fallback(&inner, generation, "BUFS_READY infos send failed");
        return;
    }
    // The rotation these buffers are rendered with, before anything else:
    // KWin applies it together with their size.
    let transform = display_transform(inner.buffer_transform.load(Ordering::Acquire));
    if send_display_event(&gen.data, INPUT_TYPE_DISPLAY_TRANSFORM, transform).is_err() {
        drop(gen_guard);
        drop(_guard);
        enter_fallback(&inner, generation, "display transform send failed");
        return;
    }
    *inner.connected_gen.lock().unwrap() = Some(generation);
    inner.connected_ns.store(sys::now_ns(), Ordering::Release);
    // Connect burst: the producer's first frames (window mapping) present at
    // full rate even before any input arrives.
    kick(&inner, CONNECT_BURST_MS);
    let sgen = *inner.surface_gen.lock().unwrap();
    log::info!(
        "anland.session=connected generation={generation} sgen={sgen} bufs={count} transform={transform}"
    );
    // Seed the producer's render-loop pacing with the live display rate.
    let _ = send_display_refresh(&gen.data, inner.refresh_mhz.load(Ordering::Acquire));
    // Still under `io_lock`, so no new press can come before them. A restarted
    // KWin has none of them down, and a release alone is harmless to it.
    let mut undelivered = inner.undelivered_releases.lock().unwrap();
    if !undelivered.is_empty() {
        undelivered.retain(|&(kind, code)| {
            send_input_event(&gen.data, &release_event(kind, code)).is_err()
        });
        let _ = send_input_event(&gen.data, &InputEvent::touch_frame());
    }
}

/// One of the display messages that ride the input framing, with a single
/// `u32` payload. Caller holds `io_lock`.
fn send_display_event(data: &OwnedFd, ev_type: u32, value: u32) -> std::io::Result<()> {
    let mut wire = [0u8; 8 + 20];
    wire[0..4].copy_from_slice(&DATA_MSG_INPUT_EVENT.to_ne_bytes());
    wire[4..8].copy_from_slice(&20u32.to_ne_bytes());
    wire[8..12].copy_from_slice(&ev_type.to_ne_bytes());
    wire[12..16].copy_from_slice(&value.to_ne_bytes());
    sys::send_all(data, &wire)
}

/// DISPLAY_REFRESH: KWin's Anland backend applies it to its RenderLoop and
/// OutputMode (what Plasma's display settings report). Caller holds `io_lock`.
fn send_display_refresh(data: &OwnedFd, refresh_mhz: u32) -> std::io::Result<()> {
    send_display_event(data, INPUT_TYPE_DISPLAY_REFRESH, refresh_mhz)
}

/// How often the window's transform hint is compared with the transform in
/// use, and how many checks in a row must disagree before the buffers are
/// rebuilt. A rotation changes the hint a moment before it resizes the
/// window; that resize rebinds anyway, and must not be preceded by a rebind
/// of the old size.
const TRANSFORM_CHECK_NS: u64 = 400_000_000;
const TRANSFORM_MISMATCH_CHECKS: u32 = 2;

/// Rebuild the buffers when the display turned without resizing the window
/// (portrait to reversed portrait), or when the hint arrived after the last
/// rebind. Until then SurfaceFlinger rotates the frames itself, so nothing
/// shows wrong. Render thread only.
fn follow_transform_hint(inner: &Arc<Inner>, now: u64) {
    let last = inner.transform_checked_ns.load(Ordering::Relaxed);
    if now.saturating_sub(last) < TRANSFORM_CHECK_NS {
        return;
    }
    inner.transform_checked_ns.store(now, Ordering::Relaxed);
    let Some(window) = current_window(inner) else {
        return;
    };
    let current = inner.buffer_transform.load(Ordering::Acquire);
    let (w, h) = *inner.screen.lock().unwrap();
    let settled = !inner.rebind_active.load(Ordering::Acquire)
        && inner.ready_surface_gen.lock().unwrap().is_some()
        && unsafe {
            (
                anw::get_width(window, &inner.anw),
                anw::get_height(window, &inner.anw),
            )
        } == (w as i32, h as i32);
    let wanted = wanted_buffer_transform(unsafe { inner.anw.transform_hint(window) });
    if !settled || wanted == current {
        inner.transform_mismatches.store(0, Ordering::Relaxed);
        return;
    }
    if inner.transform_mismatches.fetch_add(1, Ordering::Relaxed) + 1 < TRANSFORM_MISMATCH_CHECKS {
        return;
    }
    inner.transform_mismatches.store(0, Ordering::Relaxed);
    let sgen = *inner.surface_gen.lock().unwrap();
    let mut request = inner.rebind_request.lock().unwrap();
    if request.is_none() {
        inner.rebind_active.store(true, Ordering::Release);
        *request = Some((w, h, sgen));
        log::info!(
            "anland.geometry buffer transform {current} -> {wanted}: rebuilding window queue (sgen={sgen})"
        );
    }
}

/// Follow a peak-refresh setting changed while the session runs: adopt the
/// display-mode target re-resolved at the latest high-refresh request as the
/// advertised output rate, for new producers (broker screen info) and for the
/// connected KWin (DISPLAY_REFRESH). Only the peak target counts: the content
/// mode's even-cadence rate comes and goes with input over a playing video,
/// and KWin rebuilds its output mode on every DISPLAY_REFRESH. Render thread
/// only.
fn follow_refresh_target(inner: &Arc<Inner>, vsync: &sys::VsyncGate, external_display: bool) {
    let Some(target) = crate::android::utils::display_mode_request::peak_target_millihz() else {
        return;
    };
    let current = inner.refresh_mhz.load(Ordering::Acquire);
    if target == current || (!external_display && target.abs_diff(current) < 500) {
        return;
    }
    inner.refresh_mhz.store(target, Ordering::Release);
    vsync.set_refresh_millihz(target);
    let (w, h) = *inner.screen.lock().unwrap();
    inner.broker.set_screen(ScreenInfo {
        width: w,
        height: h,
        format: PIXEL_FORMAT_RGBA_8888,
        refresh: target,
    });
    let _guard = inner.io_lock.lock().unwrap();
    let gen = inner.gen.lock().unwrap();
    let sent = match gen.as_ref() {
        Some(g) if inner.connected_gen.lock().unwrap().as_ref() == Some(&g.id) => {
            send_display_refresh(&g.data, target).is_ok()
        }
        // Not connected: the next BUFS_READY handshake seeds the new rate.
        _ => false,
    };
    drop(gen);
    drop(_guard);
    log::info!("anland.refresh output rate {current} -> {target} mHz (sent_to_kwin={sent})");
}

/// Host path of the KWin damage-hint socket (guest `/tmp/anland/damage.sock`
/// through the same bind as the broker socket).
fn damage_socket_path(broker_socket: &std::path::Path) -> std::path::PathBuf {
    broker_socket.with_file_name("damage.sock")
}

/// Bind the damage-hint socket and start its listener. Failure is logged and
/// tolerated: without hints the session keeps input/heartbeat pacing.
fn spawn_damage_listener(
    inner: &Arc<Inner>,
    broker_socket: &std::path::Path,
) -> Option<JoinHandle<()>> {
    let path = damage_socket_path(broker_socket);
    let _ = std::fs::remove_file(&path);
    let socket = match std::os::unix::net::UnixDatagram::bind(&path) {
        Ok(socket) => socket,
        Err(error) => {
            log::warn!(
                "anland.damage listener unavailable ({}): {error}",
                path.display()
            );
            return None;
        }
    };
    // Stopping sends a datagram. This is for one that found no socket.
    if let Err(error) = socket.set_read_timeout(Some(Duration::from_secs(30))) {
        log::warn!("anland.damage listener timeout setup failed: {error}");
        return None;
    }
    let inner = inner.clone();
    thread::Builder::new()
        .name("anland-damage".into())
        .spawn(move || damage_listener(inner, socket))
        .map_err(|error| log::warn!("anland.damage listener thread failed: {error}"))
        .ok()
}

/// KWin damage hints (guest preload `anland-damage.so`): KWin asked for a
/// repaint of real scene content. Grant a short presentation burst so the
/// next vsync tick selects; continuous animations keep re-hinting each frame.
/// Hints inside a burst present on the vsync grid. The first hint after the
/// loop went idle also wakes it: while idle it sleeps with display ticks
/// disarmed, so an unwoken burst expired unseen and a client that paces to
/// frame callbacks (it only commits after the previous frame was presented)
/// fell back to the 1 Hz heartbeat.
fn damage_listener(inner: Arc<Inner>, socket: std::os::unix::net::UnixDatagram) {
    log::info!("anland.damage listener started");
    let mut batch = tuning_value("batch_damage") != Some(0);
    let mut hints: u64 = 0;
    let mut wakes: u64 = 0;
    let mut log_ns: u64 = 0;
    let mut recv_failures: u64 = 0;
    while inner.running.load(Ordering::Acquire) {
        let received = if batch {
            sys::recv_damage(&socket)
        } else {
            socket.recv(&mut [0u8; 1]).map(|_| 1)
        };
        let count = match received {
            Ok(count) => {
                recv_failures = 0;
                DAMAGE_LIVE.store(true, Ordering::Release);
                count
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        // Thawing from Android's cached-app freezer: a recv
                        // with SO_RCVTIMEO is never restarted.
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) if batch => {
                log::warn!("anland.damage batch receive unavailable: {error}, using recv");
                batch = false;
                continue;
            }
            Err(error) => {
                DAMAGE_LIVE.store(false, Ordering::Release);
                // Never give up: without hints, frame-callback clients drop
                // to the idle heartbeat for the rest of the session.
                // Logged once per error streak: a dead socket must not
                // flood the diagnostics log at 10 lines a second.
                recv_failures += 1;
                if recv_failures == 1 || recv_failures.is_multiple_of(600) {
                    log::warn!("anland.damage recv failed x{recv_failures} (retrying): {error}");
                }
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if hints == 0 {
            log::info!("anland.damage first KWin damage hint received");
        }
        hints += count;
        sys::trace::counter(c"anland.damageHints", hints as i64);
        inner.damage_hints.fetch_add(count, Ordering::Relaxed);
        // A pending hint already guarantees a select. Only the first
        // notification needs to arm the gate. A hint racing a select either
        // precedes its clear (covered) or observes false and arms anew.
        if inner.damage_pending.swap(true, Ordering::AcqRel) {
            continue;
        }
        sys::trace::counter(c"anland.damageBatches", hints as i64);
        let now = sys::now_ns();
        let until = now.wrapping_add(DAMAGE_BURST_NS);
        // A fresh clock: the loop may have seen the burst lapse since `now`.
        if sys::extend_demand_until(&inner.demand_until_ns, until) {
            wakes += 1;
            let _ = sys::eventfd_write(&inner.wake, 1);
        }
        if now.wrapping_sub(log_ns) >= 10_000_000_000 {
            log::info!("anland.damage hints={hints} idle_wakes={wakes}");
            log_ns = now;
        }
    }
    DAMAGE_LIVE.store(false, Ordering::Release);
    log::info!("anland.damage listener stopped hints={hints}");
}

fn render_loop(inner: Arc<Inner>) {
    crate::android::utils::frame_pacing::prioritize_current_render_thread();
    log::info!("anland.render thread started");
    // Retain the fence socket for the life of the generation. Teardown can
    // still shut it down while the render thread is waiting on it.
    let mut cur_gen: u64 = 0;
    let mut cur_fence: Option<Arc<OwnedFd>> = None;
    let mut idle_logged = false;
    let external_display = inner.external_display.load(Ordering::Acquire);
    // Thread-local dups keep the pacing fds valid outside the vsync lock.
    let (tick, wake, vsync_gate) = {
        let vsync = inner.vsync.lock().unwrap();
        let Some(pump) = vsync.as_ref() else {
            log::error!("anland.render no vsync pump; stopping (no silent free-spin)");
            return;
        };
        match (dup_owned(pump.tick_fd()), dup_owned(&inner.wake)) {
            (Ok(t), Ok(w)) => (t, w, pump.gate()),
            _ => {
                log::error!("anland.render pacing dup failed; stopping");
                return;
            }
        }
    };
    let input_flush = match dup_owned(&inner.input_flush) {
        Ok(fd) => fd,
        Err(error) => {
            log::error!("anland.render input eventfd dup failed ({error}); stopping");
            return;
        }
    };
    let input_wait = |config: &str| {
        parse_tuning(config, "input_wait_us")
            .map_or(INPUT_BATCH_WAIT_NS, |us| us.clamp(0, 5000) as u64 * 1000)
    };
    let config = read_tuning();
    let mut input_wait_ns = input_wait(&config);
    let mut futex_ok = true;
    let mut use_futex = parse_tuning(&config, "input_futex") != Some(0);
    // `idle_select_us` in anland-tuning overrides the panel-rate grid of
    // `sys::idle_select_interval_ns`; re-read once a second so an A/B needs no
    // restart.
    let idle_select_override = |config: &str| {
        parse_tuning(config, "idle_select_us").map(|us| (us.max(0) as u64).saturating_mul(1000))
    };
    let mut idle_select_override_ns = idle_select_override(&config);
    let mut tuning_read_ns = sys::now_ns();
    // `trace=1` in anland-tuning logs each frame's timeline.
    let trace_frames = tuning_value("trace").is_some_and(|v| v != 0);
    // One frame per SurfaceFlinger latch (`latch_pacing=0` turns it off).
    let mut pace_latches = parse_tuning(&config, "latch_pacing") != Some(0);
    // Isolate a predicted latch collision from an observed slot backlog.
    // Both controls leave acquire and completion fence waits intact.
    let mut predict_defer = parse_tuning(&config, "predict_defer") != Some(0);
    let mut use_release_estimate = parse_tuning(&config, "release_estimate") != Some(0);
    let mut pacer = sys::LatchPacer::default();
    let mut select_id = 0_i64;
    let mut frame_seq: u64 = 0;
    // Bounded ring of dup'd GPU render fences so LatchPacer observes exact GPU
    // completion timestamps via SYNC_IOC_FILE_INFO without blocking.
    let mut inflight_fences: std::collections::VecDeque<(u64, u64, OwnedFd)> =
        std::collections::VecDeque::with_capacity(8);
    let mut last_gpu_done_ns: u64 = 0;
    // Maps ANativeWindowBuffer* address -> frame_seq last queued into that slot,
    // for a pacing estimate only. Release proves reuse safety. SF can
    // discard frames, so prev_seq + 1 need not be the displayed successor.
    let mut slot_last_seq: std::collections::HashMap<usize, u64> = std::collections::HashMap::new();
    // Slots cancelled back to BufferQueue with an explicit GPU write fence
    // (skipped frame with accumulated damage); their next dequeue carries that
    // render fence rather than a SurfaceFlinger release fence, so backlogged()
    // must ignore their fence age.
    let mut slot_cancelled: std::collections::HashSet<usize> = std::collections::HashSet::new();
    // A frame start put off to the next tick, and how many were.
    let mut deferred = false;
    let mut defers: u64 = 0;
    // Backlogs drained, and frames queued since the last one.
    let mut drains: u64 = 0;
    let mut frames_since_drain: u32 = 0;
    // Consecutive skips before any UBWC frame has rendered for this surface gen
    // (KWin keeps the channel open with m_bufCount == 0 when importBuffers fails).
    let mut ubwc_pre_ready_skips: u32 = 0;
    // Demand + instrumentation state.
    let mut last_select_ns: u64 = 0;
    // Start and latest rendered frame of the current animation.
    let mut frame_streak: (u64, u64) = (0, 0);
    let mut stats = FrameWindow::new();
    // Temporary gate tracing (demand-tuning build): first decisions + alive.
    let mut iters: u64 = 0;
    let mut selects: u64 = 0;
    let mut alive_ns = sys::now_ns();
    let mut alive_frames: u64 = 0;
    // Per-sink 1 Hz rate limiters (monotonic ns of last log per sink).
    let mut log_stall_ns: u64 = 0;
    let mut log_unknown_ns: u64 = 0;
    let mut log_mismatch_ns: u64 = 0;
    let mut log_gen0_ns: u64 = 0;
    while inner.running.load(Ordering::Acquire) {
        let Some(window) = current_window(&inner) else {
            break;
        };
        if !inner.window_live.load(Ordering::Acquire) {
            break;
        }
        // Resize only between frames: this thread owns all live queue slots.
        let request = inner.rebind_request.lock().unwrap().take();
        if let Some((w, h, sgen)) = request {
            inflight_fences.clear();
            slot_last_seq.clear();
            slot_cancelled.clear();
            pacer.reset();
            ubwc_pre_ready_skips = 0;
            let result = {
                let _transition = inner.transition_lock.lock().unwrap();
                AnlandSession::rebind_surface_inner(&inner, w, h, sgen)
            };
            let failed = result.is_err();
            {
                let mut next = inner.rebind_request.lock().unwrap();
                if let Err(e) = result {
                    log::warn!("anland.rotate sgen={sgen} retry after rebind failure: {e}");
                    if next.is_none() {
                        *next = Some((w, h, sgen));
                    }
                }
                inner.rebind_active.store(next.is_some(), Ordering::Release);
            }
            if failed {
                // Retry without blocking Android's lifecycle/input thread.
                // Drain only when signalled: the eventfd is blocking, and a
                // read after a timeout would stall frames until the next kick.
                if matches!(sys::poll_readable(&wake, 500), Ok(true)) {
                    drain_fd(&wake);
                }
            }
            continue;
        }
        // Snapshot the socket only when the producer generation changes.
        {
            let gen = inner.gen.lock().unwrap();
            let gen_id = gen.as_ref().map_or(0, |g| g.id);
            if gen_id != cur_gen {
                cur_gen = gen_id;
                cur_fence = gen.as_ref().map(|g| Arc::clone(&g.fence_read));
                idle_logged = false;
                inflight_fences.clear();
                slot_last_seq.clear();
                slot_cancelled.clear();
                pacer.reset();
                ubwc_pre_ready_skips = 0;
            }
        }
        // Demand gate: select on every display-vsync tick while the user is
        // active (input bursts, connect/start bursts, self-sustaining busy
        // composites), immediately on kick (input latency), and otherwise at
        // most at the 2Hz heartbeat. Skipped ticks do no dequeue/select at
        // all: KWin stays idle, no GPU work is submitted, no frame is queued.
        if !inner.window_live.load(Ordering::Acquire) {
            break;
        }
        if inner.rebind_active.load(Ordering::Acquire) {
            // A rotation rebind owns the BufferQueue right now: select
            // nothing so no stale-dimension buffer can be presented.
            // SurfaceFlinger holds its last frame until the new
            // generation's first queue lands.
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let now = sys::now_ns();
        let demanding = inner.demand_until_ns.load(Ordering::Acquire) > now
            || inner.damage_pending.load(Ordering::Acquire);
        let timeout_ms = if demanding { 50 } else { 500 };
        let (tick_ready, wake_ready) = match sys::poll_two(&tick, &wake, timeout_ms) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("anland.render pacing poll failed: {e}");
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if tick_ready {
            drain_fd(&tick);
        }
        if wake_ready {
            drain_fd(&wake);
        }
        let now = sys::now_ns();
        let burst = inner.demand_until_ns.load(Ordering::Acquire) > now;
        // An unserved hint outlives its burst: the client that sent it waits
        // for a frame callback and sends no other, so dropping it here would
        // stall the client until the heartbeat. A tick can land after the burst
        // (a frame at the panel's 50 Hz idle rate, or a late vsync).
        let demanding = burst || inner.damage_pending.load(Ordering::Acquire);
        // Display ticks only while presenting at full rate: an idle desktop
        // otherwise woke this thread and the pump on every vsync (144/s)
        // just to skip. The heartbeat below runs off the poll timeout, and a
        // kick selects at once and re-arms the ticks for the next frame.
        vsync_gate.set_armed(demanding || deferred);
        follow_refresh_target(&inner, &vsync_gate, external_display);
        let nominal_period_ns =
            1_000_000_000_000 / u64::from(inner.refresh_mhz.load(Ordering::Acquire).max(1));
        let period_ns = if external_display {
            nominal_period_ns
        } else {
            vsync_gate.live_period_ns(nominal_period_ns)
        };
        let deadline_ns = vsync_gate.deadline_ns();
        let expected_present_ns = vsync_gate.expected_present_ns();
        reap_inflight_gpu_fences(
            &mut inflight_fences,
            &mut pacer,
            now,
            deadline_ns,
            expected_present_ns,
            period_ns,
            &mut stats,
            &mut last_gpu_done_ns,
        );
        follow_transform_hint(&inner, sys::now_ns());
        // Window-level display-mode request follows interactive demand (plus
        // a short hold so bursty input does not flap Android's mode choice),
        // then content that keeps playing by itself.
        {
            use crate::android::utils::display_mode_request::{request, Refresh};
            let peak = if external_display {
                demanding
            } else {
                inner
                    .high_refresh_until_ns
                    .load(Ordering::Acquire)
                    .saturating_add(HIGH_REFRESH_HOLD_NS)
                    > now
            };
            let content =
                !external_display && inner.content_refresh_until_ns.load(Ordering::Acquire) > now;
            request(if peak {
                Refresh::Peak
            } else if content {
                Refresh::Content
            } else {
                Refresh::Released
            });
        }
        if now.wrapping_sub(tuning_read_ns) >= 1_000_000_000 {
            tuning_read_ns = now;
            let config = read_tuning();
            idle_select_override_ns = idle_select_override(&config);
            input_wait_ns = input_wait(&config);
            use_futex = parse_tuning(&config, "input_futex") != Some(0);
            inner.hinted_input_ms.store(
                parse_tuning(&config, "hinted_input_ms")
                    .map_or(HINTED_INPUT_MS, |ms| ms.clamp(50, 1500) as u64),
                Ordering::Relaxed,
            );
            pace_latches = parse_tuning(&config, "latch_pacing") != Some(0);
            predict_defer = parse_tuning(&config, "predict_defer") != Some(0);
            use_release_estimate = parse_tuning(&config, "release_estimate") != Some(0);
            super::flight::poll_triggers();
        }
        let since_last = now.wrapping_sub(last_select_ns);
        // Explicit bursts present every tick. Damage-only demand presents
        // one frame per hint (a 24 fps player got ~89 identical frames/s at
        // 144 Hz), on an even 60 Hz grid where the panel rate has one while
        // nobody interacts.
        let idle_select_interval_ns =
            idle_select_override_ns.unwrap_or_else(|| sys::idle_select_interval_ns(period_ns));
        let paced = inner.full_rate_until_ns.load(Ordering::Acquire) > now
            || (inner.damage_pending.load(Ordering::Acquire)
                && (external_display
                    || since_last >= idle_select_interval_ns
                    || interactive(&inner, now)));
        // A deferred start runs at the next tick, or when none comes.
        let want = wake_ready
            || (tick_ready && ((demanding && paced) || since_last >= HEARTBEAT_NS))
            || (!tick_ready && !wake_ready && !burst && since_last >= HEARTBEAT_NS)
            || (deferred && !wake_ready);
        iters += 1;
        if iters <= 30 {
            log::info!(
                "anland.gate iter={iters} tick={tick_ready} wake={wake_ready} demanding={demanding} since_last_us={} want={want}",
                since_last / 1000
            );
        }
        if now.wrapping_sub(alive_ns) >= 10_000_000_000 {
            let (q, f, b, fb, sk) = (
                inner.frames_queued.load(Ordering::Relaxed),
                inner.frames_fenced.load(Ordering::Relaxed),
                inner.frames_bare.load(Ordering::Relaxed),
                inner.fallback_count.load(Ordering::Relaxed),
                inner.frames_skipped.load(Ordering::Relaxed),
            );
            if q + fb != alive_frames {
                alive_frames = q + fb;
                log::info!(
                    "anland.render alive iters={iters} selects={selects} queued={q} fenced={f} bare={b} skipped={sk} deferred={defers} drained={drains} fallbacks={fb}"
                );
            }
            alive_ns = now;
        }
        if !want {
            stats.skips += 1;
            stats.log(&inner, pacer.present_slips());
            continue;
        }
        // Producer gate: only select once THIS generation completed its
        // handshake (kwin picked up fds + received BUFS_READY, recorded in
        // connected_gen). Selecting earlier signals eventfd into the void
        // and then burns the fence stall budget waiting on a producer that
        // is still booting — every cold boot paid exactly one fallback this
        // way (generation 1 always died ~5s after deposit, long before kwin
        // could render; the working generation was always 2). Generation 0
        // (no producer by design) still flows to the idle path below.
        if cur_gen != 0 && inner.connected_gen.lock().unwrap().as_ref() != Some(&cur_gen) {
            stats.skips += 1;
            stats.log(&inner, pacer.present_slips());
            continue;
        }
        if inner.rebind_active.load(Ordering::Acquire) {
            continue;
        }
        // A frame started now that would finish for the presentation slot the
        // previous frame already takes only queues behind it, and so would
        // every frame after: start it at the next tick instead (`LatchPacer`).
        // Never twice in a row, so a wrong estimate costs one tick.
        if pace_latches
            && predict_defer
            && cur_gen != 0
            && !deferred
            && pacer.should_defer_for_timeline(now, deadline_ns, expected_present_ns, period_ns)
        {
            deferred = true;
            defers += 1;
            sys::trace::counter(c"anland.deferred", defers as i64);
            super::flight::record(super::flight::Kind::Deferred, -1, 0, 0, 0);
            if trace_frames {
                log::info!(
                    "anland.trace defer tick={tick_ready} wake={wake_ready} at={}",
                    (now as i64 - vsync_gate.vsync_ns() as i64) / 1000
                );
            }
            continue;
        }
        deferred = false;
        // Selected: this dequeue hands us the slot KWin will render into.
        // (BufferQueue backpressure still applies when all slots are live.)
        let t_wake_ns = now;
        let (anb, acquire) = match unsafe { inner.anw.dequeue(window) } {
            Ok(v) => v,
            Err(r) => {
                if inner.running.load(Ordering::Acquire) {
                    log::warn!("anland.render dequeue failed: {r}");
                    thread::sleep(Duration::from_millis(100));
                }
                continue;
            }
        };
        if !inner.window_live.load(Ordering::Acquire) {
            unsafe { inner.anw.cancel(window, anb, acquire) };
            break;
        }
        // The surface generation this frame belongs to. A rotation that
        // lands between here and queueBuffer must cancel, never present,
        // a buffer produced for the old dimensions.
        let frame_sgen = *inner.surface_gen.lock().unwrap();
        let t_acquire_ns = sys::now_ns();
        let acquire_ready = acquire
            .as_ref()
            .is_none_or(|fence| matches!(sys::poll_readable(fence, 0), Ok(true)));
        let mut acquire_signal_ns = if acquire_ready {
            acquire
                .as_ref()
                .and_then(|fence| sys::fence_signal_ns(fence.as_raw_fd()))
        } else {
            None
        };
        // Feed the legacy successor heuristic only to the predictor. Never
        // count it as a present or use it as client presentation feedback.
        if let (Some(release_ns), Some(&prev_seq)) =
            (acquire_signal_ns, slot_last_seq.get(&(anb as usize)))
        {
            if use_release_estimate && prev_seq > 0 {
                pacer.estimate_from_release(
                    prev_seq + 1,
                    release_ns,
                    deadline_ns,
                    expected_present_ns,
                    period_ns,
                );
            }
        }
        let was_cancelled = slot_cancelled.remove(&(anb as usize));
        // SurfaceFlinger holding a frame more than it shows: skip this start
        // so it catches up (see `sys::backlogged`). Only at a tick, where the
        // buffer ages are known; only while frames are expected to make
        // their latch, because a load that cannot is a frame behind by
        // design; and not again until every slot has been round once.
        let release_age_ns = acquire.as_ref().and_then(|_| {
            if acquire_ready {
                acquire_signal_ns.map(|at| t_acquire_ns.saturating_sub(at))
            } else {
                Some(0)
            }
        });
        let on_time = pacer.expects_on_time_for_timeline(
            t_acquire_ns,
            deadline_ns,
            expected_present_ns,
            period_ns,
        );
        let trace_age_us = release_age_ns.map_or(-1, |a| (a / 1000) as i64);
        if pace_latches
            && tick_ready
            && !wake_ready
            && !was_cancelled
            && cur_gen != 0
            && frames_since_drain >= 2 * FREE_RUNNING_SLOTS as u32
            && inner.buffers.lock().unwrap().len() >= FREE_RUNNING_SLOTS
            && on_time
            && sys::backlogged(release_age_ns, period_ns)
        {
            let fence = acquire;
            slot_last_seq.remove(&(anb as usize));
            unsafe { inner.anw.cancel(window, anb, fence) };
            deferred = true;
            drains += 1;
            sys::trace::counter(c"anland.drained", drains as i64);
            frames_since_drain = 0;
            super::flight::record(super::flight::Kind::Drained, -1, 0, 0, 0);
            if trace_frames {
                log::info!(
                    "anland.trace drain age={:?} at={}",
                    release_age_ns.map(|a| a / 1000),
                    (t_acquire_ns as i64 - vsync_gate.vsync_ns() as i64) / 1000
                );
            }
            continue;
        }
        if let Some(fence) = acquire {
            // Blocking acquire wait (see ACQUIRE_WAIT_MS). Never queue-back:
            // presenting a buffer SF hasn't released invites KWin to render
            // into scanout-active memory (GPU hang, proven). Cancel instead.
            if !acquire_ready {
                if sys::wait_fence(&fence, ACQUIRE_WAIT_MS).is_err() {
                    stats.stalls += 1;
                    let now = sys::now_ns();
                    if now.wrapping_sub(log_stall_ns) >= 1_000_000_000 {
                        log::warn!(
                            "anland.sink acquire-stall (SF release pending >1s); cancelling"
                        );
                        log_stall_ns = now;
                    }
                    // SurfaceFlinger must still wait on the fence when it reuses
                    // the cancelled slot.
                    slot_last_seq.remove(&(anb as usize));
                    unsafe { inner.anw.cancel(window, anb, Some(fence)) };
                    continue;
                }
                acquire_signal_ns = sys::fence_signal_ns(fence.as_raw_fd());
                if let (Some(release_ns), Some(&prev_seq)) =
                    (acquire_signal_ns, slot_last_seq.get(&(anb as usize)))
                {
                    if use_release_estimate && prev_seq > 0 {
                        pacer.estimate_from_release(
                            prev_seq + 1,
                            release_ns,
                            deadline_ns,
                            expected_present_ns,
                            period_ns,
                        );
                    }
                }
            }
        }
        let t_acq_done_ns = sys::now_ns();
        let acq_us = t_acq_done_ns.wrapping_sub(t_acquire_ns) / 1000;
        if !inner.window_live.load(Ordering::Acquire) {
            unsafe { inner.anw.cancel(window, anb, None) };
            break;
        }
        // Match slot -> producer index.
        let idx = inner
            .buffers
            .lock()
            .unwrap()
            .iter()
            .position(|s| s.anb == anb);
        let Some(idx) = idx else {
            // Unknown slot (e.g. the held spare surfaced, or SF reallocated
            // buffers): CANCEL back to the free pool, never present — it was
            // not rendered by KWin (see ACQUIRE_WAIT_MS invariant).
            let now = sys::now_ns();
            if iters <= 30 || now.wrapping_sub(log_unknown_ns) >= 1_000_000_000 {
                log::info!("anland.sink unknown-slot cancel-back (SF may have reallocated)");
                log_unknown_ns = now;
            }
            super::flight::record(super::flight::Kind::Cancelled, -1, 5, 0, 0);
            unsafe { inner.anw.cancel(window, anb, None) };
            continue;
        };
        let Some(fence) = cur_fence.as_deref() else {
            // Fallback: keep the window alive with unrendered frames.
            unsafe { inner.anw.queue(window, anb, None) };
            if !idle_logged {
                log::info!(
                    "anland.render fallback: presenting unrendered frames until producer connects"
                );
                idle_logged = true;
            } else {
                let now = sys::now_ns();
                if now.wrapping_sub(log_gen0_ns) >= 10_000_000_000 {
                    log::info!("anland.sink gen0-fallback still unconnected");
                    log_gen0_ns = now;
                }
            }
            thread::sleep(Duration::from_millis(16));
            continue;
        };
        {
            let _section = sys::trace::section(c"anland.waitInput");
            wait_for_input_batch(
                &inner,
                &input_flush,
                use_futex,
                &mut futex_ok,
                vsync_gate.vsync_ns(),
                deadline_ns,
                expected_present_ns,
                period_ns,
                &pacer,
                input_wait_ns,
            );
        }
        // select_dmabuf: shm write + eventfd signal under io_lock.
        // t_select spans signal -> render fence: KWin's composite latency.
        let t_select_ns = sys::now_ns();
        sys::trace::counter(
            c"anland.inputAgeUs",
            (t_select_ns.saturating_sub(inner.input_flush_ns.load(Ordering::Acquire)) / 1000)
                .min(1_000_000) as i64,
        );
        let composite = sys::trace::section(c"anland.composite");
        {
            let _guard = inner.io_lock.lock().unwrap();
            let gen = inner.gen.lock().unwrap();
            match gen.as_ref() {
                Some(g) if g.id == cur_gen => {
                    select_id += 1;
                    sys::trace::counter(c"anland.selection", select_id);
                    sys::trace::counter(c"anland.generation", cur_gen as i64);
                    sys::trace::counter(c"anland.slot", idx as i64);
                    // Latest host flush is a lower bound on available input.
                    // It cannot prove which event the guest actually applied.
                    sys::trace::counter(
                        c"anland.selectedBatch",
                        inner.input_batch_id.load(Ordering::Acquire) as i64,
                    );
                    unsafe { *(g.shm_ptr as *mut u32) = idx as u32 };
                    super::flight::record(super::flight::Kind::Select, idx as i64, 0, 0, 0);
                    // KWin renders all damage scheduled so far into this
                    // frame; hints from here on need the next one.
                    inner.damage_pending.store(false, Ordering::Release);
                    if sys::eventfd_write(&g.buf_ready, 1).is_err() {
                        drop(gen);
                        drop(_guard);
                        enter_fallback(&inner, cur_gen, "eventfd signal failed");
                        unsafe { inner.anw.cancel(window, anb, None) };
                        continue;
                    }
                }
                _ => {
                    let now = sys::now_ns();
                    if iters <= 60 || now.wrapping_sub(log_mismatch_ns) >= 1_000_000_000 {
                        log::info!("anland.sink gen-mismatch cancel-back cur={cur_gen}");
                        log_mismatch_ns = now;
                    }
                    super::flight::record(super::flight::Kind::Cancelled, idx as i64, 2, 0, 0);
                    unsafe { inner.anw.cancel(window, anb, None) };
                    continue;
                }
            }
        }
        // refresh_done: poll the retained socket, then non-blocking recvmsg.
        let done = refresh_done(&inner, fence, cur_gen);
        drop(composite);
        let rfence = match done {
            RefreshDone::Skipped(skip_fence) => {
                super::flight::record(super::flight::Kind::Skipped, idx as i64, 0, 0, 0);
                // KWin had no new scene damage to present, so the slot must not
                // be queued. If accumulated damage owed by this buffer still
                // generated GPU writes, pass the completion fence to
                // cancelBuffer so BufferQueue keeps the slot fenced until those
                // writes finish.
                slot_last_seq.remove(&(anb as usize));
                if skip_fence.is_some() {
                    slot_cancelled.insert(anb as usize);
                }
                // cancelBuffer owns the fence fd even when it fails.
                unsafe { inner.anw.cancel(window, anb, skip_fence) };
                sys::trace::counter(c"anland.skippedSelection", select_id);
                inner.frames_skipped.fetch_add(1, Ordering::Relaxed);
                last_select_ns = t_select_ns;
                // KWin leaves the connection open with m_bufCount == 0 when
                // importBuffers() rejects DRM_FORMAT_MOD_QCOM_COMPRESSED, replying
                // REFRESH_DONE_SKIPPED to every select. Detect sustained pre-ready
                // skips on an active UBWC surface and rebind cleanly to linear.
                if inner.ubwc_active.load(Ordering::Acquire)
                    && inner.ready_surface_gen.lock().unwrap().is_none()
                {
                    ubwc_pre_ready_skips = ubwc_pre_ready_skips.saturating_add(1);
                    let connected_at = inner.connected_ns.load(Ordering::Acquire);
                    let since_connect = sys::now_ns().saturating_sub(connected_at);
                    if ubwc_pre_ready_skips >= 12
                        && connected_at != 0
                        && since_connect >= 3_000_000_000
                        && !UBWC_FALLBACK_LINEAR.swap(true, Ordering::AcqRel)
                    {
                        log::warn!(
                            "anland.ubwc producer skipped {ubwc_pre_ready_skips} initial UBWC frames over {} ms; rebinding to linear fallback",
                            since_connect / 1_000_000
                        );
                        remember_ubwc_refusal();
                        let (w, h) = *inner.screen.lock().unwrap();
                        let sgen = *inner.surface_gen.lock().unwrap();
                        let mut req = inner.rebind_request.lock().unwrap();
                        if req.is_none() {
                            inner.rebind_active.store(true, Ordering::Release);
                            *req = Some((w, h, sgen));
                        }
                        drop(req);
                        kick(&inner, CONNECT_BURST_MS);
                    }
                }
                continue;
            }
            RefreshDone::Lost => {
                if producer_expected() {
                    log::warn!(
                        "anland.render fence lost (generation died); buffer cancelled, not presented"
                    );
                } else {
                    log::info!(
                        "anland.render fence lost with no desktop session; buffer cancelled"
                    );
                }
                super::flight::record(super::flight::Kind::Cancelled, idx as i64, 3, 0, 0);
                slot_last_seq.remove(&(anb as usize));
                unsafe { inner.anw.cancel(window, anb, None) };
                continue;
            }
            RefreshDone::Rendered(fd) => fd,
        };
        if !inner.window_live.load(Ordering::Acquire) {
            // A surface suspend may land while a bare/software frame was
            // selected. Return the slot, never queue or mark readiness after
            // the lifecycle has retired this surface generation.
            super::flight::record(super::flight::Kind::Cancelled, idx as i64, 4, 0, 0);
            slot_last_seq.remove(&(anb as usize));
            unsafe { inner.anw.cancel(window, anb, rfence) };
            break;
        }
        selects += 1;
        // Generation fence: a rotation that landed after this frame's
        // dequeue must cancel, never present, a buffer produced for the old
        // dimensions into the newly sized BufferQueue.
        let cur_sgen = *inner.surface_gen.lock().unwrap();
        if inner.rebind_active.load(Ordering::Acquire)
            || !surface_geometry::generation_completion_allowed(frame_sgen, cur_sgen)
        {
            log::info!(
                "anland.render stale-generation cancel-back frame_sgen={frame_sgen} sgen={cur_sgen}"
            );
            super::flight::record(super::flight::Kind::Cancelled, idx as i64, 1, 0, 0);
            slot_last_seq.remove(&(anb as usize));
            unsafe { inner.anw.cancel(window, anb, rfence) };
            continue;
        }
        let t_done_ns = sys::now_ns();
        // Retain a dup of the GPU render fence before queueBuffer consumes it,
        // so LatchPacer observes the actual GPU completion timestamp.
        let gpu_fence_dup = rfence.as_ref().and_then(|fd| fd.try_clone().ok());
        let fenced = rfence.is_some();
        let q = unsafe { inner.anw.queue(window, anb, rfence) };
        if q == 0 {
            let t_q_ns = sys::now_ns();
            super::flight::record(
                super::flight::Kind::Queued,
                idx as i64,
                (t_done_ns.saturating_sub(t_select_ns) / 1000) as i64,
                i64::from(on_time),
                (expected_present_ns as i64 - t_q_ns as i64) / 1000,
            );
        } else {
            super::flight::record(super::flight::Kind::QueueFailed, idx as i64, q as i64, 0, 0);
        }
        if trace_frames {
            let vs = vsync_gate.vsync_ns();
            let rel = |t: u64| (t as i64 - vs as i64) / 1000;
            log::info!(
                "anland.trace tick={tick_ready} wake={wake_ready} wake={} deq={} acq={} sel={} done={} q={} flush={} dl={} ep={} age={trace_age_us} ot={} sd={frames_since_drain} slips={} vs={vs}",
                rel(t_wake_ns),
                rel(t_acquire_ns),
                rel(t_acq_done_ns),
                rel(t_select_ns),
                rel(t_done_ns),
                rel(sys::now_ns()),
                rel(inner.input_flush_ns.load(Ordering::Acquire)),
                rel(deadline_ns),
                rel(expected_present_ns),
                u8::from(on_time),
                pacer.present_slips(),
            );
        }
        if q != 0 {
            log::warn!("anland.render queueBuffer failed: {q}");
            drop(gpu_fence_dup);
        } else {
            sys::trace::counter(c"anland.queuedSelection", select_id);
            inner.frames_queued.fetch_add(1, Ordering::Relaxed);
            crate::android::utils::desktop_frames::rendered_on(window);
            let queued_ns = sys::now_ns();
            note_rendered_frame(&inner, &mut frame_streak, queued_ns);
            frames_since_drain = frames_since_drain.saturating_add(1);
            frame_seq = frame_seq.saturating_add(1);
            slot_last_seq.insert(anb as usize, frame_seq);
            let has_gpu_fence = gpu_fence_dup.is_some();
            pacer.frame_queued_timed(
                frame_seq,
                t_wake_ns,
                t_acq_done_ns,
                queued_ns,
                has_gpu_fence,
                deadline_ns,
                expected_present_ns,
                period_ns,
            );
            if let Some(dup_fd) = gpu_fence_dup {
                if inflight_fences.len() >= 8 {
                    inflight_fences.pop_front();
                }
                inflight_fences.push_back((frame_seq, queued_ns, dup_fd));
            }
            // Readiness contract (mirrors the Smithay path's first-frame
            // marker): the producer connected, rendered into our dma-buf,
            // and we queued it to SurfaceFlinger. Evidence is labeled
            // honestly. Production GPU mode requires a genuine fence (SF
            // waits GPU-side); only the explicit software fallback accepts
            // a bare frame (llvmpipe is CPU-synchronous, so pixels are final
            // when signaled and no fence exists — without this, software
            // sessions could never mark ready).
            let (evidence, ready_log) = if fenced {
                inner.frames_fenced.fetch_add(1, Ordering::Relaxed);
                (
                    "anland-queue-fenced",
                    "anland.session=ready first fenced frame queued (plasma-ready marked)",
                )
            } else {
                inner.frames_bare.fetch_add(1, Ordering::Relaxed);
                (
                    "anland-queue-bare-software",
                    "anland.session=ready first software frame queued bare (plasma-ready marked, no GPU fence)",
                )
            };
            // Readiness re-latches per surface generation: only a valid
            // frame from the CURRENT generation marks ready (an old
            // generation's completion can never mark the new surface).
            // Production GPU mode requires a genuine fence; only the
            // explicit software fallback accepts a bare frame.
            let should_mark = {
                let mut ready_gen = inner.ready_surface_gen.lock().unwrap();
                let eligible = fenced || (inner.software_gl && ready_gen.is_none());
                if eligible && ready_gen.is_none() {
                    *ready_gen = Some(cur_sgen);
                    true
                } else {
                    false
                }
            };
            if should_mark {
                let bufs = inner.buffers.lock().map(|b| b.len()).unwrap_or(0);
                crate::android::diagnostics::mark_plasma_frame_presented_for_generation_with_evidence(
                    bufs,
                    1,
                    cur_gen,
                    evidence,
                    None,
                );
                log::info!("{ready_log}");
                // Converged: the first valid frame of the new surface
                // generation is presented (buffer+fence zero-copy as ever).
                // Absolute pointer range from here on is the new physical
                // orientation; the anchor was reset at rebind, so there is
                // no first-motion jump.
                let (csw, csh) = *inner.screen.lock().unwrap();
                log::info!(
                    "anland.rotate sgen={cur_sgen} converged first_frame={} screen={csw}x{csh}",
                    if fenced { "fenced" } else { "bare" },
                );
                // Latch native readiness for Compose. The live Anland surface
                // keeps running beneath the setup veil until the final swipe.
                crate::android::utils::compose_overlay::notify_desktop_ready_cached();
            }
            let n = inner.frames_queued.load(Ordering::Relaxed);
            if n == 1 || n.is_multiple_of(7200) {
                let f = inner.frames_fenced.load(Ordering::Relaxed);
                log::info!(
                    "anland.frame queued={n} fenced={f} bare={} (zero-copy, fence->SurfaceFlinger)",
                    n - f
                );
            }
            // Composite latency is recorded for the fps line, but it must NOT
            // drive demand: KWin's Anland backend re-renders the full scene
            // on every select (proven: 7.5ms even with plasmashell frozen),
            // so a latency threshold can never distinguish idle from busy.
            // Video/animation protection comes from the client-CPU sampler.
            let comp_ns = sys::now_ns().wrapping_sub(t_select_ns);
            stats.acquires_ready += u64::from(acquire_ready);
            stats.acquire.add(acq_us);
            stats.composite.add(comp_ns / 1000);
            // Rate-limit from the start of the frame. Counting composition
            // time as part of the wait skips an extra vsync when a frame is
            // expensive, making damage-driven animation fluctuate in rate.
            last_select_ns = t_select_ns;
            stats.log(&inner, pacer.present_slips());
        }
    }
    log::info!("anland.render thread stopped");
}

/// Non-blockingly poll dup'd GPU render fences and report actual GPU
/// completion timestamps (or active pending lower bounds) to `LatchPacer`.
#[allow(clippy::too_many_arguments)]
fn reap_inflight_gpu_fences(
    inflight: &mut std::collections::VecDeque<(u64, u64, OwnedFd)>,
    pacer: &mut sys::LatchPacer,
    now_ns: u64,
    deadline_ns: u64,
    expected_present_ns: u64,
    period_ns: u64,
    stats: &mut FrameWindow,
    last_gpu_done_ns: &mut u64,
) {
    let mut record_busy = |queued_ns: u64, done_ns: u64| {
        let busy_start = queued_ns.max(*last_gpu_done_ns);
        if done_ns > busy_start {
            GPU_BUSY_TOTAL_NS.fetch_add(done_ns - busy_start, Ordering::Relaxed);
            *last_gpu_done_ns = done_ns;
        }
    };
    let count = inflight.len();
    for _ in 0..count {
        let Some((seq, queued_ns, fd)) = inflight.pop_front() else {
            break;
        };
        if let Some(gpu_done_ns) = sys::fence_signal_ns(fd.as_raw_fd()) {
            pacer.frame_gpu_completed(
                seq,
                gpu_done_ns,
                deadline_ns,
                expected_present_ns,
                period_ns,
            );
            record_busy(queued_ns, gpu_done_ns);
            let gpu_us = gpu_done_ns.saturating_sub(queued_ns) / 1000;
            stats.gpu.add(gpu_us);
        } else if matches!(sys::poll_readable(&fd, 0), Ok(true)) {
            pacer.frame_gpu_completed(seq, now_ns, deadline_ns, expected_present_ns, period_ns);
            record_busy(queued_ns, now_ns);
            let gpu_us = now_ns.saturating_sub(queued_ns) / 1000;
            stats.gpu.add(gpu_us);
        } else if now_ns.saturating_sub(queued_ns) < 500_000_000 {
            pacer.note_gpu_pending(seq, now_ns, deadline_ns, expected_present_ns, period_ns);
            inflight.push_back((seq, queued_ns, fd));
        }
    }
}

/// Drain an eventfd counter after poll signalled it. A single read clears
/// accumulated ticks; errors are harmless (next poll re-arms).
fn drain_fd(fd: &OwnedFd) {
    let _ = sys::eventfd_read(fd);
}

/// Hold a frame's select until its vsync's Android input batch is with KWin,
/// at most `cap_ns` past the vsync AND trimmed so the frame still meets its
/// latch and GPU presentation deadlines (`LatchPacer::input_batch_deadline_ns`).
/// During a gesture Android delivers one batch per vsync just after it; KWin
/// composites as soon as it is selected, so a select that overtakes the batch
/// renders the previous position, while waiting past the frame budget pushes
/// completion into the next refresh.
#[allow(clippy::too_many_arguments)]
fn wait_for_input_batch(
    inner: &Inner,
    flush: &OwnedFd,
    use_futex: bool,
    futex_ok: &mut bool,
    latest_vsync_ns: u64,
    latch_deadline_ns: u64,
    expected_present_ns: u64,
    period_ns: u64,
    pacer: &sys::LatchPacer,
    cap_ns: u64,
) {
    let now = sys::now_ns();
    let Some(vsync_ns) = sys::current_vsync(latest_vsync_ns, now, period_ns, VSYNC_DUE_NS) else {
        return;
    };
    let wait_deadline_ns = pacer.input_batch_deadline_ns(
        vsync_ns,
        now,
        cap_ns,
        latch_deadline_ns,
        expected_present_ns,
        period_ns,
    );
    if now >= wait_deadline_ns {
        return;
    }
    loop {
        let flushed_ns = inner.input_flush_ns.load(Ordering::Acquire);
        if !sys::awaiting_input_batch(flushed_ns, vsync_ns, period_ns) {
            return;
        }
        let now = sys::now_ns();
        if now >= wait_deadline_ns {
            return;
        }
        let direct = use_futex && *futex_ok;
        inner.input_wake.arm(direct);
        // Pair with notify_input_flush. If the flush raced arm, either the
        // new timestamp is visible here or the producer observes the waiter.
        if inner.input_flush_ns.load(Ordering::SeqCst) != flushed_ns {
            inner.input_wake.clear();
            continue;
        }
        let result = if direct {
            inner.input_wake.wait_until(wait_deadline_ns)
        } else {
            match sys::poll_readable_ns(flush, wait_deadline_ns.saturating_sub(sys::now_ns())) {
                Ok(true) => {
                    drain_fd(flush);
                    Ok(())
                }
                _ => {
                    inner.input_wake.clear();
                    return;
                }
            }
        };
        inner.input_wake.clear();
        if let Err(error) = result {
            if error.raw_os_error() == Some(libc::ETIMEDOUT) {
                return;
            }
            log::warn!("anland.input timed futex unavailable: {error}, using eventfd");
            *futex_ok = false;
        }
    }
}

/// Count, total and maximum of a duration in microseconds.
#[derive(Default)]
struct Timing {
    count: u64,
    total_us: u64,
    max_us: u64,
}

impl Timing {
    fn add(&mut self, us: u64) {
        self.count += 1;
        self.total_us += us;
        self.max_us = self.max_us.max(us);
    }

    fn avg_us(&self) -> u64 {
        self.total_us.checked_div(self.count).unwrap_or(0)
    }
}

/// What the render loop did since the last `anland.fps` line. `composite`
/// (signal to fence) and `acquire` count once per presented frame.
struct FrameWindow {
    start_ns: u64,
    composite: Timing,
    gpu: Timing,
    acquire: Timing,
    acquires_ready: u64,
    skips: u64,
    stalls: u64,
    /// The previous window presented nothing; more of them stay unlogged.
    was_idle: bool,
}

impl FrameWindow {
    fn new() -> Self {
        Self {
            start_ns: sys::now_ns(),
            composite: Timing::default(),
            gpu: Timing::default(),
            acquire: Timing::default(),
            acquires_ready: 0,
            skips: 0,
            stalls: 0,
            was_idle: false,
        }
    }

    /// Log the window once it is over: present rate, latencies, the share of
    /// skipped wakes and acquire stalls.
    fn log(&mut self, inner: &Inner, present_slips: u64) {
        let now = sys::now_ns();
        let elapsed_ns = now.wrapping_sub(self.start_ns).max(1);
        if elapsed_ns < FPS_WINDOW_NS {
            return;
        }
        let frames = self.composite.count;
        let per_sec = |count: u64| count as f64 * 1_000_000_000.0 / elapsed_ns as f64;
        // KWin repaint requests per second: the rate guest content changes.
        let hints = inner.damage_hints.swap(0, Ordering::Relaxed);
        let idle = frames == 0 && hints == 0 && self.stalls == 0;
        if !(idle && self.was_idle) {
            log::info!(
                "anland.fps hz={:.1} hint_hz={:.1} comp_avg_us={} comp_max_us={} gpu_avg_us={} gpu_max_us={} slips={present_slips} acq_avg_us={} acq_max_us={} acq_ready_pct={} skip_pct={} acquire_stalls={} demanding={}",
                per_sec(frames),
                per_sec(hints),
                self.composite.avg_us(),
                self.composite.max_us,
                self.gpu.avg_us(),
                self.gpu.max_us,
                self.acquire.avg_us(),
                self.acquire.max_us,
                self.acquires_ready * 100 / frames.max(1),
                self.skips * 100 / (frames + self.skips).max(1),
                self.stalls,
                inner.demand_until_ns.load(Ordering::Acquire) > now,
            );
        }
        *self = Self {
            was_idle: idle,
            ..Self::new()
        };
    }
}

enum RefreshDone {
    /// KWin rendered a new frame into the selected slot (optional GPU fence fd).
    Rendered(Option<OwnedFd>),
    /// KWin had no new scene damage and skipped presenting the slot. Carries an
    /// optional GPU fence fd when accumulated damage still emitted
    /// GPU writes into the slot.
    Skipped(Option<OwnedFd>),
    /// Producer connection died or timed out.
    Lost,
}

/// Wait for the producer's render-done message; return whether KWin rendered
/// or skipped the slot (along with any attached GPU completion fence fd), or
/// `RefreshDone::Lost` when the generation died.
fn refresh_done(inner: &Arc<Inner>, fence: &OwnedFd, generation: u64) -> RefreshDone {
    // Emergency software fallback only: cold sessions (nothing ever queued)
    // get a long interruptible budget, because tearing down the generation
    // mid-render rips the producer connection while llvmpipe is still
    // compiling/rasterizing the first frame, wedging cold boot in a
    // reconnect loop forever. Production GPU path: always the tight 5s
    // detector (a GPU session that cannot present in seconds is broken).
    let cold = inner.software_gl && inner.frames_queued.load(Ordering::Relaxed) == 0;
    let budget_ms: i64 = if cold {
        COLD_FIRST_FRAME_WAIT_MS
    } else {
        FENCE_WAIT_MS as i64
    };
    let mut waited_ms: i64 = 0;
    loop {
        let quantum_ms = 200.min((budget_ms - waited_ms).max(1) as i32);
        match sys::poll_readable(fence, quantum_ms) {
            Ok(true) => break,
            Err(_) => {
                // POLLHUP/POLLERR returns at once: the producer is gone, so
                // do not burn the stall budget in a zero-sleep spin.
                if !inner.running.load(Ordering::Acquire)
                    || !inner.window_live.load(Ordering::Acquire)
                {
                    return RefreshDone::Lost;
                }
                enter_fallback(inner, generation, "fence channel hangup (producer gone)");
                return RefreshDone::Lost;
            }
            Ok(false) => {
                waited_ms += quantum_ms as i64;
                if !inner.running.load(Ordering::Acquire)
                    || !inner.window_live.load(Ordering::Acquire)
                {
                    // Session or surface is stopping: bail without fallback
                    // churn so the render thread can be joined before the
                    // native window is released.
                    return RefreshDone::Lost;
                }
                if waited_ms >= budget_ms {
                    enter_fallback(inner, generation, "refresh_done timeout (producer stalled)");
                    return RefreshDone::Lost;
                }
            }
        }
    }
    // Non-blocking recvmsg: 1 byte + optional SCM_RIGHTS fence.
    let mut byte = [0u8; 1];
    let mut fds = [-1i32; 1];
    loop {
        return match sys::recv_fds(fence, &mut byte, &mut fds, libc::MSG_DONTWAIT) {
            // Check the status byte regardless of attached fds: a skipped frame
            // may still carry a GPU fence when accumulated damage emitted GPU
            // writes into the selected slot.
            Ok(got) => {
                // SAFETY: recv_fds transfers any received SCM_RIGHTS fd.
                let fd = (got.fds > 0).then(|| unsafe { OwnedFd::from_raw_fd(fds[0]) });
                if byte[0] == REFRESH_DONE_SKIPPED {
                    RefreshDone::Skipped(fd)
                } else {
                    RefreshDone::Rendered(fd)
                }
            }
            // A signal is not a dead producer.
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                enter_fallback(inner, generation, "fence channel EOF (producer gone)");
                RefreshDone::Lost
            }
            Err(_) => {
                // EAGAIN after POLLIN (fd swapped under us) or error: treat as lost.
                enter_fallback(inner, generation, "fence channel recv failed");
                RefreshDone::Lost
            }
        };
    }
}

fn event_loop(inner: Arc<Inner>) {
    log::info!("anland.event thread started");
    let mut cur_gen: u64 = 0;
    let mut cur_data: Option<OwnedFd> = None;
    // Generation whose data socket hung up; its fd stays POLLHUP until the
    // render side replaces the generation, so re-polling it would spin.
    let mut dead_gen: u64 = 0;
    while inner.running.load(Ordering::Acquire) && inner.window_live.load(Ordering::Acquire) {
        let gen_id = inner
            .gen
            .lock()
            .unwrap()
            .as_ref()
            .map(|g| g.id)
            .unwrap_or(0);
        if gen_id != 0 && gen_id == dead_gen {
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        if gen_id != cur_gen {
            cur_gen = gen_id;
            cur_data = None;
            // KWin resends an active lock to the new connection.
            crate::android::utils::pointer_capture::request(false);
            if gen_id != 0 {
                let dup = inner
                    .gen
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|g| dup_owned(&g.data).ok());
                cur_data = dup;
            }
        }
        let Some(data) = cur_data.as_ref() else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        match sys::poll_readable(data, 500) {
            Ok(true) => {}
            Ok(false) => {
                // No producer output event: sample GUI-client CPU for demand.
                sample_client_activity(&inner);
                continue;
            }
            Err(_) => {
                dead_gen = cur_gen;
                cur_gen = 0;
                cur_data = None;
                continue;
            }
        }
        let mut wire = [0u8; 8 + 20];
        if sys::recv_all(data, &mut wire).is_err() {
            dead_gen = cur_gen;
            cur_gen = 0;
            cur_data = None;
            continue;
        }
        let msg_type = u32::from_ne_bytes(wire[0..4].try_into().unwrap());
        if msg_type != DATA_MSG_OUTPUT_EVENT {
            log::warn!("anland.event unexpected data msg type={msg_type}");
            continue;
        }
        let ev = OutputEvent {
            ev_type: u32::from_ne_bytes(wire[8..12].try_into().unwrap()),
            payload: wire[12..28].try_into().unwrap(),
        };
        match ev.ev_type {
            OUTPUT_TYPE_CLIPBOARD => {
                // Milestone: drain (mandatory for stream health), bridge later.
                let size = ev.clipboard_size() as usize;
                log::info!(
                    "anland.event clipboard from producer: {size} bytes (drained, bridge pending)"
                );
                let mut sink = vec![0u8; size.min(1 << 20)];
                let mut left = size;
                while left > 0 {
                    let n = left.min(sink.len());
                    if sys::recv_all(data, &mut sink[..n]).is_err() {
                        break;
                    }
                    left -= n;
                }
            }
            OUTPUT_TYPE_RESOURCES_REQUEST => {
                log::info!("anland.event resources request (camera): unanswered, producer treats as disabled");
            }
            OUTPUT_TYPE_SET_CONSUMER_VAR => {
                let (var, value) = ev.consumer_var();
                log::info!("anland.event set-consumer-var var={var} value={value}");
                if var == CONSUMER_VAR_CAPTURE_MOUSE {
                    crate::android::utils::pointer_capture::request(value != 0);
                }
            }
            OUTPUT_TYPE_SCHEDULING => {
                log::info!("anland.event scheduling hint (cgroup boost needs root; ignored)");
            }
            other => {
                log::info!("anland.event unknown output type={other}");
            }
        }
    }
    crate::android::utils::pointer_capture::request(false);
    log::info!("anland.event thread stopped");
}

/// GUI-client CPU activity sampler (demand input for video/animation).
///
/// Runs on the event thread's 500ms poll cadence. Sums user+sys jiffies over
/// watched guest client processes; any window above threshold kicks
/// full-rate presentation. Watched: Wayland/X11 clients (software video
/// decode and raster burn client CPU here). Deliberately NOT watched: KWin (our selects drive its
/// CPU — feedback loop) and our own process. Fail-quiet (no kick on error),
/// never fail-busy.
///
/// utime+stime jiffies for one PID (0 on any read/parse failure).
fn proc_jiffies(pid: u32) -> u64 {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return 0;
    };
    // comm is parenthesized and may contain spaces: split after last ')'.
    let Some(end) = stat.rfind(')') else {
        return 0;
    };
    let fields: Vec<&str> = stat[end + 1..].split_whitespace().collect();
    // fields[0] = state (overall field 3): utime=14 -> [11], stime=15 -> [12].
    if fields.len() < 13 {
        return 0;
    }
    let u: u64 = fields[11].parse().unwrap_or(0);
    let s: u64 = fields[12].parse().unwrap_or(0);
    u.wrapping_add(s)
}

fn sample_client_activity(inner: &Arc<Inner>) {
    // With live damage hints a busy client that changes nothing on screen (a
    // hidden tab playing a stream, background decode) must not hold
    // full-rate, peak-refresh presentation of identical frames. The sampler
    // stays the fallback for sessions whose damage hints are unavailable.
    if DAMAGE_LIVE.load(Ordering::Acquire) {
        if inner.client_active.swap(false, Ordering::AcqRel) {
            log::info!("anland.demand damage hints live; sampler stands down");
        }
        *inner.client_prev.lock().unwrap() = (0, 0, 0);
        return;
    }
    // Substrings matched against /proc/PID/cmdline (NULs are fine: the
    // binary name itself is matched, separators don't matter).
    // NOTE: plasmashell is deliberately NOT watched. It burns ~2.6% CPU
    // continuously at idle (tray/clock polling) with no visible motion, and
    // all of its input-driven animations (hover, window management) coincide
    // with input kicks. Watching it flaps demand.
    // Real video lives in watched apps (SWGL raster always shows up).
    const WATCH: &[&str] = &[
        // Path prefix covers every Firefox process kind (main, content,
        // gpu, rdd, forkserver, utility): all exec from /usr/lib/firefox*
        // (also matches firefox-esr). Binary-name matching would miss kinds
        // whose cmdline differs; nothing else lives under that path.
        "/usr/lib/firefox",
        "chromium",
        "chrome",
        "electron",
        "Xwayland",
        "dolphin",
        "konsole",
        "systemsettings",
        "discover",
        "vlc",
        "mpv",
        "kded6",
        "krunner",
    ];
    // ~20% of one core within the 500ms window (USER_HZ=100). An idle Firefox
    // with Xwayland and kded6 already sums 1-4 jiffies per window, which at
    // the old 1-jiffy bar held full-rate presentation forever (KWin ~23% of a
    // core compositing identical frames). Animations are carried by KWin
    // damage hints; this only backs up heavy decode/raster (video ~50).
    const BUSY_JIFFIES_PER_WINDOW: u64 = 10;
    // Full /proc re-scan cadence for PID discovery (cached PIDs are cheap).
    const FULL_SCAN_NS: u64 = 5_000_000_000;
    let self_pid = std::process::id();
    let now = sys::now_ns();
    let (known, scanned_at) = inner.client_cache.lock().unwrap().clone();
    let full_scan = now.wrapping_sub(scanned_at) >= FULL_SCAN_NS;
    let candidates: Vec<u32> = if full_scan {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            log::warn!("anland.demand sampler: cannot read /proc (fail-quiet)");
            return;
        };
        dir.flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect()
    } else {
        known
    };
    // Cached PIDs are checked again too: one may belong to another program by now.
    let watched: Vec<u32> = candidates
        .into_iter()
        .filter(|&pid| pid != self_pid)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmd| {
                cmd.first() == Some(&b'/')
                    && WATCH
                        .iter()
                        .any(|name| cmd.windows(name.len()).any(|part| part == name.as_bytes()))
            })
        })
        .collect();
    let total = watched
        .iter()
        .fold(0u64, |sum, &pid| sum.wrapping_add(proc_jiffies(pid)));
    if full_scan {
        *inner.client_cache.lock().unwrap() = (watched, now);
    }
    let mut prev = inner.client_prev.lock().unwrap();
    let (prev_total, prev_ns, streak) = *prev;
    if prev_ns == 0 {
        *prev = (total, now, 0);
        return; // first sample: baseline only
    }
    let delta = total.wrapping_sub(prev_total);
    if delta >= BUSY_JIFFIES_PER_WINDOW {
        let streak = streak.saturating_add(1);
        *prev = (total, now, streak);
        drop(prev);
        // Single-window blips (clock tick, tray poll) must not hold
        // full-rate: require sustained activity. Video/animation keeps
        // every window busy, so the 1s ramp is the only cost.
        if streak >= 2 {
            if !inner.client_active.swap(true, Ordering::AcqRel) {
                log::info!("anland.demand client-activity kick (jiffies_500ms={delta})");
            }
            kick(inner, SELF_SUSTAIN_MS);
        }
    } else {
        *prev = (total, now, 0);
        drop(prev);
        if inner.client_active.swap(false, Ordering::AcqRel) {
            log::info!("anland.demand clients quiet; lapsing to heartbeat");
        }
    }
}
