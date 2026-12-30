use crate::android::utils::thread::spawn_named;
use crate::android::{diagnostics, utils::webview_handoff};
use crate::core::directory_watch::DirectoryWatch;
use crate::core::runtime::{BindMount, ProcessSpec};
use crate::core::signal::{self, Signal};
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

static DISPLAY_PAUSED: AtomicBool = AtomicBool::new(false);

/// Raised when the monitor should look again at once: Android reported another
/// network, or the desktop is in view again.
fn environment_changed() -> &'static Signal {
    static CHANGED: OnceLock<Signal> = OnceLock::new();
    CHANGED.get_or_init(Signal::new)
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_PortalActivity_nativeEnvironmentChanged(
    _env: jni::JNIEnv<'_>,
    _class: jni::objects::JClass<'_>,
) {
    environment_changed().raise();
}

static LAUNCH_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct LaunchState {
    cancel: Option<Arc<Signal>>,
    handle: Option<JoinHandle<()>>,
}

static LAUNCH_STATE: OnceLock<Mutex<LaunchState>> = OnceLock::new();

fn launch_state() -> &'static Mutex<LaunchState> {
    LAUNCH_STATE.get_or_init(|| Mutex::new(LaunchState::default()))
}

static LAUNCH_FAILURE: Mutex<Option<String>> = Mutex::new(None);

fn launch_failure() -> &'static Mutex<Option<String>> {
    &LAUNCH_FAILURE
}

fn report_failure(reason: impl Into<String>) {
    let reason = reason.into();
    let should_wake = if let Ok(mut failure) = launch_failure().lock() {
        if failure.is_none() {
            *failure = Some(reason.clone());
            true
        } else {
            false
        }
    } else {
        false
    };
    if should_wake {
        diagnostics::host_event("desktop-failure", &reason);
        webview_handoff::wake_event_loop();
    }
}

static LOGOUT_REQUESTED: AtomicBool = AtomicBool::new(false);
static LOGOUT_CONFIRMED: AtomicBool = AtomicBool::new(false);
static SESSION_ENDED: AtomicBool = AtomicBool::new(false);

/// Whether the user ended the Plasma session since the last call.
pub fn take_session_ended() -> bool {
    SESSION_ENDED.swap(false, Ordering::AcqRel)
}

/// Whether the session that just ended was asked to restart rather than to
/// close. The guest's login service leaves the note; an old one belongs to a
/// restart the user cancelled.
pub fn take_restart_request() -> bool {
    let note = crate::core::config::rootfs().join("run/user/1000/portal-restart-requested");
    let recent = fs::symlink_metadata(&note)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(150));
    let _ = fs::remove_file(note);
    recent
}

/// Raised when the current session ends.
pub fn session_signal() -> Option<Arc<Signal>> {
    launch_state().lock().ok()?.cancel.clone()
}

/// Consume a failure reported by the guest-session monitor.
pub fn take_failure() -> Option<String> {
    launch_failure()
        .lock()
        .ok()
        .and_then(|mut failure| failure.take())
}

fn clear_failure_markers() {
    let runtime = crate::android::runtime::guest::GuestRuntime::active();
    let state_dir = runtime.rootfs_path().join("var/lib/localdesktop/session");
    for marker in ["plasma-failed", "kwin-crash", "plasma-ready"] {
        let _ = fs::remove_file(state_dir.join(marker));
    }
}

