//! Experimental `PipeWire` standalone-client `AAudio` backend.
//!
//! This proof of concept runs a `PipeWire` daemon in the Android app context,
//! exposes its native socket to the guest, and bridges playback through a
//! separate normal `PipeWire` client that registers an `Audio/Sink`. That client
//! sends what the graph plays back to this process, which owns the `AAudio`
//! stream (`aaudio_player`), so Android counts the sound as the app's.
//!
//! The important distinction is that this is not a PipeWire/SPA plugin or
//! module. It is a standalone client process, so the POC can avoid `PipeWire`'s
//! plugin ABI while still testing the end-to-end timing path. This is the only
//! built-in audio backend; Portal no longer starts or configures a
//! separate legacy audio server.

use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::Shutdown;
use std::os::raw::c_int;
use std::os::unix::fs as unix_fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use winit::platform::android::activity::AndroidApp;

use crate::android::backend::aaudio_player::{self, Output};
use crate::android::utils::application_context::get_application_context;
use crate::core::config;
use crate::core::signal::{self, Signal};

macro_rules! pw_info {
    ($step:expr, $($arg:tt)*) => {
        log::info!("[PipeWireAAudio] {}: {}", $step, format!($($arg)*))
    };
}
macro_rules! pw_debug {
    ($step:expr, $($arg:tt)*) => {
        log::debug!("[PipeWireAAudio] {}: {}", $step, format!($($arg)*))
    };
}
macro_rules! pw_warn {
    ($step:expr, $($arg:tt)*) => {
        log::warn!("[PipeWireAAudio] {}: {}", $step, format!($($arg)*))
    };
}
macro_rules! pw_error {
    ($step:expr, $($arg:tt)*) => {
        log::error!("[PipeWireAAudio] {}: {}", $step, format!($($arg)*))
    };
}

const PIPEWIRE_DAEMON_LIB: &str = "libpipewire_exec.so";
const PIPEWIRE_PULSE_DAEMON_LIB: &str = "libpipewire_pulse_exec.so";
const WIREPLUMBER_DAEMON_LIB: &str = "libwireplumber_exec.so";
const AAUDIO_SINK_LIB: &str = "liblocaldesktop_pipewire_aaudio_sink.so";
const CAPTURE_LIB: &str = "liblocaldesktop_pipewire_capture.so";
const PIPEWIRE_SOCKET_NAME: &str = "pipewire-0";
const PULSE_SOCKET_NAME: &str = "pulse/native";
const MIN_PIPEWIRE_API_LEVEL: c_int = 30;
const WIREPLUMBER_SHARE_TAR_ASSET: &str = "wireplumber-share.tar";

static AAUDIO_CHILDREN: Mutex<Option<PipewireAaudioChildren>> = Mutex::new(None);
// Serialize whole startup/teardown operations, not just publication of children.
// Otherwise suspend can remove sockets while startup is still creating them,
// and that startup can publish children after shutdown has already returned.
static AAUDIO_OPERATION: Mutex<()> = Mutex::new(());
static AAUDIO_WANTED: AtomicBool = AtomicBool::new(false);
/// Portal is on screen, so the output runs whatever plays.
static IN_FOREGROUND: AtomicBool = AtomicBool::new(false);
/// A Linux media player is playing, which Android's media controls show.
static MEDIA_PLAYING: AtomicBool = AtomicBool::new(false);
/// How long the output outlives playback in the background: the gap between
/// two tracks, or a pause taken back at once.
const MEDIA_LINGER: Duration = Duration::from_secs(10);
/// Counts starts, so an older one still retrying gives way to the newest.
static START_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Raised when the monitor should look at the audio processes at once.
fn monitor_wake() -> &'static Signal {
    static WAKE: OnceLock<Signal> = OnceLock::new();
    WAKE.get_or_init(Signal::new)
}
/// The activity that announces the player's audio session to Android.
static ACTIVITY: Mutex<Option<AndroidApp>> = Mutex::new(None);
/// Counts sinks started. Each has its own player thread, and only the latest
/// one's audio session is Portal's.
static PLAYER_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The tablet's microphone and cameras, each published to the guest by its
/// own capture helper process (`localdesktop_pipewire_capture`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaptureKind {
    Mic = 0,
    Camera = 1,
}

impl CaptureKind {
    const ALL: [Self; 2] = [Self::Mic, Self::Camera];

    pub fn from_index(index: i32) -> Option<Self> {
        Self::ALL.get(usize::try_from(index).ok()?).copied()
    }

    fn log_name(self) -> &'static str {
        match self {
            Self::Mic => "mic-capture",
            Self::Camera => "camera-capture",
        }
    }
}

const CAPTURE_PERMISSION_UNKNOWN: u8 = 0;
const CAPTURE_PERMISSION_GRANTED: u8 = 1;
const CAPTURE_PERMISSION_DENIED: u8 = 2;

/// Android's latest answer per kind, replayed to a restarted helper.
static CAPTURE_PERMISSION: [AtomicU8; 2] = [
    AtomicU8::new(CAPTURE_PERMISSION_UNKNOWN),
    AtomicU8::new(CAPTURE_PERMISSION_UNKNOWN),
];
/// Portal is in the background: capture helpers release the devices.
static CAPTURE_PAUSED: AtomicBool = AtomicBool::new(false);
static DISPLAY_ROTATION: AtomicU32 = AtomicU32::new(0);
/// Each running helper's control pipe, kept apart from `AAUDIO_CHILDREN` so
/// answers from the UI thread never wait on a startup or teardown.
static CAPTURE_INPUT: Mutex<[Option<ChildStdin>; 2]> = Mutex::new([None, None]);

fn send_capture(kind: CaptureKind, command: &str) {
    let Ok(mut inputs) = CAPTURE_INPUT.lock() else {
        return;
    };
    if let Some(input) = inputs[kind as usize].as_mut() {
        if input.write_all(format!("{command}\n").as_bytes()).is_err() {
            inputs[kind as usize] = None;
        }
    }
}

fn send_capture_all(command: &str) {
    for kind in CaptureKind::ALL {
        send_capture(kind, command);
    }
}

/// Android answered `RECORD_AUDIO` / CAMERA (see `utils::capture_permissions`).
pub fn set_capture_permission(kind: CaptureKind, granted: bool) {
    let state = if granted {
        CAPTURE_PERMISSION_GRANTED
    } else {
        CAPTURE_PERMISSION_DENIED
    };
    CAPTURE_PERMISSION[kind as usize].store(state, Ordering::SeqCst);
    send_capture(kind, if granted { "grant" } else { "deny" });
}

