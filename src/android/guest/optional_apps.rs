//! Optional apps on an installed runtime: the Return screen's app manager,
//! and the install/remove worker it shares with first-run setup.
//!
//! Policy (which packages, which commands, what a device needs) lives in
//! `crate::core::optional_apps`; this module runs it in the guest and
//! reports per-app progress to Compose. Installs run beside a live Plasma
//! session: they only add packages, so nothing running loses its libraries.

use super::{
    arch_aur::aur_setup_busy,
    arch_mirrors::rank_arch_mirrors_if_default,
    arch_shell_switch::shell_switch_busy,
    steam::{install_steam, sync_steam_integration},
};
use crate::{
    android::{
        diagnostics,
        runtime::guest::GuestRuntime,
        utils::{application_context::get_application_context, compose_overlay},
    },
    core::{
        config::rootfs,
        install_plan::{optional_app_catalog, OptionalApp},
        optional_apps::{
            install_command_for, installed_packages, installed_pacman_packages, is_installed,
            prepare_package_manager_command, remove_command_for, unavailable_reason,
            DeviceCapabilities, OPTIONAL_APPS_LOG, STEAM_MARKER_REL, STEAM_ROOT_HOME_REL,
        },
        pacman_updates::{is_download_failure, DOWNLOAD_ATTEMPTS, DOWNLOAD_RETRY_DELAY},
        runtime::ProcessSpec,
        system_updates::{overall_progress, parse_apt_status, AptStatus},
    },
};
use anyhow::Context;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

pub(super) const PUBLISH_INTERVAL: Duration = Duration::from_millis(150);

/// Progress sink: overall percent and a short status line.
pub(super) type Progress = Arc<dyn Fn(u16, String) + Send + Sync>;

/// Per-app state codes shared with Kotlin (`ComposeOverlay.APP_*`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppState {
    Absent,
    Installed,
    Queued,
    Installing,
    Removing,
    Failed,
}

impl AppState {
    pub const fn code(self) -> i32 {
        match self {
            Self::Absent => 0,
            Self::Installed => 1,
            Self::Queued => 2,
            Self::Installing => 3,
            Self::Removing => 4,
            Self::Failed => 5,
        }
    }

    const fn busy(self) -> bool {
        matches!(self, Self::Queued | Self::Installing | Self::Removing)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Install,
    Remove,
}

#[derive(Clone, Debug)]
struct Entry {
    state: AppState,
    progress: u16,
    message: String,
}

struct Coordinator {
    loaded_root: Option<std::path::PathBuf>,
    entries: HashMap<OptionalApp, Entry>,
    queue: VecDeque<(OptionalApp, Action)>,
    worker: bool,
}

fn coordinator() -> &'static Mutex<Coordinator> {
    static COORDINATOR: OnceLock<Mutex<Coordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| {
        Mutex::new(Coordinator {
            loaded_root: None,
            entries: HashMap::new(),
            queue: VecDeque::new(),
            worker: false,
        })
    })
}

pub(super) fn root() -> std::path::PathBuf {
    rootfs()
}

/// Whether an install, removal, Arch shell switch, AUR setup, or username
/// rename owns package management or workspace state right now.
pub fn is_busy() -> bool {
    shell_switch_busy()
        || aur_setup_busy()
        || crate::android::guest::desktop_account::rename_busy()
        || queue_busy()
}

/// Whether an app is being installed or removed, or waits for it.
pub(super) fn queue_busy() -> bool {
    coordinator().lock().map_or(true, |coordinator| {
        coordinator.worker || !coordinator.queue.is_empty()
    })
}

/// What this device offers, for the catalog's availability column.
pub fn device_capabilities() -> DeviceCapabilities {
    // SAFETY: sysconf has no preconditions.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    DeviceCapabilities {
        anland: crate::android::anland::is_anland_requested(),
        kgsl: crate::android::anland::kgsl_available(),
        page_size: usize::try_from(page_size).unwrap_or(0),
    }
}

/// The catalog the pickers show, with this device's availability.
pub fn catalog() -> String {
    let caps = device_capabilities();
    let distro = crate::core::config::active_distro();
    optional_app_catalog(distro, |app| {
        unavailable_reason(app, caps, distro).map(str::to_owned)
    })
}