/// Tell the guest's startup wait whether Android has given Portal a window
/// to show the desktop in. While it has not, no frame can prove Plasma
/// ready, so the wait stops counting instead of failing a healthy start.
pub fn set_display_paused(paused: bool) {
    DISPLAY_PAUSED.store(paused, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    crate::android::utils::hibernate::display_paused(paused);
    if !paused {
        environment_changed().raise();
    }
    let runtime = crate::android::runtime::guest::GuestRuntime::active();
    let marker = runtime
        .rootfs_path()
        .join("var/lib/localdesktop/session/display-paused");
    let result = if paused {
        marker
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&marker, b""))
    } else {
        match fs::remove_file(&marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    if let Err(error) = result {
        log::warn!("Could not update {}: {error}", marker.display());
    }
}

fn marker_reason(path: &Path, name: &str) -> String {
    let details = fs::read_to_string(path)
        .ok()
        .map(|text| {
            text.lines()
                .find(|line| line.starts_with("reason="))
                .unwrap_or_else(|| text.lines().next().unwrap_or_default())
                .trim()
                .chars()
                .take(512)
                .collect::<String>()
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| format!("marker={name}"));
    format!("The desktop could not start ({name}): {details}")
}

/// When this app process started: Portal's "boot" for the guest.
static PROCESS_STARTED: OnceLock<SystemTime> = OnceLock::new();
/// The workspaces whose `/tmp` this process has already emptied.
static GUEST_TMP_CLEARED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Record the process start; called first thing in `android_main`, before
/// any host component writes into the guest.
pub fn note_process_start() {
    PROCESS_STARTED.get_or_init(SystemTime::now);
}

/// Empty each workspace's `/tmp` of earlier sessions' leftovers once per app
/// process, as a tmpfs `/tmp` is at boot (see `core::guest_tmp`). Host
/// daemons that keep sockets there (`PipeWire`) call this before they start:
/// the lock is held while clearing, so a socket made meanwhile is never swept
/// away with the stale directory it lands in.
pub fn clear_stale_guest_tmp(rootfs: &Path) {
    let Some(&boot) = PROCESS_STARTED.get() else {
        return;
    };
    let mut cleared = GUEST_TMP_CLEARED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cleared.iter().any(|done| done == rootfs) {
        return;
    }
    let removed = crate::core::guest_tmp::clear_stale(&rootfs.join("tmp"), boot);
    cleared.push(rootfs.to_path_buf());
    drop(cleared);
    if removed > 0 {
        diagnostics::host_event("guest-tmp", &format!("removed={removed}"));
    }
}

/// What the session itself recorded about its failure.
fn recorded_failure(rootfs: &Path) -> Option<String> {
    let state_dir = rootfs.join("var/lib/localdesktop/session");
    ["plasma-failed", "kwin-crash"]
        .into_iter()
        .map(|name| (state_dir.join(name), name))
        .find(|(path, _)| path.is_file())
        .map(|(path, name)| marker_reason(&path, name))
}

const NETWORK_SYNC: Duration = Duration::from_secs(30);
/// How often the CPU files change while something reads them.
const LIVE_CPU: Duration = Duration::from_millis(500);
/// How often a walk includes threads while nothing reads the results.
const UNREAD_THREADS: Duration = Duration::from_secs(10);

/// Watch the guest's durable crash/failure markers independently of Wayland redraws. The monitor
/// wakes the waiting winit loop as soon as a `KWin` startup attempt enters graphical recovery, so a
/// blank/suspended surface cannot hide the actionable Android error page.
fn spawn_failure_monitor(cancel: Arc<Signal>) -> JoinHandle<()> {
    spawn_named("portal-monitor", move || {
        let runtime = crate::android::runtime::guest::GuestRuntime::active();
        // Network and clock sync call into Java. Stay attached for the
        // whole session: attaching and detaching each time built a new Java
        // thread object per call. The attachment ends with this thread.
        let app = crate::android::utils::application_context::get_application_context().android_app;
        // SAFETY: the AndroidApp's VM pointer is valid for the process lifetime.
        if let Ok(vm) = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) } {
            let _ = vm.attach_current_thread_permanently();
            crate::android::utils::thread::restore_name();
        }
        let session_dir = runtime.rootfs_path().join("var/lib/localdesktop/session");
        let _ = fs::create_dir_all(&session_dir);
        let mut markers = DirectoryWatch::new(&session_dir)
            .inspect_err(|error| log::warn!("session markers are polled: {error}"))
            .ok();
        let mut readers = crate::android::guest_procfs::CpuReaders::default();
        let mut last_net_sync = Instant::now();
        let mut last_walk = Instant::now();
        let mut last_cpu = Instant::now();
        let mut last_threads = Instant::now();
        let mut last_frames = 0;
        let mut was_hidden = false;
        while !cancel.is_raised() {
            let changed = environment_changed().take();
            if let Some(markers) = &mut markers {
                markers.drain();
            }
            if let Some(reason) = recorded_failure(runtime.rootfs_path()) {
                report_failure(reason);
            }
            // Android reports network changes; the timer is only for the time zone
            // and a change it missed.
            if changed || last_net_sync.elapsed() >= NETWORK_SYNC {
                last_net_sync = Instant::now();
                crate::android::guest::network_files::sync_guest_network_config(
                    runtime.rootfs_path(),
                );
                crate::android::guest::network_files::sync_android_timezone(runtime.rootfs_path());
            }
            // A presentation keeps the desktop surface attached. Only reduce
            // sampling when that surface has actually been suspended, or
            // while nothing reads the results. The kernel's counters are
            // cumulative, so a longer interval loses nothing.
            let hidden = DISPLAY_PAUSED.load(Ordering::Acquire);
            let returned = was_hidden && !hidden;
            was_hidden = hidden;
            let read = readers.active();
            // A still desktop (at most its clock moved) starts no programs.
            let frames = crate::android::utils::desktop_frames::count();
            let still = frames - last_frames <= 2;
            let walk_every = Duration::from_secs(match (hidden, read) {
                (true, false) => 60,
                (true, true) => 10,
                (false, true) => 2,
                (false, false) if still => 30,
                (false, false) => 5,
            });
            let live = read && !hidden;
            if returned || last_walk.elapsed() >= walk_every {
                last_walk = Instant::now();
                last_frames = frames;
                // A full snapshot already includes fresh CPU counters.
                last_cpu = last_walk;
                let _trace = crate::android::anland::trace::section(c"portal.procfs");
                let threads = read || (!hidden && last_threads.elapsed() >= UNREAD_THREADS);
                if threads {
                    last_threads = last_walk;
                }
                crate::android::guest_procfs::refresh(threads);
            } else if live && last_cpu.elapsed() >= LIVE_CPU {
                last_cpu = Instant::now();
                crate::android::guest_procfs::refresh_cpu();
            }

            let mut next = NETWORK_SYNC
                .saturating_sub(last_net_sync.elapsed())
                .min(walk_every.saturating_sub(last_walk.elapsed()));
            if live {
                next = next.min(LIVE_CPU.saturating_sub(last_cpu.elapsed()));
            }
            let mut descriptors = Vec::with_capacity(2);
            match &markers {
                Some(markers) => descriptors.push(markers.as_raw_fd()),
                None => next = next.min(Duration::from_secs(1)),
            }
            if !read {
                descriptors.extend(readers.descriptor());
            }
            signal::wait(&[&cancel, environment_changed()], &descriptors, Some(next));
        }
        crate::android::guest_procfs::forget_steam();
    })
}

