use super::process::ArchProcess;
use crate::android::utils::thread::spawn_named;
use crate::android::{diagnostics, utils::webview_handoff};
use crate::core::runtime::{BindMount, LinuxRuntime};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

static LAUNCH_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct LaunchState {
    cancel: Option<Arc<AtomicBool>>,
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

static SESSION_ENDED: AtomicBool = AtomicBool::new(false);

/// Whether the user ended the Plasma session since the last call.
pub fn take_session_ended() -> bool {
    SESSION_ENDED.swap(false, Ordering::AcqRel)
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
                .unwrap_or(text.lines().next().unwrap_or_default())
                .trim()
                .chars()
                .take(512)
                .collect::<String>()
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| format!("marker={name}"));
    format!("Plasma startup failed ({name}): {details}")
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
/// daemons that keep sockets there (PipeWire) call this before they start:
/// the lock is held while clearing, so a socket made meanwhile is never swept
/// away with the stale directory it lands in.
pub fn clear_stale_guest_tmp(rootfs: &Path) {
    let Some(&boot) = PROCESS_STARTED.get() else {
        return;
    };
    let mut cleared = GUEST_TMP_CLEARED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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

/// Watch the guest's durable crash/failure markers independently of Wayland redraws. The monitor
/// wakes the waiting winit loop as soon as a KWin startup attempt enters graphical recovery, so a
/// blank/suspended surface cannot hide the actionable Android error page.
fn spawn_failure_monitor(cancel: Arc<AtomicBool>) -> JoinHandle<()> {
    spawn_named("portal-monitor", move || {
        let runtime = crate::android::runtime::guest::GuestRuntime::active();
        let state_dir = runtime.rootfs_path().join("var/lib/localdesktop/session");
        // The DNS sync below calls into Java every 5 s. Stay attached for the
        // whole session: attaching and detaching each time built a new Java
        // thread object per call. The attachment ends with this thread.
        let app = crate::android::utils::application_context::get_application_context().android_app;
        // SAFETY: the AndroidApp's VM pointer is valid for the process lifetime.
        if let Ok(vm) = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut _) } {
            let _ = vm.attach_current_thread_permanently();
            crate::android::utils::thread::restore_name();
        }
        let mut last_net_sync = Instant::now();
        let mut last_procfs = Instant::now();
        let mut last_cpu = Instant::now();
        while !cancel.load(Ordering::Acquire) {
            for name in ["plasma-failed", "kwin-crash"] {
                let path = state_dir.join(name);
                if path.is_file() {
                    report_failure(marker_reason(&path, name));
                }
            }
            if last_net_sync.elapsed() >= Duration::from_secs(5) {
                last_net_sync = Instant::now();
                crate::android::guest::setup::sync_guest_network_config(runtime.rootfs_path());
            }
            if last_procfs.elapsed() >= Duration::from_secs(2) {
                last_procfs = Instant::now();
                crate::android::guest_procfs::refresh();
            } else if last_cpu.elapsed() >= Duration::from_millis(500) {
                last_cpu = Instant::now();
                crate::android::guest_procfs::refresh_cpu();
            }
            // Markers only need noticing promptly, not within 100 ms; stay
            // well under STOP_JOIN_BUDGET so a stop still joins cleanly.
            thread::sleep(Duration::from_millis(250));
        }
        crate::android::guest_procfs::forget_steam();
    })
}

static NEXT_SESSION_OWNER: AtomicI64 = AtomicI64::new(1);

struct LaunchRunningGuard {
    owner: i64,
    cancel: Arc<AtomicBool>,
    failure_monitor: Option<JoinHandle<()>>,
}

impl LaunchRunningGuard {
    fn new(cancel: Arc<AtomicBool>) -> Self {
        let owner = NEXT_SESSION_OWNER.fetch_add(1, Ordering::Relaxed);
        let app = crate::android::utils::application_context::get_application_context().android_app;
        crate::android::utils::ndk::set_desktop_session_active(&app, owner, true);
        Self {
            owner,
            cancel,
            failure_monitor: None,
        }
    }
}