fn installed_now(fs_root: &Path) -> HashSet<OptionalApp> {
    let distro = crate::core::config::active_distro();
    let installed = if distro.supports_apt_updates() {
        fs::read_to_string(fs_root.join("var/lib/dpkg/status"))
            .map_or_default(|status| installed_packages(&status))
    } else {
        installed_pacman_packages(&fs_root.join("var/lib/pacman/local"))
    };
    let steam = fs_root.join(STEAM_MARKER_REL).is_file();
    OptionalApp::ALL
        .into_iter()
        .filter(|&app| is_installed(app, distro, &installed, steam))
        .collect()
}

fn idle_entry(installed: bool) -> Entry {
    Entry {
        state: if installed {
            AppState::Installed
        } else {
            AppState::Absent
        },
        progress: 0,
        message: String::new(),
    }
}

/// Refresh idle entries from the guest; busy and failed ones keep their
/// state until the worker or the user changes it (or the workspace changes).
fn refresh(coordinator: &mut Coordinator) {
    let current_root = root();
    let switched = coordinator.loaded_root.as_deref() != Some(current_root.as_path());
    let installed = installed_now(&current_root);
    for app in OptionalApp::ALL {
        let entry = coordinator
            .entries
            .entry(app)
            .or_insert_with(|| idle_entry(false));
        if switched || (!entry.state.busy() && entry.state != AppState::Failed) {
            *entry = idle_entry(installed.contains(&app));
        }
    }
    coordinator.loaded_root = Some(current_root);
}