static NEXT_SESSION_OWNER: AtomicI64 = AtomicI64::new(1);

struct LaunchRunningGuard {
    owner: i64,
    cancel: Arc<Signal>,
    failure_monitor: Option<JoinHandle<()>>,
    maintenance: Option<JoinHandle<()>>,
}

impl LaunchRunningGuard {
    fn new(cancel: Arc<Signal>) -> Self {
        let owner = NEXT_SESSION_OWNER.fetch_add(1, Ordering::Relaxed);
        let app = crate::android::utils::application_context::get_application_context().android_app;
        crate::android::utils::ndk::set_desktop_session_active(&app, owner, true);
        Self {
            owner,
            cancel,
            failure_monitor: None,
            maintenance: None,
        }
    }
}

impl Drop for LaunchRunningGuard {
    fn drop(&mut self) {
        self.cancel.raise();
        if let Some(worker) = self.maintenance.take() {
            if worker.join().is_err() {
                log::warn!("Session maintenance stopped unexpectedly");
            }
        }
        join_bounded(self.failure_monitor.take(), "guest failure monitor");
        let app = crate::android::utils::application_context::get_application_context().android_app;
        crate::android::utils::ndk::set_desktop_session_active(&app, self.owner, false);
        LAUNCH_RUNNING.store(false, Ordering::Release);
        // A bounded stop may detach the finished worker from the event-loop thread. Wake the
        // lifecycle owner so a pending Retry Plasma action can continue as soon as the guard is
        // released, without polling or an arbitrary sleep on the UI thread.
        webview_handoff::wake_event_loop();
    }
}

/// Whether the tracked guest-session worker is still alive.  Retry Plasma uses this as a barrier
/// after a bounded stop: if the worker outlives the event-loop turn, the guard's wake event retries
/// the backend rebuild only after its process group has been reaped.
pub fn is_running() -> bool {
    LAUNCH_RUNNING.load(Ordering::Acquire)
}

