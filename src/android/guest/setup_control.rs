//! What the setup screen's Pause, Resume and Cancel do to a running install,
//! and how far its progress bar is.

use super::setup::{setup_coordinator, InitialPreferencesHandoff, SetupRegistration};
use crate::{
    android::{diagnostics, runtime::tawcroot, utils::compose_overlay},
    core::{
        config::{self, rootfs, APP_FILES_ROOT},
        distro::GuestDistro,
        install_plan::InstallPlan,
        provisioning::{
            InstallOperationState, ProvisioningPhase, ProvisioningSnapshot, RuntimeArtifact,
        },
        setup_gate::{SetupCancelled, SetupGate},
        setup_pace::SetupPace,
        workspaces::{self, SETUP_PAUSED_FILE, SETUP_PROGRESS_FILE},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, RecvTimeoutError, Sender},
        Arc, Mutex, OnceLock, PoisonError,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// The last thing setup does: it starts the desktop and checks it.
pub(super) const FIRST_DESKTOP: &str = "first-desktop";
/// How often the bar moves. The screen glides between the two ends.
const TICK: Duration = Duration::from_millis(500);

pub(super) fn gate() -> &'static Arc<SetupGate> {
    static GATE: OnceLock<Arc<SetupGate>> = OnceLock::new();
    GATE.get_or_init(Arc::default)
}

/// The bar, and whether setup is waiting for a connection.
#[derive(Default)]
struct Bar {
    pace: Option<SetupPace>,
    waiting: bool,
}

static BAR: Mutex<Bar> = Mutex::new(Bar {
    pace: None,
    waiting: false,
});