/// `id state progress message` per app, in catalog order.
fn state_text(coordinator: &Coordinator) -> String {
    OptionalApp::ALL
        .iter()
        .filter_map(|app| {
            let entry = coordinator.entries.get(app)?;
            Some(format!(
                "{}\t{}\t{}\t{}",
                app.id(),
                entry.state.code(),
                entry.progress,
                entry.message.replace(['\t', '\n'], " ")
            ))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Rehydrate the Return screen's app manager.
pub fn publish_current(android_app: &winit::platform::android::activity::AndroidApp) {
    let text = {
        let Ok(mut coordinator) = coordinator().lock() else {
            return;
        };
        if !coordinator.worker {
            refresh(&mut coordinator);
        }
        state_text(&coordinator)
    };
    compose_overlay::publish_optional_apps_state(android_app, &text);
}

fn publish() {
    publish_current(&get_application_context().android_app);
}

fn set_entry(app: OptionalApp, change: impl FnOnce(&mut Entry)) {
    if let Ok(mut coordinator) = coordinator().lock() {
        if let Some(entry) = coordinator.entries.get_mut(&app) {
            change(entry);
        }
    }
    publish();
}

/// Queue an install or removal the user asked for. Returns false when the
/// request cannot be accepted (unknown app, unavailable here, or another
/// Portal operation owns apt).
pub fn request(app_id: &str, install: bool) -> bool {
    let Some(app) = OptionalApp::from_id(app_id) else {
        log::warn!("optional-apps: ignoring unknown app {app_id:?}");
        return false;
    };
    if !crate::core::provisioning::RuntimeArtifact::is_installed(&root()) {
        log::warn!("optional-apps: the runtime is not a completed Portal install");
        return false;
    }
    if crate::android::guest::system_updates::update_in_progress() {
        log::warn!("optional-apps: a system update is running");
        return false;
    }
    if crate::android::workspace_switch::in_progress() {
        log::warn!("optional-apps: a workspace switch is running");
        return false;
    }
    if install {
        if let Some(reason) = unavailable_reason(
            app,
            device_capabilities(),
            crate::core::config::active_distro(),
        ) {
            log::warn!("optional-apps: {} is unavailable: {reason}", app.id());
            return false;
        }
    }
    let action = if install {
        Action::Install
    } else {
        Action::Remove
    };
    let spawn = {
        let Ok(mut coordinator) = coordinator().lock() else {
            return false;
        };
        if coordinator.loaded_root.as_deref() != Some(root().as_path()) {
            refresh(&mut coordinator);
        }
        let Some(entry) = coordinator.entries.get_mut(&app) else {
            return false;
        };
        if entry.state.busy() {
            return true;
        }
        let installed = entry.state == AppState::Installed;
        if install == installed && entry.state != AppState::Failed {
            return true;
        }
        entry.state = AppState::Queued;
        entry.progress = 0;
        entry.message = String::new();
        coordinator.queue.push_back((app, action));
        !std::mem::replace(&mut coordinator.worker, true)
    };
    publish();
    if spawn {
        thread::spawn(run_queue);
    }
    true
}

fn run_queue() {
    loop {
        let next = coordinator().lock().ok().and_then(|mut coordinator| {
            let next = coordinator.queue.pop_front();
            if next.is_none() {
                coordinator.worker = false;
            }
            next
        });
        let Some((app, action)) = next else {
            break;
        };
        set_entry(app, |entry| {
            entry.state = match action {
                Action::Install => AppState::Installing,
                Action::Remove => AppState::Removing,
            };
            entry.progress = 1;
            "Preparing…".clone_into(&mut entry.message);
        });
        // The update checker and the system updater use apt too.
        let _apt = crate::android::guest::system_updates::apt_lock();
        let outcome = std::panic::catch_unwind(|| match action {
            Action::Install => install(app, entry_progress(app)),
            Action::Remove => remove(app),
        })
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the app worker panicked")));
        match outcome {
            Ok(()) => {
                diagnostics::host_event(
                    "optional-app",
                    &format!("{} {:?} complete", app.id(), action),
                );
                let installed = installed_now(&root()).contains(&app);
                set_entry(app, |entry| *entry = idle_entry(installed));
            }
            Err(error) => {
                let detail = format!("{error:#}");
                log::error!("optional-apps: {} {action:?} failed: {detail}", app.id());
                diagnostics::host_event("optional-app-failed", &format!("{} {detail}", app.id()));
                set_entry(app, |entry| {
                    entry.state = AppState::Failed;
                    entry.message = detail;
                });
            }
        }
    }
    publish();
}

fn entry_progress(app: OptionalApp) -> Progress {
    Arc::new(move |progress, message| {
        set_entry(app, |entry| {
            entry.progress = entry.progress.max(progress);
            entry.message = message;
        });
    })
}

pub(super) fn log_tail(bytes: &[u8]) -> String {
    last_lines(bytes, 4)
}

/// The last `count` lines of a command's output, on one line.
pub(super) fn last_lines(bytes: &[u8], count: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join(" | ")
}

/// Run guest shell as root with apt status on fd 3 reported through
/// `progress`, scaled into `[from, to]`.
pub(super) fn run_apt(command: &str, from: u16, to: u16, progress: Progress) -> anyhow::Result<()> {
    let last_publish = Mutex::new(
        Instant::now()
            .checked_sub(PUBLISH_INTERVAL)
            .unwrap_or_else(Instant::now),
    );
    run_apt_lines(command, move |line| {
        let Some(status) = parse_apt_status(line) else {
            return;
        };
        let Ok(mut last) = last_publish.lock() else {
            return;
        };
        if last.elapsed() < PUBLISH_INTERVAL {
            return;
        }
        *last = Instant::now();
        let Some(overall) = overall_progress(&status) else {
            return;
        };
        let scaled = from + (u32::from(overall) * u32::from(to - from) / 100) as u16;
        let message = match &status {
            AptStatus::Download(_) => "Downloading…".to_owned(),
            AptStatus::Install(_, message) => crate::core::system_updates::friendly_status(message),
            AptStatus::Error(_) => return,
        };
        progress(scaled, message);
    })
}

/// Run guest shell as root, handing every fd 3 line (apt status and any
/// markers the command echoes there) to `on_line`.
fn run_apt_lines(
    command: &str,
    on_line: impl Fn(&str) + Send + Sync + 'static,
) -> anyhow::Result<()> {
    crate::android::guest::system_updates::sync_apt_policy(&root())?;
    let last_error = Arc::new(Mutex::new(None::<String>));
    let callback_error = last_error.clone();
    let shell = format!(
        "exec 3>&1 >>{OPTIONAL_APPS_LOG} 2>&1; echo \"== Portal optional apps $(date -Is) ==\"; {command}"
    );
    let output = GuestRuntime::active().execute(
        ProcessSpec::new(shell)
            .with_env("DEBIAN_FRONTEND", "noninteractive")
            .with_env("APT_LISTCHANGES_FRONTEND", "none"),
        Some(Arc::new(move |line: String| {
            if let Some(AptStatus::Error(message)) = parse_apt_status(&line) {
                if let Ok(mut error) = callback_error.lock() {
                    *error = Some(message);
                }
                return;
            }
            on_line(&line);
        })),
        None,
    );
    if !output.status.success() {
        let detail = last_error
            .lock()
            .ok()
            .and_then(|error| error.clone())
            .unwrap_or_else(|| {
                format!(
                    "apt exited with status {:?} {}",
                    output.status.code(),
                    log_tail(&output.stderr)
                )
            });
        anyhow::bail!("{detail}; see {OPTIONAL_APPS_LOG}");
    }
    Ok(())
}

/// Run a pacman command inside the guest as root, logging every line to
/// `OPTIONAL_APPS_LOG` and forwarding lines to `on_line`. The command runs
/// again when only a download failed.
pub(super) fn run_pacman_lines(
    command: &str,
    on_line: impl Fn(&str) + Send + Sync + 'static,
) -> anyhow::Result<()> {
    let on_line: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(on_line);
    let mut attempt = 1;
    loop {
        let Err(error) = run_pacman_lines_once(command, on_line.clone()) else {
            return Ok(());
        };
        if attempt >= DOWNLOAD_ATTEMPTS || !is_download_failure(&format!("{error:#}")) {
            return Err(error);
        }
        log::warn!("optional-apps: download failed, running pacman again: {error:#}");
        attempt += 1;
        thread::sleep(DOWNLOAD_RETRY_DELAY);
    }
}

fn run_pacman_lines_once(
    command: &str,
    on_line: Arc<dyn Fn(&str) + Send + Sync>,
) -> anyhow::Result<()> {
    use std::io::Write;

    // One that was killed, by Android or with Portal, leaves its lock behind.
    if crate::core::config::active_distro().uses_pacman() {
        if let Err(error) = super::system_updates::clear_stale_pacman_lock(&root()) {
            log::warn!("optional-apps: left pacman's lock in place: {error:#}");
        }
    }
    let log_path = root().join(OPTIONAL_APPS_LOG.trim_start_matches('/'));
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let log_file = Arc::new(Mutex::new(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok(),
    ));
    let last_lines = Arc::new(Mutex::new(VecDeque::<String>::with_capacity(6)));
    let cb_log = log_file;
    let cb_tail = last_lines.clone();
    let shell = format!("echo \"== Portal optional apps $(date -Is) ==\"; {{ {command} ; }} 2>&1");
    let output = GuestRuntime::active().execute(
        ProcessSpec::new(shell),
        Some(Arc::new(move |line: String| {
            if let Ok(mut file) = cb_log.lock() {
                if let Some(writer) = file.as_mut() {
                    let _ = writeln!(writer, "{line}");
                }
            }
            if let Ok(mut tail) = cb_tail.lock() {
                if tail.len() >= 4 {
                    tail.pop_front();
                }
                tail.push_back(line.clone());
            }
            on_line(&line);
        })),
        None,
    );
    if !output.status.success() {
        let tail = last_lines
            .lock()
            .ok()
            .map_or_default(|lines| lines.iter().cloned().collect::<Vec<_>>().join(" | "));
        anyhow::bail!(
            "the installer exited with status {:?} {tail}; see {OPTIONAL_APPS_LOG}",
            output.status.code()
        );
    }
    Ok(())
}

/// Run a pacman command and map its phase lines smoothly into `[from, to]`.
pub(super) fn run_pacman(
    command: &str,
    from: u16,
    to: u16,
    progress: Progress,
) -> anyhow::Result<()> {
    let span = to.saturating_sub(from);
    let current = Mutex::new(from);
    run_pacman_lines(command, move |line| {
        let trimmed = line.trim();
        let next = if trimmed.starts_with(":: Synchronizing package databases")
            || trimmed.starts_with("portal-arch-deb: Verifying")
        {
            Some((from + span / 10, "Refreshing package lists…".to_owned()))
        } else if trimmed.starts_with(":: Retrieving packages")
            || trimmed.starts_with("downloading ")
            || trimmed.starts_with("portal-arch-deb: Downloading")
        {
            Some((from + span / 3, "Downloading…".to_owned()))
        } else if trimmed.starts_with("portal-arch-deb: Packaging") {
            Some((from + span / 2, "Preparing package…".to_owned()))
        } else if trimmed.starts_with("installing ")
            || trimmed.starts_with("upgrading ")
            || trimmed.starts_with("portal-arch-deb: Installing")
        {
            Some((from + (span * 2) / 3, "Installing…".to_owned()))
        } else if trimmed.starts_with("removing ") {
            Some((from + (span * 2) / 3, "Removing…".to_owned()))
        } else {
            None
        };
        if let Some((pct, message)) = next {
            if let Ok(mut guard) = current.lock() {
                *guard = (*guard).max(pct);
                progress(*guard, message);
            }
        }
    })
}

pub(super) fn desktop_user() -> String {
    crate::core::desktop_account::active_desktop_user(&root())
}

/// Install one app: its guest package side, then Portal's per-app follow-up.
fn install(app: OptionalApp, progress: Progress) -> anyhow::Result<()> {
    let fs_root = &root();
    let distro = crate::core::config::active_distro();
    let steam = app == OptionalApp::Steam;
    let pkg_end = if steam { 40 } else { 96 };
    let install_cmd = install_command_for(app, distro)
        .with_context(|| format!("{} is not available on {}", app.name(), distro.short_name()))?;
    let prepare_cmd = prepare_package_manager_command(distro);
    progress(3, "Refreshing package lists…".to_owned());
    if distro.supports_apt_updates() {
        crate::android::guest::setup::validate_optional_app_apt_setup(fs_root)?;
        run_apt(
            &format!("{prepare_cmd} && {install_cmd}"),
            3,
            pkg_end,
            progress.clone(),
        )?;
        let installed = fs::read_to_string(fs_root.join("var/lib/dpkg/status"))
            .map(|status| installed_packages(&status))
            .context("could not read the Debian package status")?;
        anyhow::ensure!(
            app.required_packages_for(distro)
                .iter()
                .all(|package| installed.contains(*package)),
            "{} is not fully installed after apt finished",
            app.name()
        );
    } else {
        if distro == crate::core::distro::GuestDistro::ArchArm {
            rank_arch_mirrors_if_default(fs_root);
        }
        run_pacman(
            &format!("{prepare_cmd} && {install_cmd}"),
            3,
            pkg_end,
            progress.clone(),
        )?;
        let installed = installed_pacman_packages(&fs_root.join("var/lib/pacman/local"));
        anyhow::ensure!(
            app.required_packages_for(distro)
                .iter()
                .all(|package| installed.contains(*package)),
            "{} is not fully installed after pacman finished",
            app.name()
        );
    }
    refresh_app_launchers();
    if steam {
        install_steam(progress)?;
    }
    Ok(())
}

/// Gives newly installed Chromium and Electron apps Portal's launcher copy
/// (input method, sandbox and shortcut integration). The helper recognises
/// them by how they are built, not by name, as at every session start; a
/// failure only delays the copy to the next session start.
pub fn refresh_app_launchers() {
    update_app_launchers("/usr/local/bin/localdesktop-no-sandbox-entries");
}

fn update_app_launchers(command: &str) {
    let output = GuestRuntime::active().execute(
        ProcessSpec::new(command).with_user(desktop_user()),
        None,
        None,
    );
    if !output.status.success() {
        log::warn!(
            "optional-apps: launcher integration failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Remove one app. Guest package apps go through apt or pacman; Steam's client
/// and Portal's files are deleted, but its game library (`steamapps`) is always kept.
fn remove(app: OptionalApp) -> anyhow::Result<()> {
    let fs_root = &root();
    let distro = crate::core::config::active_distro();
    if let Some(command) = remove_command_for(app, distro) {
        if distro.supports_apt_updates() {
            crate::android::guest::setup::validate_optional_app_apt_setup(fs_root)?;
            run_apt(&command, 5, 96, entry_progress(app))?;
        } else {
            run_pacman(&command, 5, 96, entry_progress(app))?;
        }
        update_app_launchers("/usr/local/bin/localdesktop-no-sandbox-entries --refresh");
        return Ok(());
    }
    // Steam: stop the client, then remove everything but the games.
    // Bracket `[s]` in the regex so `pkill -f` never matches its own
    // `su -c` / `sh -c` command line and kills the removal shell. Follow
    // SIGTERM with SIGKILL because Steam's login dialog can ignore SIGTERM
    // and then cancel Plasma/Hyprland session logout once its files vanish.
    let output = GuestRuntime::active().execute(
        ProcessSpec::new(format!(
            "pkill -f '/steamrtarm64/[s]team' ; pkill -f '/usr/local/bin/[s]team' ; sleep 1; \
             pkill -9 -f '/steamrtarm64/[s]team' ; pkill -9 -f '/usr/local/bin/[s]team' ; sleep 0.2; \
             S=\"$HOME/{STEAM_ROOT_HOME_REL}\"; \
             [ -d \"$S\" ] && find \"$S\" -mindepth 1 -maxdepth 1 ! -name steamapps -exec rm -rf {{}} + ; \
             rm -f \"$HOME/.steam/steam\" \"$HOME/.steam/root\" \"$HOME/.steam/sdk64\" \"$HOME/.steam/steam.pid\"; true"
        ))
        .with_user(desktop_user()),
        None,
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "The Steam client could not be removed: {}",
        log_tail(&output.stderr)
    );
    fs::remove_file(fs_root.join(STEAM_MARKER_REL)).or_else(ignore_missing)?;
    if distro == crate::core::distro::GuestDistro::Omarchy
        && installed_pacman_packages(&fs_root.join("var/lib/pacman/local")).contains("steam")
    {
        run_pacman("pacman -R --noconfirm steam", 50, 95, entry_progress(app))?;
    }
    sync_steam_integration(fs_root);
    Ok(())
}

pub(super) fn ignore_missing(error: std::io::Error) -> std::io::Result<()> {
    if error.kind() == std::io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(error)
    }
}

/// First-run setup progress: the share of the apps work done (0..1) and a
/// line the setup screen reads (see `InstallSteps.kt`):
///
/// `Installing optional apps: refreshing package lists`
/// `Installing optional app 3 of 9: GIMP (downloading)` / `(installing)`
/// `Downloading Steam client: 120 / 310 MB`
pub type SetupAppsProgress = Arc<dyn Fn(f32, String) + Send + Sync>;

/// Where the guest run is, from the `portal-app:<index>` markers echoed on
/// fd 3 before each app's commands.
struct SetupAppsCursor {
    app: Option<usize>,
    /// Within the current app, 0..1, never moving backwards: one app may run
    /// apt more than once (Claude's repository, `ChatGPT`'s .deb).
    within: f32,
    installing: bool,
    published: Instant,
}

/// First-run setup: install `apps` (already known to be missing) in one
/// guest run, then their follow-ups. Fails on the first app that fails.
pub fn install_for_setup(apps: &[OptionalApp], report: SetupAppsProgress) -> anyhow::Result<()> {
    let distro = crate::core::config::active_distro();
    let apps = apps
        .iter()
        .copied()
        .filter(|&app| install_command_for(app, distro).is_some())
        .collect::<Vec<_>>();
    if apps.is_empty() {
        return Ok(());
    }
    let steam = apps.contains(&OptionalApp::Steam);
    // Package lists take half a unit, each app one, Steam's own client one.
    let units = 0.5 + apps.len() as f32 + if steam { 1.0 } else { 0.0 };
    report(
        0.0,
        "Installing optional apps: refreshing package lists".to_owned(),
    );
    let names = apps.iter().map(|app| app.name()).collect::<Vec<_>>();
    if distro.supports_apt_updates() {
        let commands = apps
            .iter()
            .enumerate()
            .filter_map(|(index, &app)| {
                install_command_for(app, distro)
                    .map(|cmd| format!("echo portal-app:{index} >&3 && {cmd}"))
            })
            .collect::<Vec<_>>()
            .join(" && ");
        let cursor = Mutex::new(SetupAppsCursor {
            app: None,
            within: 0.0,
            installing: false,
            published: Instant::now(),
        });
        let apt_report = report.clone();
        run_apt_lines(
            &format!("{} && {commands}", prepare_package_manager_command(distro)),
            move |line| {
                let Ok(mut cursor) = cursor.lock() else {
                    return;
                };
                if let Some(index) = line
                    .trim()
                    .strip_prefix("portal-app:")
                    .and_then(|index| index.parse::<usize>().ok())
                    .filter(|&index| index < names.len())
                {
                    cursor.app = Some(index);
                    cursor.within = 0.0;
                    cursor.installing = false;
                } else {
                    if cursor.app.is_none() {
                        return;
                    }
                    // Downloading fills the first half of an app, dpkg the second.
                    let (within, installing) = match parse_apt_status(line) {
                        Some(AptStatus::Download(percent)) => (percent / 200.0, false),
                        Some(AptStatus::Install(percent, _)) => (0.5 + percent / 200.0, true),
                        _ => return,
                    };
                    cursor.within = cursor.within.max(within);
                    let phase_changed = installing != cursor.installing;
                    cursor.installing = installing;
                    if !phase_changed && cursor.published.elapsed() < PUBLISH_INTERVAL {
                        return;
                    }
                }
                let Some(index) = cursor.app else {
                    return;
                };
                cursor.published = Instant::now();
                let done = 0.5 + index as f32 + cursor.within;
                apt_report(
                    (done / units).min(1.0),
                    format!(
                        "Installing optional app {} of {}: {} ({})",
                        index + 1,
                        names.len(),
                        names[index],
                        if cursor.installing {
                            "installing"
                        } else {
                            "downloading"
                        }
                    ),
                );
            },
        )?;
        let installed = fs::read_to_string(root().join("var/lib/dpkg/status"))
            .map(|status| installed_packages(&status))
            .context("could not read the Debian package status")?;
        anyhow::ensure!(
            apps.iter().all(|app| app
                .required_packages_for(distro)
                .iter()
                .all(|package| installed.contains(*package))),
            "A requested optional app is not fully installed after apt completed"
        );
    } else {
        rank_arch_mirrors_if_default(&root());
        let commands = apps
            .iter()
            .enumerate()
            .filter_map(|(index, &app)| {
                install_command_for(app, distro)
                    .map(|cmd| format!("echo portal-app:{index} && {cmd}"))
            })
            .collect::<Vec<_>>()
            .join(" && ");
        let cursor = Mutex::new(SetupAppsCursor {
            app: None,
            within: 0.0,
            installing: false,
            published: Instant::now(),
        });
        let pacman_report = report.clone();
        run_pacman_lines(
            &format!("{} && {commands}", prepare_package_manager_command(distro)),
            move |line| {
                let Ok(mut cursor) = cursor.lock() else {
                    return;
                };
                let trimmed = line.trim();
                if let Some(index) = trimmed
                    .strip_prefix("portal-app:")
                    .and_then(|index| index.parse::<usize>().ok())
                    .filter(|&index| index < names.len())
                {
                    cursor.app = Some(index);
                    cursor.within = 0.0;
                    cursor.installing = false;
                } else {
                    if cursor.app.is_none() {
                        return;
                    }
                    let (within, installing) = if trimmed.starts_with("downloading ")
                        || trimmed.starts_with(":: Retrieving packages")
                        || trimmed.ends_with("downloading...")
                    {
                        (0.25, false)
                    } else if trimmed.starts_with("installing ")
                        || trimmed.starts_with("upgrading ")
                    {
                        (0.75, true)
                    } else {
                        return;
                    };
                    cursor.within = cursor.within.max(within);
                    let phase_changed = installing != cursor.installing;
                    cursor.installing = installing;
                    if !phase_changed && cursor.published.elapsed() < PUBLISH_INTERVAL {
                        return;
                    }
                }
                let Some(index) = cursor.app else {
                    return;
                };
                cursor.published = Instant::now();
                let done = 0.5 + index as f32 + cursor.within;
                pacman_report(
                    (done / units).min(1.0),
                    format!(
                        "Installing optional app {} of {}: {} ({})",
                        index + 1,
                        names.len(),
                        names[index],
                        if cursor.installing {
                            "installing"
                        } else {
                            "downloading"
                        }
                    ),
                );
            },
        )?;
        let installed = installed_pacman_packages(&root().join("var/lib/pacman/local"));
        anyhow::ensure!(
            apps.iter().all(|app| app
                .required_packages_for(distro)
                .iter()
                .all(|package| installed.contains(*package))),
            "A requested optional app is not fully installed after pacman completed"
        );
    }
    if steam {
        // install_steam reports 42..98 with "Downloading Steam… 120 / 310 MB".
        let steam_report: Progress = Arc::new(move |percent, message| {
            let within = f32::from(percent.saturating_sub(42)) / 56.0;
            let message = match message.strip_prefix("Downloading Steam… ") {
                Some(figure) => format!("Downloading Steam client: {figure}"),
                None => "Downloading Steam client".to_owned(),
            };
            report(((units - 1.0 + within.min(1.0)) / units).min(1.0), message);
        });
        install_steam(steam_report)?;
    }
    Ok(())
}