/// The display rotation in degrees, for upright camera frames.
pub fn set_display_rotation(degrees: u32) {
    if DISPLAY_ROTATION.swap(degrees, Ordering::SeqCst) != degrees {
        send_capture(CaptureKind::Camera, &format!("rotation {degrees}"));
    }
}

struct CaptureChild {
    kind: CaptureKind,
    child: Child,
}

/// The daemons outlive Android suspends: guest clients stay connected to
/// them, so only the `AAudio` sink (the Android output stream) stops while
/// Portal is in the background and comes back on resume.
struct PipewireAaudioChildren {
    pipewire: Child,
    pulse: Option<Child>,
    wireplumber: Option<Child>,
    sink: Option<Child>,
    sink_bin: PathBuf,
    /// Running mic/camera helpers; a missing kind is restarted by the
    /// monitor while `capture_bin` exists.
    capture: Vec<CaptureChild>,
    capture_bin: Option<PathBuf>,
    env: PipewireAaudioEnv,
    /// Ties these children to the monitor started with them, so a monitor
    /// whose daemons were replaced (another workspace, a crash) ends.
    generation: u64,
}

static CHILDREN_GENERATION: AtomicU64 = AtomicU64::new(0);

struct PipewireAaudioEnv {
    home_dir: PathBuf,
    /// The guest's /tmp, where its clients look for the sockets.
    runtime_dir: PathBuf,
    /// A link to `runtime_dir`. A socket's path has to fit in 107 bytes, which
    /// the real one does not when the workspace has a long name.
    socket_dir: PathBuf,
    config_dir: PathBuf,
    module_dir: PathBuf,
    spa_dir: PathBuf,
    pulse_dir: PathBuf,
    wireplumber_share_dir: PathBuf,
    wireplumber_module_dir: PathBuf,
    ld_library_path: String,
}

/// Schedule the single PipeWire/AAudio owner before launching Plasma.
pub fn spawn_after_ready(android_app: AndroidApp) {
    IN_FOREGROUND.store(true, Ordering::SeqCst);
    AAUDIO_WANTED.store(true, Ordering::SeqCst);
    crate::android::utils::capture_permissions::attach(&android_app);
    if CAPTURE_PAUSED.swap(false, Ordering::SeqCst) {
        send_capture_all("resume");
    }

    monitor_wake().raise();
    schedule_start(android_app, Duration::ZERO);
}

fn schedule_start(android_app: AndroidApp, delay: Duration) {
    if let Ok(mut activity) = ACTIVITY.lock() {
        *activity = Some(android_app.clone());
    }
    pw_info!(
        "server",
        "scheduling standalone-client PipeWire/AAudio backend"
    );
    let generation = START_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    thread::spawn(move || {
        thread::sleep(delay);
        // Whatever stops it (a full disk, an update replacing the daemons) may
        // pass, and a desktop left without sound does not get it back.
        for attempt in 0u32.. {
            let started = phase_begin("ensure_pipewire_aaudio");
            let result = {
                let _operation = AAUDIO_OPERATION
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !AAUDIO_WANTED.load(Ordering::SeqCst)
                    || START_GENERATION.load(Ordering::SeqCst) != generation
                {
                    return;
                }
                // Left again meanwhile: the queued suspend stops the output.
                // Stopping everything here would break the streams of every
                // app that plays or records.
                ensure_running(&android_app)
            };
            phase_end("ensure_pipewire_aaudio", started);
            match result {
                Ok(ready) => {
                    if ready {
                        pw_info!("server", "standalone-client PipeWire/AAudio ready");
                    } else {
                        pw_warn!(
                            "server",
                            "standalone-client PipeWire/AAudio unavailable on this device/build"
                        );
                    }
                    return;
                }
                Err(error) => pw_error!(
                    "server",
                    "standalone-client PipeWire/AAudio attempt {} failed: {error}",
                    attempt + 1
                ),
            }
            thread::sleep(Duration::from_secs(1 << attempt.min(4)));
        }
    });
}

struct SocketCleanupOnError {
    runtime_dir: PathBuf,
    armed: bool,
}

impl Drop for SocketCleanupOnError {
    fn drop(&mut self) {
        if self.armed {
            cleanup_socket(&self.runtime_dir);
        }
    }
}

fn pipewire_runtime_dir() -> PathBuf {
    crate::android::runtime::guest::GuestRuntime::active()
        .rootfs_path()
        .join("tmp")
}