impl Drop for LaunchRunningGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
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
    let _trace = crate::android::anland::sys::trace::section(c"portal.prepareDesktop");
    clear_failure_markers();
    // A refreshed graphics driver that keeps failing to draw a desktop is
    // swapped back for the previous one before this session starts.
    if crate::android::anland::is_anland_requested()
        && crate::core::config::active_distro().uses_host_mesa_layer()
    {
        crate::android::guest::mesa_layer::trial_before_launch();
    }

    let runtime = crate::android::runtime::guest::GuestRuntime::active();
    let rootfs = runtime.rootfs_path();
    let committed =
        crate::core::provisioning::RuntimeArtifact::for_active_workspace().is_bootable(rootfs);
    let pending_initial_preferences =
        !committed && crate::android::guest::setup::can_launch_pending_initial_preferences(rootfs);
    if !committed && !pending_initial_preferences {
        log::error!("Refusing to launch an incomplete or incompatible Debian runtime");
        return Err(
            "Debian runtime is incomplete or incompatible. Portal preserved it instead of replacing user data; export diagnostics before repairing the guest.",
        );
    }
    if pending_initial_preferences {
        log::info!("Launching provisional Plasma session to apply initial preferences");
    }
    log::info!("launch: active runtime rootfs is {}", rootfs.display());
    if crate::android::guest::setup::take_prepared_anland_launch() {
        // The explicit Anland repair worker already refreshed Portal-owned
        // session support. A normal launch below now preserves the committed
        // user's home and Plasma configuration too.
        log::info!("launch: using validated Anland repair handoff assets");
    } else if let Err(error) = {
        let started = Instant::now();
        let synced = crate::android::guest::setup::try_sync_session_runtime_files(rootfs, 1);
        // Plasma can't start until this is done, so it counts in every switch.
        diagnostics::host_event(
            "launch",
            &format!("session-files sync_ms={}", started.elapsed().as_millis()),
        );
        synced
    } {
        log::error!("Portal session integration repair failed: {error:#}");
        return Err(
            "Portal could not repair its desktop session files. Tap Retry Plasma to try again.",
        );
    }
    clear_stale_guest_tmp(rootfs);
    crate::android::backend::wayland::output_state::republish_guest_output_state(rootfs);
    crate::android::ime::start_ime_fifo_listener(rootfs);
    Ok((
        committed,
        crate::android::guest::setup::library_overlay_binds(rootfs),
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
    // Claim foreground importance while the launch is still eligible, and
    // publish cancellation before releasing the registry lock to stop().
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = LaunchRunningGuard::new(cancel.clone());
    state.cancel = Some(cancel.clone());

    let thread_cancel = cancel;
    let handle = spawn_named("desktop-launch", move || {
        let mut guard = guard;
        if thread_cancel.load(Ordering::Acquire) {
            return;
        }
        let prepared = prepare_session_runtime();
        if thread_cancel.load(Ordering::Acquire) {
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

        if let Err(error) = crate::android::guest::setup::prepare_desktop_login(committed) {
            log::error!("Refusing graphical launch: {error:#}");
            report_failure(format!(
                "Portal could not prepare the Linux desktop user: {error:#}"
            ));
            return;
        }
        crate::android::guest::setup::spawn_background_installs();

        // Clean up potential leftover files for display :1 in one guest process.
        ArchProcess {
            command: "rm -f /tmp/.X1-lock /tmp/.X11-unix/X1".into(),
            user: None,
            log: None,
        }
        .run_with_cancel(thread_cancel.clone());

        let runtime = crate::android::runtime::guest::GuestRuntime::active();
        let username = crate::core::desktop_account::active_desktop_user(runtime.rootfs_path());
        crate::android::guest::setup::sync_guest_network_config(runtime.rootfs_path());
        crate::android::battery::sync(runtime.rootfs_path());

        let started = Instant::now();
        let broker_environment = crate::android::clipboard::ClipboardBridge::broker_environment();
        // Project Anland: the GPU session needs its broker-socket dir, the
        // Mesa freedreno overlay and the KWin Anland environment.
        let anland = crate::android::anland::is_anland_requested();
        let mut extra_env: Vec<(String, String)> = Vec::new();
        let mut extra_binds: Vec<crate::core::runtime::BindMount> = Vec::new();
        if anland {
            extra_env = crate::android::anland::guest_mesa_env();
            extra_binds = crate::android::anland::session_binds();
            extra_env.extend(crate::android::backend::video_decode::guest_env());
            extra_binds.extend(crate::android::backend::video_decode::session_binds());
            // The broker socket dir must exist before proot binds it. Never
            // remove the socket file here: the Anland session binds it at
            // resume time, before this launch worker runs (unlinking a live
            // broker socket makes the guest path ENOENT while the listener
            // survives unlinked).
            let sock_dir = crate::android::anland::host_socket_path()
                .parent()
                .map(|p| p.to_path_buf());
            if let Some(dir) = sock_dir {
                let _ = std::fs::create_dir_all(&dir);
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
        // Abstract AF_UNIX listener owned by ScreenInhibition in PortalActivity.
        extra_env.push((
            "PORTAL_SCREEN_INHIBIT_SOCKET".into(),
            format!("portal-screen-inhibit.{}", std::process::id()),
        ));
        let broker_environment = broker_environment.into_iter().chain(extra_env);
        let output = ArchProcess {
            // Graphical login is a fixed, validated unprivileged boundary;
            // legacy config commands must not restore a root Plasma session.
            command: "/usr/local/bin/startplasma-localdesktop".into(),
            user: Some(username),
            log: Some(Arc::new(|it| log::info!("guest-session: {}", it))),
        }
        .run_session(thread_cancel.clone(), broker_environment, extra_binds);
        crate::android::anland::consumer::note_desktop_session_ended();
        let status = output.status.code();
        diagnostics::desktop_exit(
            status,
            started.elapsed().as_millis(),
            thread_cancel.load(Ordering::Acquire),
        );
        let planned = output.status.success() || thread_cancel.load(Ordering::Acquire);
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
        // A session ended by `stop()` was ended on purpose (Retry Plasma, a
        // graphics repair, a system update); its signal exit is no failure.
        if !output.status.success() && !thread_cancel.load(Ordering::Acquire) {
            report_failure(format!("Desktop session exited with status {status:?}"));
        } else if output.status.success() && !thread_cancel.load(Ordering::Acquire) {
            // The launcher exits 0 only when the user ended the session
            // (Log out / Restart / Shut down): close Portal.
            SESSION_ENDED.store(true, Ordering::Release);
            diagnostics::host_event("desktop-logout", "session ended by the user");
            webview_handoff::wake_event_loop();
        }
    });

    state.handle = Some(handle);
}

/// Cancel and reap the currently tracked Plasma/PRoot session.
///
/// `ArchProcess::run_with_cancel` signals the private PRoot process group and escalates after a
/// bounded grace period. Joining the launch worker here ensures `LAUNCH_RUNNING` is cleared before
/// a Retry Plasma request can start a replacement session.
pub fn stop() {
    let handle = if let Ok(mut state) = launch_state().lock() {
        if let Some(cancel) = state.cancel.take() {
            cancel.store(true, Ordering::Release);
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

const STOP_JOIN_BUDGET: Duration = Duration::from_millis(500);

fn join_bounded(handle: Option<JoinHandle<()>>, label: &str) {
    let Some(handle) = handle else { return };
    let deadline = Instant::now() + STOP_JOIN_BUDGET;
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if !handle.is_finished() {
        // Expected while PRoot's TERM->KILL grace runs; the worker still exits.
        log::info!(
            "{label} did not stop within {:?}; detached worker remains cancellation-scoped",
            STOP_JOIN_BUDGET
        );
        return;
    }
    if let Err(error) = handle.join() {
        log::error!("{label} panicked while being reaped: {error:?}");
    }
}