fn with_bar<T>(change: impl FnOnce(&mut Bar) -> T) -> T {
    change(&mut BAR.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Seconds a step takes, from installs measured on two flagship
/// devices. Only their proportions matter: a step that counts its work
/// corrects its own, and the bar bends rather than leaps where one is wrong.
fn seconds(step: &str, distro: GuestDistro, plan: &InstallPlan) -> f64 {
    let debian = distro == GuestDistro::Debian13;
    match step {
        // After the last byte: the end of unpacking, and the checks.
        "debian-runtime" => 4.0,
        "arch-keyring" => 2.0,
        "mesa-kgsl-layer" => 2.0,
        "flatpak-gl" if debian => 10.0,
        "plasma-wayland" => 3.5,
        "desktop-login" if debian => 7.0,
        "desktop-login" => 1.2,
        "omarchy-session" => 0.6,
        "mozilla-firefox" => 12.0,
        "omarchy-keyring" => 9.0,
        "omarchy-gpu" => 11.0,
        "optional-apps" if distro.supports_pacman_updates() => 220.0,
        "optional-apps" => {
            let megabytes: u32 = plan
                .selected_apps()
                .iter()
                .map(|app| app.installed_mb())
                .sum();
            16.0 + 10.0 * plan.selected_apps().len() as f64 + f64::from(megabytes) / 25.0
        }
        FIRST_DESKTOP if distro == GuestDistro::ArchArm => 4.0,
        FIRST_DESKTOP if debian => 6.0,
        FIRST_DESKTOP => 9.0,
        _ => 0.1,
    }
}

/// A new run of setup over `steps`. The bar goes on from where it was.
pub(super) fn start_bar(steps: &[&str], plan: &InstallPlan) {
    let distro = config::active_distro();
    let from = with_bar(|bar| bar.pace.as_ref().map(SetupPace::shown)).unwrap_or_else(|| {
        let paused = read_pause().map_or(0.0, |pause| pause.shown);
        read_progress().max(paused)
    });
    let steps = steps
        .iter()
        .chain([&FIRST_DESKTOP])
        .map(|step| ((*step).to_owned(), seconds(step, distro, plan)));
    let pace = SetupPace::new(steps, from);
    with_bar(|bar| {
        *bar = Bar {
            pace: Some(pace),
            waiting: false,
        }
    });
}

pub(super) fn begin_step(name: &str) {
    with_bar(|bar| {
        if let Some(pace) = &mut bar.pace {
            pace.begin(name);
        }
    });
}

/// How much of a step's own work is done, 0 to 1.
pub(super) fn step_share(name: &str, share: f32) {
    with_bar(|bar| {
        if let Some(pace) = &mut bar.pace {
            pace.share(name, f64::from(share));
        }
    });
}

/// Every snapshot setup publishes passes here on its way to the screen.
/// What a paused worker still has to say is shown as paused.
pub(super) fn observe(mut snapshot: ProvisioningSnapshot) -> ProvisioningSnapshot {
    with_bar(|bar| {
        bar.waiting = snapshot.is_waiting();
        if let (Some(pace), Some(amounts)) = (&mut bar.pace, snapshot.amounts) {
            pace.transfer(amounts.downloaded, amounts.unpacked, amounts.total);
        }
    });
    let working = !matches!(
        snapshot.phase,
        ProvisioningPhase::Idle | ProvisioningPhase::Complete | ProvisioningPhase::Failed
    );
    if working && gate().is_paused() {
        snapshot.phase = ProvisioningPhase::Paused;
    }
    snapshot
}

/// Moves the bar for as long as it lives.
pub(super) struct BarTicker {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl BarTicker {
    pub(super) fn start(registration: SetupRegistration) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("setup-bar".to_owned())
            .spawn(move || {
                let mut last = Instant::now();
                let mut saved = None;
                loop {
                    let now = Instant::now();
                    let shown = with_bar(|bar| {
                        let held = bar.waiting || gate().is_closed();
                        bar.pace.as_mut().map(|pace| {
                            pace.hold(held);
                            pace.advance(now.duration_since(last).as_secs_f64())
                        })
                    });
                    last = now;
                    if let Some(shown) = shown {
                        publish_bar(&registration, shown);
                        let percent = (shown * 100.0) as u32;
                        if saved != Some(percent) {
                            saved = Some(percent);
                            save_progress(shown);
                        }
                    }
                    if stopped.recv_timeout(TICK) != Err(RecvTimeoutError::Timeout) {
                        return;
                    }
                }
            })
            .ok();
        Self {
            stop: Some(stop),
            thread,
        }
    }
}

impl Drop for BarTicker {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn publish_bar(registration: &SetupRegistration, shown: f64) {
    if let Some(android_app) = registration.android_app() {
        compose_overlay::publish_install_progress(&android_app, shown as f32, stoppable());
    }
}

/// After the last snapshot of a run that didn't finish.
pub(super) fn publish_stopped_bar(registration: &SetupRegistration) {
    if let Some(shown) = with_bar(|bar| bar.pace.as_ref().map(SetupPace::shown)) {
        publish_bar(registration, shown);
    }
}

/// The desktop is about to start in Portal's window, or an installed system
/// is only being checked: too late for Pause and Cancel.
fn stoppable() -> bool {
    setup_coordinator().lock().is_ok_and(|coordinator| {
        coordinator.install_plan.is_some()
            && !coordinator.finishing
            && match coordinator.state {
                InstallOperationState::Running => true,
                InstallOperationState::Failed => !matches!(
                    coordinator.initial_preferences_handoff,
                    InitialPreferencesHandoff::Pending(_) | InitialPreferencesHandoff::Launched(_)
                ),
                InstallOperationState::Idle | InstallOperationState::Complete => false,
            }
    }) && !RuntimeArtifact::is_installed(&rootfs())
}

/// From here on setup can't be paused or cancelled. A pause or cancel that
/// was quicker counts first.
pub(super) fn enter_finish() -> Result<(), SetupCancelled> {
    loop {
        gate().pass()?;
        let Ok(mut coordinator) = setup_coordinator().lock() else {
            return Ok(());
        };
        if !gate().is_closed() {
            coordinator.finishing = true;
            return Ok(());
        }
    }
}

/// Where a paused setup was, for the next time Portal opens.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Pause {
    progress: u16,
    message: String,
    shown: f64,
}

fn pause_path() -> PathBuf {
    config::workspace_dir().join(SETUP_PAUSED_FILE)
}

fn read_pause() -> Option<Pause> {
    serde_json::from_str(&fs::read_to_string(pause_path()).ok()?).ok()
}

fn progress_path() -> PathBuf {
    config::workspace_dir().join(SETUP_PROGRESS_FILE)
}

fn save_progress(shown: f64) {
    let saved =
        crate::core::provisioning::write_atomic(&progress_path(), shown.to_string().as_bytes());
    if let Err(error) = saved {
        log::warn!("Setup's progress won't outlive this process: {error:#}");
    }
}

/// Where the bar was when Portal was closed in the middle of setup.
fn read_progress() -> f64 {
    fs::read_to_string(progress_path())
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|shown| shown.is_finite())
        .unwrap_or(0.0)
}

/// Setup is done, or begins anew.
pub(super) fn forget_progress() {
    let _ = fs::remove_file(progress_path());
}

/// Ends the Linux commands an earlier Portal process left running when it was
/// closed in the middle of setup, so that none works beside this run's.
pub(super) fn end_leftover_commands() {
    for _ in 0..40 {
        if tawcroot::signal_guests(libc::SIGKILL) == 0 {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    log::warn!("Linux commands of an earlier setup are still running");
}

/// A setup the user left paused stays paused when Portal opens again.
/// Returns what the screen shows meanwhile.
pub(super) fn restore_pause() -> Option<ProvisioningSnapshot> {
    let pause = read_pause()?;
    gate().pause();
    Some(ProvisioningSnapshot::update(
        ProvisioningPhase::Preparing,
        pause.progress,
        pause.message,
    ))
}

/// Begin and Try again always run.
pub(super) fn forget_pause() {
    let _ = fs::remove_file(pause_path());
    gate().reset();
}

/// JNI: stop working on the install until [`resume_install`].
pub fn pause_install() -> bool {
    if !stoppable() {
        return false;
    }
    let (registration, snapshot) = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.finishing || coordinator.state != InstallOperationState::Running {
            return false;
        }
        gate().pause();
        (
            coordinator.registration.clone(),
            coordinator.snapshot.clone(),
        )
    };
    let pause = Pause {
        progress: snapshot.progress,
        message: snapshot.message.clone(),
        shown: with_bar(|bar| bar.pace.as_ref().map_or(0.0, SetupPace::shown)),
    };
    let saved = serde_json::to_vec(&pause)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::core::provisioning::write_atomic(&pause_path(), &bytes));
    if let Err(error) = saved {
        log::warn!("Setup's pause won't outlive this process: {error:#}");
    }
    diagnostics::host_event("setup-pause", &snapshot.message);
    hold_guest_commands();
    if let Some(registration) = registration {
        super::setup::publish_snapshot(&registration, snapshot);
    }
    true
}

/// JNI: go on where the pause was.
pub fn resume_install() -> bool {
    let (registration, snapshot) = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state != InstallOperationState::Running {
            return false;
        }
        (
            coordinator.registration.clone(),
            coordinator.snapshot.clone(),
        )
    };
    let _ = fs::remove_file(pause_path());
    gate().resume();
    diagnostics::host_event("setup-resume", &snapshot.message);
    if let Some(registration) = registration {
        super::setup::publish_snapshot(&registration, snapshot);
    }
    true
}