/// Portal left the screen. A media player goes on, as Android's own do: the
/// lock screen and notification shade control it. Everything else falls
/// silent, because nothing there could stop a game's or a page's sound.
pub fn enter_background() {
    IN_FOREGROUND.store(false, Ordering::SeqCst);
    if MEDIA_PLAYING.load(Ordering::SeqCst) {
        pause_capture();
        pw_info!(
            "server",
            "media is playing; output goes on in the background"
        );
    } else {
        suspend_output();
    }
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_DesktopMedia_nativeMediaPlaying(
    _env: jni::JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
    playing: jni::sys::jboolean,
) {
    let playing = playing != 0;
    if MEDIA_PLAYING.swap(playing, Ordering::SeqCst) == playing
        || IN_FOREGROUND.load(Ordering::SeqCst)
    {
        return;
    }
    if playing {
        // Play on the lock screen or a headset: the monitor starts the sink.
        AAUDIO_WANTED.store(true, Ordering::SeqCst);
        monitor_wake().raise();
        return;
    }
    thread::spawn(|| {
        thread::sleep(MEDIA_LINGER);
        if !MEDIA_PLAYING.load(Ordering::SeqCst) && !IN_FOREGROUND.load(Ordering::SeqCst) {
            suspend_output();
        }
    });
}

pub fn media_playing() -> bool {
    MEDIA_PLAYING.load(Ordering::SeqCst)
}

/// Android silences the mic and takes the camera from a background app; the
/// helpers close them now and keep their guest nodes (silence/black).
fn pause_capture() {
    CAPTURE_PAUSED.store(true, Ordering::SeqCst);
    send_capture_all("pause");
}

/// Stop Android audio output without blocking Android's lifecycle thread.
///
/// Only the `AAudio` sink stops. `PipeWire`, pipewire-pulse and `WirePlumber` keep
/// running so the guest's audio clients (Plasma, Firefox, games) stay
/// connected; restarting them broke every open stream ("Broken pipe") on
/// each return to Portal. Streams idle on `PipeWire`'s dummy driver until the
/// sink is back and `WirePlumber` links them to it again.
pub fn suspend_output() {
    IN_FOREGROUND.store(false, Ordering::SeqCst);
    AAUDIO_WANTED.store(false, Ordering::SeqCst);
    pause_capture();
    thread::spawn(|| {
        let _operation = AAUDIO_OPERATION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A newer resume may have superseded this queued suspend.
        if !AAUDIO_WANTED.load(Ordering::SeqCst) {
            if let Ok(mut slot) = AAUDIO_CHILDREN.lock() {
                if let Some(mut sink) = slot.as_mut().and_then(|children| children.sink.take()) {
                    kill_child("aaudio-sink", &mut sink);
                }
            }
        }
    });
}

/// Replace the running sink and with it the Android stream, which follows
/// `<files>/audio-output` when it opens. The monitor starts the new one
/// within a second.
fn restart_output() {
    thread::spawn(|| {
        let _operation = AAUDIO_OPERATION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(mut slot) = AAUDIO_CHILDREN.lock() {
            if let Some(mut sink) = slot.as_mut().and_then(|children| children.sink.take()) {
                kill_child("aaudio-sink", &mut sink);
            }
        }
    });
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_PortalActivity_nativeAudioOutputChanged(
    _env: jni::JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
) {
    restart_output();
}

/// Tell Android which audio session Portal plays on (0: none), as media
/// players do, so equalizer and sound-effect apps can attach to it.
fn announce_effect_session(session: i32) {
    let Some(app) = ACTIVITY.lock().ok().and_then(|activity| activity.clone()) else {
        return;
    };
    crate::android::utils::ndk::run_in_jvm(
        |env, app| {
            let activity = unsafe {
                jni::objects::JObject::from_raw(app.activity_as_ptr().cast::<jni::sys::_jobject>())
            };
            if let Err(error) = env.call_method(
                activity,
                "setAudioEffectSession",
                "(I)V",
                &[jni::objects::JValue::Int(session)],
            ) {
                pw_warn!(
                    "server",
                    "failed to announce audio session {session}: {error}"
                );
            }
        },
        app,
    );
}

/// Start the `AAudio` sink and make sure it survives its first moments.
fn start_sink(sink_bin: &Path, env: &PipewireAaudioEnv) -> Result<Child, String> {
    let mut sink = spawn_aaudio_sink(sink_bin, env)?;
    if let Err(e) = verify_child_still_running("aaudio-sink", &mut sink, Duration::from_millis(300))
    {
        kill_child("aaudio-sink", &mut sink);
        return Err(e);
    }
    Ok(sink)
}

fn ensure_running(android_app: &AndroidApp) -> Result<bool, String> {
    let stale_children = {
        let mut slot = AAUDIO_CHILDREN
            .lock()
            .map_err(|e| format!("pipewire aaudio child lock: {e}"))?;
        if let Some(children) = slot.as_mut() {
            // The daemons serve one workspace's /tmp; after a switch, start
            // them again inside the new one.
            if children.env.runtime_dir != pipewire_runtime_dir() {
                pw_info!("server", "restarting PipeWire for another workspace");
                slot.take()
            } else if let Some(reason) = poll_daemon_exit(children)? {
                pw_warn!(
                    "server",
                    "discarding stale PipeWire/AAudio children: {reason}"
                );
                slot.take()
            } else {
                if let Some(reason) = poll_sink_exit(children)? {
                    pw_warn!("server", "restarting the AAudio sink: {reason}");
                    if let Some(mut sink) = children.sink.take() {
                        kill_child("aaudio-sink", &mut sink);
                    }
                }
                if children.sink.is_none() {
                    children.sink = Some(start_sink(&children.sink_bin, &children.env)?);
                    pw_info!("server", "AAudio sink restarted for the running PipeWire");
                } else {
                    pw_debug!("server", "reuse running PipeWire/AAudio children");
                }
                return Ok(true);
            }
        } else {
            None
        }
    };

    if let Some(children) = stale_children {
        let runtime_dir = children.env.runtime_dir.clone();
        stop_children(children);
        cleanup_socket(&runtime_dir);
    }

    let api_level = crate::android::utils::ndk::api_level();
    if api_level < MIN_PIPEWIRE_API_LEVEL {
        pw_info!(
            "server",
            "disabled; bundled Termux PipeWire requires Android API {MIN_PIPEWIRE_API_LEVEL}+ (device API {api_level})"
        );
        return Ok(false);
    }

    let ctx = get_application_context();
    let lib_dir = ctx.native_library_dir.clone();
    let pipewire_bin = lib_dir.join(PIPEWIRE_DAEMON_LIB);
    let pulse_bin = lib_dir.join(PIPEWIRE_PULSE_DAEMON_LIB);
    let sink_bin = lib_dir.join(AAUDIO_SINK_LIB);
    let capture_bin = Some(lib_dir.join(CAPTURE_LIB)).filter(|bin| bin.exists());
    let wireplumber_bin = lib_dir.join(WIREPLUMBER_DAEMON_LIB);

    if !pipewire_bin.exists() || !pulse_bin.exists() || !sink_bin.exists() {
        pw_info!(
            "server",
            "disabled; bundle {}, {}, and {} in nativeLibraryDir to enable",
            PIPEWIRE_DAEMON_LIB,
            PIPEWIRE_PULSE_DAEMON_LIB,
            AAUDIO_SINK_LIB
        );
        return Ok(false);
    }

    let env = build_pipewire_env(&ctx.data_dir, &lib_dir);
    // The session's first start sweeps the guest's old /tmp; do it before
    // the daemons put their sockets there, never while they do.
    if let Some(rootfs) = env.runtime_dir.parent() {
        crate::android::guest::launch::clear_stale_guest_tmp(rootfs);
    }
    fs::create_dir_all(&env.runtime_dir)
        .map_err(|e| format!("mkdir {}: {e}", env.runtime_dir.display()))?;
    fs::create_dir_all(&env.config_dir)
        .map_err(|e| format!("mkdir {}: {e}", env.config_dir.display()))?;
    fs::create_dir_all(&env.pulse_dir)
        .map_err(|e| format!("mkdir {}: {e}", env.pulse_dir.display()))?;
    let _ = fs::remove_file(&env.socket_dir);
    unix_fs::symlink(&env.runtime_dir, &env.socket_dir)
        .map_err(|e| format!("link {}: {e}", env.socket_dir.display()))?;
    cleanup_socket(&env.runtime_dir);
    let mut cleanup_on_error = SocketCleanupOnError {
        runtime_dir: env.runtime_dir.clone(),
        armed: true,
    };
    prepare_spa_plugin_layout(&env, &lib_dir)?;
    if wireplumber_bin.exists() {
        prepare_wireplumber_share(android_app, &env)?;
    }

    let config = write_pipewire_config(&env.config_dir, !wireplumber_bin.exists())?;
    let mut pipewire = spawn_pipewire_daemon(&pipewire_bin, &config, &env)?;
    if let Err(e) = wait_for_socket(
        "pipewire",
        &mut pipewire,
        &env.socket_dir.join(PIPEWIRE_SOCKET_NAME),
    ) {
        kill_child("pipewire", &mut pipewire);
        return Err(e);
    }

    let mut wireplumber = if wireplumber_bin.exists() {
        match spawn_wireplumber(&wireplumber_bin, &env) {
            Ok(child) => Some(child),
            Err(e) => {
                kill_child("pipewire", &mut pipewire);
                return Err(e);
            }
        }
    } else {
        pw_info!(
            "policy",
            "{} missing; using PipeWire's built-in session-manager module if available",
            WIREPLUMBER_DAEMON_LIB
        );
        None
    };

    let mut sink = match start_sink(&sink_bin, &env) {
        Ok(child) => child,
        Err(e) => {
            if let Some(child) = wireplumber.as_mut() {
                kill_child("wireplumber", child);
            }
            kill_child("pipewire", &mut pipewire);
            return Err(e);
        }
    };

    let pulse = {
        let config = match write_pipewire_pulse_config(&env.config_dir, &env) {
            Ok(config) => config,
            Err(e) => {
                kill_child("aaudio-sink", &mut sink);
                if let Some(child) = wireplumber.as_mut() {
                    kill_child("wireplumber", child);
                }
                kill_child("pipewire", &mut pipewire);
                return Err(e);
            }
        };
        let mut child = match spawn_pipewire_pulse(&pulse_bin, &config, &env) {
            Ok(child) => child,
            Err(e) => {
                kill_child("aaudio-sink", &mut sink);
                if let Some(child) = wireplumber.as_mut() {
                    kill_child("wireplumber", child);
                }
                kill_child("pipewire", &mut pipewire);
                return Err(e);
            }
        };
        if let Err(e) = wait_for_socket(
            "pipewire-pulse",
            &mut child,
            &env.socket_dir.join(PULSE_SOCKET_NAME),
        ) {
            kill_child("pipewire-pulse", &mut child);
            kill_child("aaudio-sink", &mut sink);
            if let Some(child) = wireplumber.as_mut() {
                kill_child("wireplumber", child);
            }
            kill_child("pipewire", &mut pipewire);
            return Err(e);
        }
        Some(child)
    };

    let capture = if let Some(bin) = &capture_bin {
        CaptureKind::ALL
            .into_iter()
            .filter_map(|kind| match spawn_capture(bin, &env, kind) {
                Ok(child) => Some(CaptureChild { kind, child }),
                // Optional: audio output works without capture.
                Err(e) => {
                    pw_warn!("capture", "{kind:?} helper unavailable: {e}");
                    None
                }
            })
            .collect()
    } else {
        pw_info!(
            "capture",
            "{CAPTURE_LIB} missing; no guest microphone or camera"
        );
        Vec::new()
    };

    let runtime_dir = env.runtime_dir.clone();
    let generation = CHILDREN_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    *AAUDIO_CHILDREN
        .lock()
        .map_err(|e| format!("pipewire aaudio child lock: {e}"))? = Some(PipewireAaudioChildren {
        pipewire,
        pulse,
        wireplumber,
        sink: Some(sink),
        sink_bin,
        capture,
        capture_bin,
        env,
        generation,
    });
    cleanup_on_error.armed = false;
    spawn_child_monitor(runtime_dir, android_app.clone(), generation);

    pw_info!(
        "server",
        "guest: export PIPEWIRE_RUNTIME_DIR={} PULSE_SERVER={} XDG_RUNTIME_DIR={}",
        config::PIPEWIRE_GUEST_RUNTIME_DIR,
        config::PULSE_GUEST_SERVER,
        config::PIPEWIRE_GUEST_RUNTIME_DIR
    );
    Ok(true)
}

fn spawn_child_monitor(runtime_dir: PathBuf, android_app: AndroidApp, generation: u64) {
    thread::spawn(move || {
        // A sink that starts and soon dies backs off like one that won't start.
        const SETTLED: Duration = Duration::from_secs(10);
        let daemons_started = Instant::now();
        let mut sink_failures: u32 = 0;
        let mut sink_started = Instant::now();
        let mut next_sink_attempt = Instant::now();
        let mut capture_failures = [0u32; 2];
        let mut next_capture_attempt = [Instant::now(); 2];
        loop {
            // Without output nothing plays, and coming back checks everything
            // itself.
            let interval = if AAUDIO_WANTED.load(Ordering::SeqCst) {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(60)
            };
            signal::wait(&[monitor_wake()], &[], Some(interval));
            monitor_wake().take();

            let operation = AAUDIO_OPERATION
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let exited_children = {
                let mut slot = match AAUDIO_CHILDREN.lock() {
                    Ok(slot) => slot,
                    Err(e) => {
                        pw_error!("monitor", "pipewire aaudio child lock: {e}");
                        return;
                    }
                };

                let Some(children) = slot.as_mut() else {
                    return;
                };
                if children.generation != generation {
                    return;
                }

                match poll_daemon_exit(children) {
                    Ok(Some(reason)) => {
                        pw_warn!(
                            "monitor",
                            "{reason}; stopping PipeWire/AAudio backend and cleaning socket"
                        );
                        slot.take()
                    }
                    Ok(None) => {
                        // A dead sink needs only a new sink; the guest's
                        // connections stay up. (The player follows Android
                        // route changes by itself.)
                        match poll_sink_exit(children) {
                            Ok(Some(reason)) => {
                                if let Some(mut sink) = children.sink.take() {
                                    kill_child("aaudio-sink", &mut sink);
                                }
                                let delay = if sink_started.elapsed() < SETTLED {
                                    sink_failures = sink_failures.saturating_add(1);
                                    Duration::from_secs(1 << sink_failures.min(5))
                                } else {
                                    Duration::ZERO
                                };
                                next_sink_attempt = Instant::now() + delay;
                                pw_warn!(
                                    "monitor",
                                    "{reason}; restarting the AAudio sink in {}s",
                                    delay.as_secs()
                                );
                            }
                            Ok(None) => {}
                            Err(e) => pw_error!("monitor", "failed to poll sink state: {e}"),
                        }
                        supervise_capture(
                            children,
                            &mut capture_failures,
                            &mut next_capture_attempt,
                        );
                        if children.sink.is_some() {
                            if sink_started.elapsed() >= SETTLED {
                                sink_failures = 0;
                            }
                        } else if AAUDIO_WANTED.load(Ordering::SeqCst)
                            && Instant::now() >= next_sink_attempt
                        {
                            match start_sink(&children.sink_bin, &children.env) {
                                Ok(sink) => {
                                    children.sink = Some(sink);
                                    sink_started = Instant::now();
                                }
                                Err(e) => {
                                    sink_failures = sink_failures.saturating_add(1);
                                    let delay = Duration::from_secs(1 << sink_failures.min(5));
                                    next_sink_attempt = Instant::now() + delay;
                                    pw_error!(
                                        "monitor",
                                        "AAudio sink restart failed ({e}); retrying in {}s",
                                        delay.as_secs()
                                    );
                                }
                            }
                        }
                        None
                    }
                    Err(e) => {
                        pw_error!("monitor", "failed to poll child state: {e}");
                        None
                    }
                }
            };

            if let Some(children) = exited_children {
                stop_children(children);
                cleanup_socket(&runtime_dir);
                drop(operation);
                if AAUDIO_WANTED.load(Ordering::SeqCst) {
                    // Daemons that start and soon die wait longer each time.
                    static FAILURES: AtomicU32 = AtomicU32::new(0);
                    let delay = if daemons_started.elapsed() < SETTLED {
                        let failures = FAILURES.fetch_add(1, Ordering::Relaxed);
                        Duration::from_secs(1 << failures.min(6))
                    } else {
                        FAILURES.store(0, Ordering::Relaxed);
                        Duration::ZERO
                    };
                    schedule_start(android_app, delay);
                }
                return;
            }
        }
    });
}

/// Why a `PipeWire` daemon (pipewire, `WirePlumber` or pipewire-pulse) is gone,
/// if one is. Their clients must reconnect then, so everything restarts.
fn poll_daemon_exit(children: &mut PipewireAaudioChildren) -> Result<Option<String>, String> {
    if let Some(status) = children
        .pipewire
        .try_wait()
        .map_err(|e| format!("pipewire try_wait: {e}"))?
    {
        return Ok(Some(format!(
            "pipewire pid={} exited (status {status})",
            children.pipewire.id()
        )));
    }

    if let Some(wireplumber) = children.wireplumber.as_mut() {
        if let Some(status) = wireplumber
            .try_wait()
            .map_err(|e| format!("wireplumber try_wait: {e}"))?
        {
            return Ok(Some(format!(
                "wireplumber pid={} exited (status {status})",
                wireplumber.id()
            )));
        }
    }

    if let Some(pulse) = children.pulse.as_mut() {
        if let Some(status) = pulse
            .try_wait()
            .map_err(|e| format!("pipewire-pulse try_wait: {e}"))?
        {
            return Ok(Some(format!(
                "pipewire-pulse pid={} exited (status {status})",
                pulse.id()
            )));
        }
    }

    Ok(None)
}

/// Why the running `AAudio` sink failed, if it did.
fn poll_sink_exit(children: &mut PipewireAaudioChildren) -> Result<Option<String>, String> {
    let Some(sink) = children.sink.as_mut() else {
        return Ok(None);
    };
    if let Some(status) = sink
        .try_wait()
        .map_err(|e| format!("aaudio-sink try_wait: {e}"))?
    {
        return Ok(Some(format!(
            "aaudio-sink pid={} exited (status {status})",
            sink.id()
        )));
    }
    Ok(None)
}

fn build_pipewire_env(data_dir: &Path, lib_dir: &Path) -> PipewireAaudioEnv {
    let runtime_dir = pipewire_runtime_dir();
    let socket_dir = data_dir.join("pipewire-run");
    let config_dir = data_dir.join("pipewire-standalone-aaudio/config");
    // Portal's APK packagers extract top-level `.so` files from
    // `assets/libs/<abi>` into nativeLibraryDir. PipeWire modules can stay flat
    // there, but SPA factory names resolve through the normal subdirectory
    // layout below SPA_PLUGIN_DIR, for example support/libspa-support.
    let module_dir = lib_dir.to_path_buf();
    let spa_dir = data_dir.join("pipewire-standalone-aaudio/spa-0.2");
    let pulse_dir = runtime_dir.join("pulse");
    let wireplumber_share_dir = data_dir.join("pipewire-standalone-aaudio/share");
    let wireplumber_module_dir = lib_dir.to_path_buf();
    let ld_library_path = lib_dir.display().to_string();

    PipewireAaudioEnv {
        home_dir: data_dir.to_path_buf(),
        runtime_dir,
        socket_dir,
        config_dir,
        module_dir,
        spa_dir,
        pulse_dir,
        wireplumber_share_dir,
        wireplumber_module_dir,
        ld_library_path,
    }
}

fn apply_pipewire_env(command: &mut Command, env: &PipewireAaudioEnv) {
    command
        .env("HOME", &env.home_dir)
        .env("XDG_RUNTIME_DIR", &env.socket_dir)
        .env("PIPEWIRE_RUNTIME_DIR", &env.socket_dir)
        .env("PIPEWIRE_CONFIG_DIR", &env.config_dir)
        .env("PIPEWIRE_MODULE_DIR", &env.module_dir)
        .env("SPA_PLUGIN_DIR", &env.spa_dir)
        .env("LD_LIBRARY_PATH", &env.ld_library_path);

    pw_debug!("env", "XDG_RUNTIME_DIR={}", env.socket_dir.display());
    pw_debug!("env", "PIPEWIRE_MODULE_DIR={}", env.module_dir.display());
    pw_debug!("env", "SPA_PLUGIN_DIR={}", env.spa_dir.display());
    pw_debug!("env", "LD_LIBRARY_PATH={}", env.ld_library_path);
}

fn apply_wireplumber_env(command: &mut Command, env: &PipewireAaudioEnv) {
    apply_pipewire_env(command, env);
    command
        .env(
            "WIREPLUMBER_CONFIG_DIR",
            env.wireplumber_share_dir.join("wireplumber"),
        )
        .env("WIREPLUMBER_MODULE_DIR", &env.wireplumber_module_dir)
        .env("XDG_DATA_DIRS", &env.wireplumber_share_dir);

    pw_debug!(
        "env",
        "WIREPLUMBER_CONFIG_DIR={}",
        env.wireplumber_share_dir.join("wireplumber").display()
    );
    pw_debug!(
        "env",
        "WIREPLUMBER_MODULE_DIR={}",
        env.wireplumber_module_dir.display()
    );
    pw_debug!(
        "env",
        "XDG_DATA_DIRS={}",
        env.wireplumber_share_dir.display()
    );
}

fn prepare_spa_plugin_layout(env: &PipewireAaudioEnv, lib_dir: &Path) -> Result<(), String> {
    for (subdir, lib) in [
        ("support", "libspa-support.so"),
        ("audioconvert", "libspa-audioconvert.so"),
        ("audiomixer", "libspa-audiomixer.so"),
    ] {
        let source = lib_dir.join(lib);
        if !source.exists() {
            return Err(format!("missing SPA plugin {}", source.display()));
        }

        let dir = env.spa_dir.join(subdir);
        fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;

        let dest = dir.join(lib);
        let _ = fs::remove_file(&dest);
        unix_fs::symlink(&source, &dest)
            .or_else(|_| fs::copy(&source, &dest).map(|_| ()))
            .map_err(|e| format!("link {} -> {}: {e}", dest.display(), source.display()))?;
    }

    Ok(())
}

fn prepare_wireplumber_share(
    android_app: &AndroidApp,
    env: &PipewireAaudioEnv,
) -> Result<(), String> {
    let bytes = read_android_asset(android_app, WIREPLUMBER_SHARE_TAR_ASSET)?;
    fs::create_dir_all(&env.wireplumber_share_dir)
        .map_err(|e| format!("mkdir {}: {e}", env.wireplumber_share_dir.display()))?;

    let mut archive = tar::Archive::new(Cursor::new(bytes));
    archive.unpack(&env.wireplumber_share_dir).map_err(|e| {
        format!(
            "unpack {WIREPLUMBER_SHARE_TAR_ASSET} to {}: {e}",
            env.wireplumber_share_dir.display()
        )
    })?;

    pw_info!(
        "policy",
        "prepared WirePlumber assets under {}",
        env.wireplumber_share_dir.join("wireplumber").display()
    );
    Ok(())
}

fn read_android_asset(android_app: &AndroidApp, asset_name: &str) -> Result<Vec<u8>, String> {
    let c_name = CString::new(asset_name).map_err(|e| format!("asset name {asset_name}: {e}"))?;
    let mut asset = android_app
        .asset_manager()
        .open(&c_name)
        .ok_or_else(|| format!("missing Android asset {asset_name}"))?;

    let mut bytes = Vec::with_capacity(asset.length());
    asset
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read Android asset {asset_name}: {e}"))?;
    Ok(bytes)
}

fn spa_libs_config() -> &'static str {
    r"context.spa-libs = {
    support.* = support/libspa-support
    audio.convert.* = audioconvert/libspa-audioconvert
    audio.adapt = audioconvert/libspa-audioconvert
    audio.mixer.* = audiomixer/libspa-audiomixer
}
"
}