/// Prepare the guest before starting Plasma, off Android's event loop.
fn prepare_session_runtime() -> Result<(bool, Vec<BindMount>), &'static str> {
    let _trace = crate::android::anland::trace::section(c"portal.prepareDesktop");
    clear_failure_markers();
    if let Err(error) = super::snapshots::finish_interrupted() {
        log::error!("Going back to a snapshot could not be finished: {error:#}");
        return Err(
            "Portal was going back to a snapshot and could not finish: reason=startup-snapshot",
        );
    }
    // A refreshed graphics driver that keeps failing to draw a desktop is
    // swapped back for the previous one before this session starts.
    if crate::android::anland::is_anland_requested()
        && crate::core::config::active_distro().uses_host_mesa_layer()
    {
        crate::android::guest::mesa_layer::trial_before_launch();
    }

    let runtime = crate::android::runtime::guest::GuestRuntime::active();
    let rootfs = runtime.rootfs_path();
    let committed = crate::core::provisioning::RuntimeArtifact::is_installed(rootfs);
    let pending_initial_preferences = !committed
        && crate::android::guest::first_look::can_launch_pending_initial_preferences(rootfs);
    if !committed && !pending_initial_preferences {
        log::error!("Refusing to launch an incomplete or incompatible Debian runtime");
        return Err(
            "This workspace's Linux system is incomplete or incompatible. Portal kept it as it is instead of replacing your files. Export diagnostics before repairing it.",
        );
    }
    if pending_initial_preferences {
        log::info!("Launching provisional Plasma session to apply initial preferences");
    }
    log::info!("launch: active runtime rootfs is {}", rootfs.display());
    if crate::android::guest::anland_repair::take_prepared_anland_launch() {
        // The explicit Anland repair worker already refreshed Portal-owned
        // session support. A normal launch below now preserves the committed
        // user's home and Plasma configuration too.
        log::info!("launch: using validated Anland repair handoff assets");
    } else if let Err(error) = {
        let started = Instant::now();
        let synced = crate::android::guest::session_files::try_sync_session_runtime_files(rootfs);
        // Plasma can't start until this is done, so it counts in every switch.
        diagnostics::host_event(
            "launch",
            &format!("session-files sync_ms={}", started.elapsed().as_millis()),
        );
        synced
    } {
        log::error!("Portal session integration repair failed: {error:#}");
        return Err("Portal could not repair its desktop session files. Tap Try again.");
    }
    clear_stale_guest_tmp(rootfs);
    crate::android::backend::wayland::output_state::republish_guest_output_state(rootfs);
    crate::android::ime::start_ime_fifo_listener(rootfs);
    Ok((
        committed,
        crate::android::guest::overlays::library_overlay_binds(rootfs),
    ))
}