/// Stops the Linux commands of a paused setup where they are, apt or pacman
/// in the middle of a package included, and lets them go on afterwards.
/// Setup is the only thing running commands while it can be paused.
fn hold_guest_commands() {
    let held = thread::Builder::new()
        .name("setup-pause".to_owned())
        .spawn(|| {
            let mut wait = Duration::from_millis(300);
            while gate().is_paused() {
                // Again and again: one may have been starting another.
                let since = Instant::now();
                tawcroot::signal_guests(libc::SIGSTOP);
                gate().wait_change(wait);
                wait = (wait * 2).min(Duration::from_secs(5));
                tawcroot::note_held(since.elapsed());
            }
            tawcroot::signal_guests(libc::SIGCONT);
        });
    if let Err(error) = held {
        log::warn!("Linux commands keep running through the pause: {error}");
    }
}

/// Whether an install worker is running, and who waits for its end.
static WORKER: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());

pub(super) fn worker_runs(running: bool) {
    *WORKER.0.lock().unwrap_or_else(PoisonError::into_inner) = running;
    WORKER.1.notify_all();
}

/// JNI, off the main thread: give up the install and erase what it has done.
/// Setup is then back at its choices. Returns why not, if it can't.
pub fn cancel_install() -> Option<String> {
    const TOO_LATE: &str = "Setup is almost done, so it can’t be cancelled any more.";
    if !stoppable() {
        return Some(TOO_LATE.into());
    }
    {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return Some("Portal couldn’t cancel setup.".into());
        };
        if coordinator.finishing {
            return Some(TOO_LATE.into());
        }
        gate().cancel();
    }
    diagnostics::host_event("setup-cancel", "requested");
    {
        let mut running = WORKER.0.lock().unwrap_or_else(PoisonError::into_inner);
        while *running {
            // Its Linux commands have nothing left to finish.
            tawcroot::signal_guests(libc::SIGKILL);
            running = WORKER
                .1
                .wait_timeout(running, Duration::from_millis(200))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
    let finished = setup_coordinator()
        .lock()
        .is_ok_and(|coordinator| coordinator.state == InstallOperationState::Complete);
    if finished {
        gate().reset();
        return Some(TOO_LATE.into());
    }
    tawcroot::signal_guests(libc::SIGKILL);
    let app_files = Path::new(APP_FILES_ROOT);
    let id = workspaces::Registry::load(app_files).active;
    let erased = workspaces::delete_files(app_files, &id).and_then(|()| {
        Ok(fs::create_dir_all(workspaces::workspace_dir(
            app_files, &id,
        ))?)
    });
    if let Err(error) = erased {
        // Begin clears or refuses whatever is left.
        log::error!("Could not erase a cancelled setup: {error:#}");
    }
    let snapshot = ProvisioningSnapshot::update(
        ProvisioningPhase::Idle,
        0,
        "Portal setup is ready to begin.",
    );
    let registration = {
        let Ok(mut coordinator) = setup_coordinator().lock() else {
            return Some("Portal couldn’t cancel setup.".into());
        };
        coordinator.state = InstallOperationState::Idle;
        coordinator.install_plan = None;
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Idle;
        coordinator.pending_initial_preferences_failure = None;
        coordinator.registration.clone()
    };
    with_bar(|bar| *bar = Bar::default());
    gate().reset();
    diagnostics::host_event("setup-cancel", "erased");
    if let Some(registration) = registration {
        super::setup::publish_snapshot(&registration, snapshot);
        if let Some(android_app) = registration.android_app() {
            compose_overlay::publish_install_progress(&android_app, 0.0, false);
        }
    }
    None
}