fn write_pipewire_config(config_dir: &Path, use_embedded_policy: bool) -> Result<PathBuf, String> {
    let policy = if use_embedded_policy {
        "    { name = libpipewire-module-session-manager flags = [ ifexists nofail ] }\n"
    } else {
        ""
    };

    let body = format!(
        r#"# Portal PipeWire standalone-client AAudio sink.
#
# This config intentionally does not load a Portal PipeWire/SPA plugin.
# Runtime shape:
#   guest PipeWire clients -> exposed PipeWire socket -> Android-side PipeWire
#   daemon -> standalone PipeWire client with an AAudio-backed Audio/Sink.
context.properties = {{
    core.daemon = true
    core.name = pipewire-0
    default.clock.rate = 48000
    default.clock.allowed-rates = [ 48000 ]
    default.clock.quantum = 1024
    link.max-buffers = 16
    mem.warn-mlock = false
}}

{}

context.modules = [
    {{ name = libpipewire-module-rt flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-profiler flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-metadata }}
    {{ name = libpipewire-module-spa-device-factory }}
    {{ name = libpipewire-module-spa-node-factory }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-client-device }}
    {{ name = libpipewire-module-access args = {{
        access.socket = {{
            pipewire-0 = "unrestricted"
            pipewire-0-manager = "unrestricted"
        }}
    }} }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-link-factory }}
{policy}]