pub fn launch() {
    let Ok(mut state) = launch_state().lock() else {
        log::error!(
            "Launch registry lock is poisoned; refusing to start an untracked guest session"
        );
        return;
    };
    if crate::android::guest::system_updates::update_in_progress() {
        log::info!("Skipping launch while a system update replaces guest packages");
        return;
    }
    if crate::android::workspace_switch::in_progress() {
        log::info!("Skipping launch while a workspace switch changes the guest");
        return;
    }
    if LAUNCH_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        log::info!("Skipping launch because the desktop session is already running");
        return;
    }

    if let Ok(mut failure) = launch_failure().lock() {
        *failure = None;
    }
    super::snapshots::session_starts();
    // Claim foreground importance while the launch is still eligible, and
    // publish cancellation before releasing the registry lock to stop().
    let cancel = Arc::new(Signal::new());
    let guard = LaunchRunningGuard::new(cancel.clone());
    state.cancel = Some(cancel.clone());

    let thread_cancel = cancel;
    let handle = spawn_named("desktop-launch", move || {
        let mut guard = guard;
        if thread_cancel.is_raised() {
            return;
        }
        let prepared = prepare_session_runtime();
        if thread_cancel.is_raised() {
            return;
        }
        let (committed, library_overlay_binds) = match prepared {
            Ok(prepared) => prepared,
            Err(reason) => {
                report_failure(reason);
                return;
            }
        };
        // A KWin without QPainter (Arch) on the QPainter renderer never shows
        // a desktop; say why instead of waiting on one.
        let distro = crate::core::config::active_distro();
        if !crate::android::anland::is_anland_requested() {
            if let Some(reason) =
                distro.unavailable_reason(crate::android::anland::kgsl_available())
            {
                log::error!("Refusing graphical launch: {reason}");
                report_failure(reason);
                return;
            }
        }
        guard.failure_monitor = Some(spawn_failure_monitor(thread_cancel.clone()));
        diagnostics::host_event("desktop-launch", "starting configured Plasma session");

        let login_start = Instant::now();
        if let Err(error) = crate::android::guest::session_files::prepare_desktop_login(
            committed,
            thread_cancel.clone(),
        ) {
            log::error!("Refusing graphical launch: {error:#}");
            report_failure(format!(
                "Portal could not prepare the Linux desktop user: {error:#}"
            ));
            return;
        }
        diagnostics::host_event(
            "launch",
            &format!("desktop-login ms={}", login_start.elapsed().as_millis()),
        );
        guard.maintenance = Some(crate::android::guest::setup::spawn_background_installs(
            thread_cancel.clone(),
        ));

        let runtime = crate::android::runtime::guest::GuestRuntime::active();
        // A crashed Xwayland leaves these behind for display :1.
        for stale in ["tmp/.X1-lock", "tmp/.X11-unix/X1"] {
            let _ = fs::remove_file(runtime.rootfs_path().join(stale));
        }
        let username = crate::core::desktop_account::active_desktop_user(runtime.rootfs_path());
        crate::android::guest::network_files::sync_guest_network_config(runtime.rootfs_path());
        if let Err(error) = crate::core::machine_name::sync(runtime.rootfs_path()) {
            log::warn!("the computer's name could not be set: {error}");
        }
        crate::android::battery::sync(runtime.rootfs_path());
        crate::android::network::sync(runtime.rootfs_path());
        crate::android::drives::sync(runtime.rootfs_path());

        let started = Instant::now();
        let broker_environment = crate::android::clipboard::ClipboardBridge::broker_environment();
        // Project Anland: the GPU session needs its broker-socket dir, the
        // Mesa freedreno overlay and the KWin Anland environment.
        let anland = crate::android::anland::is_anland_requested();
        let mut extra_env: Vec<(String, String)> = Vec::new();
        let mut extra_binds: Vec<BindMount> = Vec::new();
        if anland {
            extra_env = crate::android::anland::guest_mesa_env();
            extra_binds = crate::android::anland::session_binds();
            extra_env.extend(crate::android::backend::video_decode::guest_env());
            extra_binds.extend(crate::android::backend::video_decode::session_binds());
            // The broker socket dir must exist before tawcroot binds it. Never
            // remove the socket file here: the Anland session binds it at
            // resume time, before this launch worker runs (unlinking a live
            // broker socket makes the guest path ENOENT while the listener
            // survives unlinked).
            let sock_dir = crate::android::anland::host_socket_path()
                .parent()
                .map(Path::to_path_buf);
            if let Some(dir) = sock_dir {
                let _ = fs::create_dir_all(&dir);
            }
            log::info!(
                "anland.launch env={} binds={}",
                extra_env
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                extra_binds.len()
            );
        }
        extra_binds.extend(library_overlay_binds);
        extra_binds.extend(crate::android::guest_procfs::session_binds());
        extra_binds.push(BindMount::new(
            runtime
                .rootfs_path()
                .join(crate::core::machine_name::CURRENT),
            "/proc/sys/kernel/hostname",
        ));
        // An AppImage mounts itself through FUSE, which Android keeps from
        // apps. Its own runtime unpacks itself instead when asked to.
        extra_env.push(("APPIMAGE_EXTRACT_AND_RUN".into(), "1".into()));
        // Qt hands every fill of more than 64 spans to four helper threads.
        // Waking and awaiting them costs more than the painting: scrolling a
        // maximised Dolphin took twice the CPU and dropped more frames.
        extra_env.push(("QT_NO_GUI_THREADPOOL".into(), "1".into()));
        // Abstract AF_UNIX listener owned by ScreenInhibition in PortalActivity.
        extra_env.push((
            "PORTAL_SCREEN_INHIBIT_SOCKET".into(),
            format!("portal-screen-inhibit.{}", std::process::id()),
        ));
        // And the one owned by DesktopBridge.
        extra_env.push((
            "PORTAL_DESKTOP_BRIDGE_SOCKET".into(),
            format!("portal-desktop-bridge.{}", std::process::id()),
        ));
        let files = Path::new(crate::core::config::APP_FILES_ROOT);
        let registry = crate::core::workspaces::Registry::load(files);
        let app = crate::android::utils::application_context::get_application_context().android_app;
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let id = format!("{}-{}-{timestamp}", std::process::id(), guard.owner);
        extra_env.push(("LOCALDESKTOP_ATTEMPT_ID".into(), id.clone()));
        let broker_environment = broker_environment.into_iter().chain(extra_env);
        let session = match crate::core::workspaces::DesktopSession::begin(
            files,
            registry.active(),
            id.clone(),
            crate::android::utils::ndk::desktop_profile_key(&app),
        ) {
            Ok((session, interrupted)) => {
                if interrupted && committed {
                    log::info!("Previous desktop session ended without a clean logout");
                }
                Some(session)
            }
            Err(error) => {
                log::warn!("Could not record desktop launch: {error}");
                None
            }
        };
        // Graphical login is a fixed, validated unprivileged boundary;
        // legacy config commands must not restore a root Plasma session.
        let mut spec = ProcessSpec::new(if distro.uses_pacman() {
            "/usr/local/bin/portal-session"
        } else {
            "/usr/local/bin/startplasma-localdesktop"
        })
        .with_user(username);
        for (key, value) in broker_environment {
            spec = spec.with_env(key, value);
        }
        spec.extra_binds.extend(extra_binds);
        spec.system_services = true;
        let output = runtime.execute(
            spec,
            Some(Arc::new(|it| log::info!("guest-session: {it}"))),
            Some(thread_cancel.clone()),
        );
        crate::android::anland::consumer::note_desktop_session_ended();
        let status = output.status.code();
        let requested = LOGOUT_REQUESTED.load(Ordering::Acquire);
        let logout_exit =
            requested && crate::core::workspaces::logout_confirmed(runtime.rootfs_path(), &id);
        let stopped_on_purpose = thread_cancel.is_raised() || logout_exit;
        diagnostics::desktop_exit(status, started.elapsed().as_millis(), stopped_on_purpose);
        let planned = stopped_on_purpose || (!requested && output.status.success());
        if let Some(session) = session.filter(|_| planned) {
            if let Err(error) = session.finish(files) {
                log::warn!("Could not record desktop shutdown: {error}");
            }
        }
        log::log!(
            if planned {
                log::Level::Info
            } else {
                log::Level::Warn
            },
            "Desktop session exited after {:?} with status {:?}",
            started.elapsed(),
            status
        );
        if logout_exit && !thread_cancel.is_raised() {
            clear_failure_markers();
            LOGOUT_CONFIRMED.store(true, Ordering::Release);
            return;
        }
        // A session ended by `stop()` was ended on purpose (Retry Plasma, a
        // graphics repair, a system update); its signal exit is no failure.
        if !planned && !thread_cancel.is_raised() {
            // It can end before the monitor next looks for the reason it gave.
            report_failure(
                recorded_failure(runtime.rootfs_path())
                    .unwrap_or_else(|| format!("Desktop session exited with status {status:?}")),
            );
        } else if output.status.success() && !thread_cancel.is_raised() {
            // The launcher exits 0 only when the user ended the session
            // (Log out / Restart / Shut down): close Portal or start it again.
            SESSION_ENDED.store(true, Ordering::Release);
            diagnostics::host_event("desktop-logout", "session ended by the user");
            webview_handoff::wake_event_loop();
        }
    });

    state.handle = Some(handle);
}