context.objects = [
    {{ factory = spa-node-factory
        args = {{
            factory.name = support.node.driver
            node.name = Dummy-Driver
            node.group = pipewire.dummy
            node.sync-group = sync.dummy
            priority.driver = 200000
        }}
    }}
    # Silent stand-in for Portal Audio Output, which stops while Portal is in
    # the background. Without
    # another sink, WirePlumber failed every open stream ("no target node
    # available"); with it, streams wait here and follow the default back
    # to Portal Audio Output, which outranks it (no priority = 0).
    {{ factory = adapter
        args = {{
            factory.name = support.null-audio-sink
            node.name = portal-audio-standby
            node.description = "Portal Audio (standby)"
            media.class = Audio/Sink
            audio.position = [ FL FR ]
            audio.rate = 48000
            priority.session = -1
            priority.driver = -1
        }}
    }}
    {{ factory = spa-node-factory
        args = {{
            factory.name = support.node.driver
            node.name = Freewheel-Driver
            priority.driver = 190000
            node.group = pipewire.freewheel
            node.sync-group = sync.dummy
            node.freewheel = true
        }}
    }}
]
"#,
        spa_libs_config()
    );

    let path = config_dir.join("localdesktop-pipewire.conf");
    fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;

    let client_config = format!(
        r"# Portal PipeWire client config for the standalone AAudio sink.
context.properties = {{
    application.name = localdesktop-pipewire-aaudio-sink
}}

{}

context.modules = [
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
]
",
        spa_libs_config()
    );
    let client_path = config_dir.join("client.conf");
    fs::write(&client_path, client_config)
        .map_err(|e| format!("write {}: {e}", client_path.display()))?;

    Ok(path)
}

fn write_pipewire_pulse_config(
    config_dir: &Path,
    env: &PipewireAaudioEnv,
) -> Result<PathBuf, String> {
    let pulse_socket = env.socket_dir.join(PULSE_SOCKET_NAME);
    let body = format!(
        r#"# Portal PipeWire Pulse compatibility service.
#
# This is not the PulseAudio daemon. It is PipeWire's PulseAudio-compatible
# protocol front door for applications such as Firefox that still use libpulse.
context.properties = {{
    mem.warn-mlock = false
}}

{}

context.modules = [
    {{ name = libpipewire-module-rt flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-metadata }}
    {{ name = libpipewire-module-protocol-pulse }}
]

pulse.properties = {{
    server.address = [ "unix:{}" ]
    pulse.allow-module-loading = false
    pulse.min.req = 256/48000
    pulse.default.req = 960/48000
    pulse.min.quantum = 256/48000
    pulse.idle.timeout = 0
}}

stream.properties = {{
    node.autoconnect = true
    resample.quality = 4
}}

# Peak meters (PA_STREAM_PEAK_DETECT: Plasma's volume applet, pavucontrol)
# follow the default source, which is Portal Microphone. Passive, they read
# it while something else records but never keep it (and Android's mic
# indicator) on by themselves.
stream.rules = [
    {{
        matches = [ {{ stream.monitor = true }} ]
        actions = {{ update-props = {{ node.passive = true }} }}
    }}
]

pulse.cmd = [ ]
pulse.rules = [ ]
"#,
        spa_libs_config(),
        pulse_socket.display()
    );

    let path = config_dir.join("localdesktop-pipewire-pulse.conf");
    fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

fn spawn_pipewire_daemon(
    binary: &Path,
    config: &Path,
    env: &PipewireAaudioEnv,
) -> Result<Child, String> {
    pw_info!("spawn", "exec {} -c {}", binary.display(), config.display());
    let mut command = Command::new(binary);
    apply_pipewire_env(&mut command, env);
    command
        .arg("-c")
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn_logged(command, "pipewire")
}

fn spawn_wireplumber(binary: &Path, env: &PipewireAaudioEnv) -> Result<Child, String> {
    pw_info!("spawn", "exec {}", binary.display());
    let mut command = Command::new(binary);
    apply_wireplumber_env(&mut command, env);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn_logged(command, "wireplumber")
}

fn spawn_pipewire_pulse(
    binary: &Path,
    config: &Path,
    env: &PipewireAaudioEnv,
) -> Result<Child, String> {
    pw_info!("spawn", "exec {} -c {}", binary.display(), config.display());
    let mut command = Command::new(binary);
    apply_pipewire_env(&mut command, env);
    command
        .arg("-c")
        .arg(config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn_logged(command, "pipewire-pulse")
}

/// Which Android output the stream asks for. Media, the default, is what any
/// music app gets: Android's deep-buffer mixer with the device's sound
/// effects. `<files>/audio-output` may say `low-latency` for the shortest
/// path, which skips them.
fn audio_output() -> Output {
    let flag = Path::new(config::APP_FILES_ROOT).join("audio-output");
    match fs::read_to_string(flag) {
        Ok(value) if value.trim() == "low-latency" => Output::LowLatency,
        _ => Output::Media,
    }
}

const SINK_RATE: u32 = 48000;
const SINK_CHANNELS: u32 = 2;

/// Play what the sink at the other end of `link` sends, until it is gone.
fn spawn_player(link: UnixStream) {
    let generation = PLAYER_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let output = audio_output();
    let announce = move |session| {
        if PLAYER_GENERATION.load(Ordering::SeqCst) == generation {
            announce_effect_session(session);
        }
    };
    let spawned = thread::Builder::new()
        .name("aaudio-player".into())
        .spawn(move || {
            // An error closes the link: the sink exits and the monitor
            // starts a new one, with a new stream.
            match aaudio_player::serve(link, output, SINK_RATE, SINK_CHANNELS, announce) {
                Ok(()) => pw_info!("player", "the sink closed the audio link"),
                Err(error) => pw_error!("player", "{error}"),
            }
            announce(0);
        });
    if let Err(error) = spawned {
        pw_error!("player", "failed to start the player thread: {error}");
    }
}

fn spawn_aaudio_sink(binary: &Path, env: &PipewireAaudioEnv) -> Result<Child, String> {
    pw_info!("spawn", "exec {}", binary.display());
    // The sink's standard input is its end of the audio link.
    let (ours, theirs) = UnixStream::pair().map_err(|e| format!("audio link socketpair: {e}"))?;
    let mut command = Command::new(binary);
    apply_pipewire_env(&mut command, env);
    command
        .arg("--node-name")
        .arg("portal-audio-output")
        .arg("--rate")
        .arg(SINK_RATE.to_string())
        .arg("--channels")
        .arg(SINK_CHANNELS.to_string())
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // `spawn_logged` drops the command and with it this process's copy of
    // the sink's end, so the player sees the link close when the sink dies.
    let sink = spawn_logged(command, "aaudio-sink")?;
    spawn_player(ours);
    Ok(sink)
}

/// The app's package name (its process name), which `AAudio` attributes the
/// recording to.
fn package_name() -> Option<String> {
    let cmdline = fs::read("/proc/self/cmdline").ok()?;
    let name = cmdline.split(|&b| b == 0).next()?;
    let name = String::from_utf8_lossy(name);
    let name = name.split(':').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Optional `<files>/mic-preset`: the `AAudio` input preset (`voice-recognition`
/// by default, the least processed; `communication` adds Android's echo
/// cancellation for apps that do none of their own).
fn mic_preset() -> Option<String> {
    let flag = Path::new(config::APP_FILES_ROOT).join("mic-preset");
    fs::read_to_string(flag)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn spawn_capture(
    binary: &Path,
    env: &PipewireAaudioEnv,
    kind: CaptureKind,
) -> Result<Child, String> {
    pw_info!("spawn", "exec {} ({kind:?})", binary.display());
    let mut command = Command::new(binary);
    apply_pipewire_env(&mut command, env);
    match kind {
        CaptureKind::Mic => {
            command.arg("--mic");
            if let Some(package) = package_name() {
                command.arg("--package").arg(package);
            }
            if let Some(preset) = mic_preset() {
                command.arg("--preset").arg(preset);
            }
        }
        CaptureKind::Camera => {
            command.arg("--camera");
        }
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_logged(command, kind.log_name())?;
    let Some(mut input) = child.stdin.take() else {
        kill_child(kind.log_name(), &mut child);
        return Err("capture helper has no control pipe".into());
    };
    // Replay what a restarted helper missed. The state is read under the
    // input lock: a pause/grant sent before the pipe is installed would
    // otherwise be lost and the helper could open the device in background.
    let mut inputs = CAPTURE_INPUT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut state = format!("rotation {}\n", DISPLAY_ROTATION.load(Ordering::SeqCst));
    match CAPTURE_PERMISSION[kind as usize].load(Ordering::SeqCst) {
        CAPTURE_PERMISSION_GRANTED => state.push_str("grant\n"),
        CAPTURE_PERMISSION_DENIED => state.push_str("deny\n"),
        _ => {}
    }
    if CAPTURE_PAUSED.load(Ordering::SeqCst) {
        state.push_str("pause\n");
    }
    let _ = input.write_all(state.as_bytes());
    inputs[kind as usize] = Some(input);
    drop(inputs);
    Ok(child)
}

/// Restart capture helpers that exited, with backoff. Their guest nodes
/// disappear meanwhile; the rest of the audio graph is unaffected.
fn supervise_capture(
    children: &mut PipewireAaudioChildren,
    failures: &mut [u32; 2],
    next_attempt: &mut [Instant; 2],
) {
    let Some(bin) = children.capture_bin.clone() else {
        return;
    };
    children
        .capture
        .retain_mut(|helper| match helper.child.try_wait() {
            Ok(None) => true,
            result => {
                pw_warn!(
                    "monitor",
                    "{} pid={} exited ({result:?})",
                    helper.kind.log_name(),
                    helper.child.id()
                );
                if let Ok(mut inputs) = CAPTURE_INPUT.lock() {
                    inputs[helper.kind as usize] = None;
                }
                let index = helper.kind as usize;
                failures[index] = failures[index].saturating_add(1);
                next_attempt[index] =
                    Instant::now() + Duration::from_secs(1 << failures[index].min(6));
                false
            }
        });
    for kind in CaptureKind::ALL {
        let index = kind as usize;
        if children.capture.iter().any(|helper| helper.kind == kind)
            || Instant::now() < next_attempt[index]
        {
            continue;
        }
        match spawn_capture(&bin, &children.env, kind) {
            Ok(child) => children.capture.push(CaptureChild { kind, child }),
            Err(e) => {
                failures[index] = failures[index].saturating_add(1);
                next_attempt[index] =
                    Instant::now() + Duration::from_secs(1 << failures[index].min(6));
                pw_error!("monitor", "{kind:?} helper restart failed: {e}");
            }
        }
    }
}

fn spawn_logged(mut command: Command, name: &'static str) -> Result<Child, String> {
    crate::android::utils::child_fds::close_inherited_fds(&mut command);
    let mut child = command.spawn().map_err(|e| format!("spawn {name}: {e}"))?;
    let pid = child.id();
    pw_info!("spawn", "{name} child pid={pid}");

    if let Some(stderr) = child.stderr.take() {
        thread::spawn(move || stream_child_lines(name, "stderr", stderr));
    }
    if let Some(stdout) = child.stdout.take() {
        thread::spawn(move || stream_child_lines(name, "stdout", stdout));
    }

    Ok(child)
}

fn verify_child_still_running(
    name: &str,
    child: &mut Child,
    delay: Duration,
) -> Result<(), String> {
    thread::sleep(delay);
    if let Some(status) = child
        .try_wait()
        .map_err(|e| format!("{name} try_wait: {e}"))?
    {
        return Err(format!("{name} exited during startup (status {status})"));
    }
    Ok(())
}

fn stream_child_lines(name: &'static str, stream: &'static str, pipe: impl Read) {
    for line in BufReader::new(pipe).lines().map_while(Result::ok) {
        if line == "[portal-capture] demand" {
            let kind = CaptureKind::ALL
                .into_iter()
                .find(|kind| kind.log_name() == name);
            if let Some(kind) = kind {
                crate::android::utils::capture_permissions::request(kind);
            }
        }
        pw_info!("daemon", "[{name}:{stream}] {line}");
    }
    pw_debug!("daemon", "[{name}:{stream}] stream closed");
}

fn wait_for_socket(name: &str, child: &mut Child, socket: &Path) -> Result<(), String> {
    let started = phase_begin("wait_socket");
    pw_info!("wait_socket", "polling {}", socket.display());

    for attempt in 1..=80 {
        if let Ok(stream) = UnixStream::connect(socket) {
            let _ = stream.shutdown(Shutdown::Both);
            pw_info!("wait_socket", "connectable after {attempt} attempt(s)");
            phase_end("wait_socket", started);
            return Ok(());
        }

        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("{name} try_wait: {e}"))?
        {
            phase_end("wait_socket", started);
            return Err(format!(
                "{name} exited before socket {} (status {status})",
                socket.display()
            ));
        }

        if attempt == 1 || attempt % 10 == 0 {
            pw_debug!("wait_socket", "attempt {attempt}/80");
        }
        thread::sleep(Duration::from_millis(100));
    }

    phase_end("wait_socket", started);
    Err(format!("timed out waiting for {}", socket.display()))
}

fn cleanup_socket(runtime_dir: &Path) {
    for name in [
        PIPEWIRE_SOCKET_NAME,
        "pipewire-0.lock",
        "pipewire-0-manager",
        "pipewire-0-manager.lock",
        PULSE_SOCKET_NAME,
        "pulse/native.lock",
    ] {
        let path = runtime_dir.join(name);
        if path.exists() {
            if let Err(e) = fs::remove_file(&path) {
                pw_warn!("cleanup", "remove {}: {e}", path.display());
            }
        }
    }
}

fn stop_children(mut children: PipewireAaudioChildren) {
    if let Some(mut pulse) = children.pulse.take() {
        kill_child("pipewire-pulse", &mut pulse);
    }
    for mut helper in children.capture.drain(..) {
        if let Ok(mut inputs) = CAPTURE_INPUT.lock() {
            inputs[helper.kind as usize] = None;
        }
        kill_child(helper.kind.log_name(), &mut helper.child);
    }
    if let Some(mut sink) = children.sink.take() {
        kill_child("aaudio-sink", &mut sink);
    }
    if let Some(mut wireplumber) = children.wireplumber.take() {
        kill_child("wireplumber", &mut wireplumber);
    }
    kill_child("pipewire", &mut children.pipewire);
}

fn kill_child(name: &str, child: &mut Child) {
    pw_info!("shutdown", "stopping {name} pid={}", child.id());
    let _ = child.kill();
    let _ = child.wait();
}

fn phase_begin(name: &str) -> Instant {
    pw_info!("phase", "begin {name}");
    Instant::now()
}

fn phase_end(name: &str, started: Instant) {
    pw_info!(
        "phase",
        "end {name} ({:.1} ms)",
        started.elapsed().as_secs_f64() * 1000.0
    );
}