/// Called on a worker after reserving a workspace operation. Never escalate
/// a declined or timed-out logout into a signal. Recovery has its own stop path.
pub fn logout() -> anyhow::Result<()> {
    use crate::android::utils::compose_overlay;
    use std::io::Write;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    if !is_running() {
        return Ok(());
    }
    anyhow::ensure!(
        !super::system_updates::package_work_busy(),
        "Waiting for package installation. Try again after it finishes."
    );
    anyhow::ensure!(
        LOGOUT_REQUESTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok(),
        "Another logout is in progress."
    );
    struct Reservation;
    impl Drop for Reservation {
        fn drop(&mut self) {
            LOGOUT_REQUESTED.store(false, Ordering::Release);
        }
    }
    let _reservation = Reservation;
    LOGOUT_CONFIRMED.store(false, Ordering::Release);
    let app = crate::android::utils::application_context::get_application_context().android_app;
    let dir = crate::core::config::rootfs().join("run/user/1000");
    let declined = dir.join("portal-logout-declined");
    let requested = dir.join("portal-logout-requested");
    let cancel = dir.join("portal-logout-cancel");
    let mut fifo = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(dir.join("portal-logout.fifo"))?;
    anyhow::ensure!(
        fifo.metadata()?.file_type().is_fifo(),
        "The desktop can't be logged out right now"
    );
    let _ = fs::remove_file(&declined);
    let _ = fs::remove_file(&cancel);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&requested)?;
    let sent = fifo.write_all(b"logout\n");
    drop(fifo);
    let started = Instant::now();
    // Keep the veil up during a normal graceful logout (~1.5-2.5 s) so workspace
    // switches stay one continuous frosted veil. If Plasma has not exited after
    // 3.5 s (e.g. an app popped up an unsaved-document dialog), cancel
    // plasma-shutdown immediately so KDE's 2-minute forced-logout timer can
    // never fire and close Portal, then smoothly uncover the current workspace.
    let stall_limit = Duration::from_millis(3500);
    let mut uncovered_for_prompt = false;
    while sent.is_ok() && is_running() && !declined.exists() {
        if !uncovered_for_prompt && started.elapsed() >= stall_limit {
            uncovered_for_prompt = true;
            let _ = fs::write(&cancel, b"cancel\n");
            compose_overlay::uncover_for_logout_prompt(&app);
            // Wait briefly for portal-logout to stop plasma-shutdown and reset
            // ksmserver so no forced-logout timer remains active.
            let cancel_deadline = Instant::now() + Duration::from_secs(5);
            while is_running() && !declined.exists() && Instant::now() < cancel_deadline {
                thread::sleep(Duration::from_millis(100));
            }
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !uncovered_for_prompt && is_running() && declined.exists() {
        compose_overlay::uncover_for_logout_prompt(&app);
    }
    let _ = fs::remove_file(&requested);
    let _ = fs::remove_file(&cancel);
    sent?;
    anyhow::ensure!(
        !is_running() && LOGOUT_CONFIRMED.load(Ordering::Acquire),
        "Logging out was cancelled or could not finish. Portal kept this workspace."
    );
    compose_overlay::notify_desktop_suspended(&app);
    if uncovered_for_prompt || compose_overlay::is_hidden() {
        compose_overlay::show_compose_return(&app);
    }
    Ok(())
}

/// Cancel and reap the currently tracked desktop session.
///
/// `GuestRuntime::execute` signals the private guest process group and escalates after a
/// bounded grace period. Joining the launch worker here ensures `LAUNCH_RUNNING` is cleared before
/// a Retry Plasma request can start a replacement session.
pub fn stop() {
    let handle = if let Ok(mut state) = launch_state().lock() {
        if let Some(cancel) = state.cancel.take() {
            cancel.raise();
        }
        state.handle.take()
    } else {
        log::error!("Launch registry lock is poisoned; cannot join the guest session");
        None
    };

    // Never block the Android event-loop indefinitely on a guest process. The process worker has
    // its own bounded TERM->KILL path; polling is an additional guard for a broken child or a
    // reader implementation that outlives that path. Dropping an unfinished JoinHandle detaches
    // it safely; LaunchRunningGuard keeps retries barred until the worker really exits.
    join_bounded(handle, "guest launch worker");
}

/// Wait for a session that [`stop`] already cancelled to be gone. Returns at
/// once when none runs or it was not cancelled.
pub fn wait_while_stopping(limit: Duration) {
    let started = Instant::now();
    while is_running()
        && launch_state()
            .lock()
            .is_ok_and(|state| state.cancel.is_none())
        && started.elapsed() < limit
    {
        thread::sleep(Duration::from_millis(50));
    }
}

const STOP_JOIN_BUDGET: Duration = Duration::from_millis(500);

fn join_bounded(handle: Option<JoinHandle<()>>, label: &str) {
    let Some(handle) = handle else { return };
    let deadline = Instant::now() + STOP_JOIN_BUDGET;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if !handle.is_finished() {
        // Expected while the guest's TERM->KILL grace runs; the worker still exits.
        log::info!(
            "{label} did not stop within {STOP_JOIN_BUDGET:?}; detached worker remains cancellation-scoped"
        );
        return;
    }
    if let Err(error) = handle.join() {
        log::error!("{label} panicked while being reaped: {error:?}");
    }
}
