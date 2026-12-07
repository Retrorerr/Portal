//! Optional apps on an installed runtime: the Return screen's app manager,
//! the install/remove worker it shares with first-run setup, and Portal's
//! Steam integration files.
//!
//! Policy (which packages, which commands, what a device needs) lives in
//! `crate::core::optional_apps`; this module runs it in the guest and
//! reports per-app progress to Compose. Installs run beside a live Plasma
//! session: they only add packages, so nothing running loses its libraries.

use crate::{
    android::{
        diagnostics,
        runtime::proot::PRootRuntime,
        utils::{application_context::get_application_context, compose_overlay},
    },
    core::{
        config::rootfs,
        install_plan::{optional_app_catalog, OptionalApp},
        optional_apps::{
            install_command_for, installed_packages, installed_pacman_packages, is_installed_for,
            parse_bootstrap_progress, prepare_package_manager_command, remove_command_for,
            unavailable_reason_for, DeviceCapabilities, OPTIONAL_APPS_LOG, STEAM_MARKER_REL,
            STEAM_ROOT_HOME_REL,
        },
        runtime::{LinuxRuntime, ProcessSpec},
        system_updates::{overall_progress, parse_apt_status, AptStatus},
    },
};
use anyhow::Context;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

const PUBLISH_INTERVAL: Duration = Duration::from_millis(150);

/// Progress sink: overall percent and a short status line.
type Progress = Arc<dyn Fn(u16, String) + Send + Sync>;

// Portal's Steam integration, synced into the guest while Steam is installed.
const STEAM_LAUNCHER: &str = include_str!("../../../assets/steam/portal-steam.sh");
const STEAM_BOOTSTRAP: &str = include_str!("../../../assets/steam/portal-steam-bootstrap.py");
const STEAM_DESKTOP: &str = include_str!("../../../assets/steam/portal-steam.desktop");
const STEAM_ICON: &[u8] = include_bytes!("../../../assets/steam/steam-256.png");
const STEAM_COMPAT_TOOL_VDF: &str =
    include_str!("../../../assets/steam/compat/compatibilitytool.vdf");
const STEAM_COMPAT_MANIFEST_VDF: &str =
    include_str!("../../../assets/steam/compat/toolmanifest.vdf");
const STEAM_COMPAT_SCRIPT: &str = include_str!("../../../assets/steam/compat/portal-proton.sh");
const STEAM_BOX64_TOOL_VDF: &str =
    include_str!("../../../assets/steam/compat-box64/compatibilitytool.vdf");
const STEAM_BOX64_MANIFEST_VDF: &str =
    include_str!("../../../assets/steam/compat-box64/toolmanifest.vdf");
const STEAM_BOX64_SCRIPT: &str = include_str!("../../../assets/steam/compat-box64/portal-box64.sh");
const STEAM_BOX64_BIN: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-box64");
const STEAM_BOX64_LICENSE: &[u8] = include_bytes!("../../../patches/box64/LICENSE");
const STEAM_COMPAT_MAPPER: &str = include_str!("../../../assets/steam/portal-steam-compat.py");
/// Source: `assets/guest-arm64/portal-lsof.c`. Steam checks its websocket
/// peers with `lsof -i`, which needs /proc/net/tcp; Android denies it.
const PORTAL_LSOF: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-lsof");
/// Source: `assets/guest-arm64/portal-sdl-touchdrag.c`. Makes Steam's own title
/// bar drag the window for a mouse and a finger; the launcher preloads it.
const STEAM_TOUCHDRAG: &[u8] =
    include_bytes!("../../../assets/guest-arm64/portal-sdl-touchdrag.so");
/// Source: `assets/guest-arm64/portal-steam-native.c`. Handles Steam's
/// first launch of Linux games installed while the client was open.
const STEAM_NATIVE: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-steam-native.so");
/// Source: `assets/guest-arm64/portal-execmod.c`. Lets Wine make relocated DLL
/// pages executable without SELinux execmod; the Proton tool preloads it.
const STEAM_EXECMOD: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-execmod.so");
/// Source: `assets/guest-arm64/portal-appindicator.c`. Steam's tray icon needs
/// the GTK2 libappindicator.so.1 Debian dropped; the launcher links this in.
const STEAM_APPINDICATOR: &[u8] =
    include_bytes!("../../../assets/guest-arm64/portal-appindicator.so");

const STEAM_LAUNCHER_REL: &str = "usr/local/bin/steam";
const STEAM_BOOTSTRAP_REL: &str = "usr/local/lib/portal/steam/portal-steam-bootstrap.py";
const STEAM_DESKTOP_REL: &str = "usr/share/applications/portal-steam.desktop";
const STEAM_ICON_REL: &str = "usr/share/icons/hicolor/256x256/apps/steam.png";
const STEAM_COMPAT_DIR_REL: &str = "usr/share/steam/compatibilitytools.d/portal-proton-arm64";
const STEAM_BOX64_DIR_REL: &str = "usr/share/steam/compatibilitytools.d/portal-box64";
const STEAM_COMPAT_MAPPER_REL: &str = "usr/local/lib/portal/steam/portal-steam-compat.py";
const PORTAL_LSOF_REL: &str = "usr/sbin/lsof";
const STEAM_TOUCHDRAG_REL: &str = "usr/local/lib/portal/steam/portal-sdl-touchdrag.so";
const STEAM_NATIVE_REL: &str = "usr/local/lib/portal/steam/portal-steam-native.so";
const STEAM_EXECMOD_REL: &str = "usr/local/lib/portal/steam/portal-execmod.so";
/// The retired steamwebhelper KGSL sync preload; the Mesa layer's KGSL
/// winsys does implicit sync for every app now.
const STEAM_KGSL_SYNC_RETIRED_REL: &str = "usr/local/lib/portal/steam/portal-kgsl-sync.so";
const STEAM_APPINDICATOR_REL: &str = "usr/local/lib/portal/steam/portal-appindicator.so";
const GUEST_STEAM_BOOTSTRAP: &str = "/usr/local/lib/portal/steam/portal-steam-bootstrap.py";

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

fn root() -> std::path::PathBuf {
    rootfs()
}

/// Whether an install or removal owns apt right now (or is queued to).
pub fn is_busy() -> bool {
    coordinator()
        .lock()
        .map(|coordinator| coordinator.worker || !coordinator.queue.is_empty())
        .unwrap_or(true)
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
    optional_app_catalog(|app| unavailable_reason_for(app, caps, distro).map(str::to_owned))
}

fn installed_now(fs_root: &Path) -> HashSet<OptionalApp> {
    let distro = crate::core::config::active_distro();
    let installed = if distro.supports_apt_updates() {
        fs::read_to_string(fs_root.join("var/lib/dpkg/status"))
            .map(|status| installed_packages(&status))
            .unwrap_or_default()
    } else {
        installed_pacman_packages(&fs_root.join("var/lib/pacman/local"))
    };
    let steam = fs_root.join(STEAM_MARKER_REL).is_file();
    OptionalApp::ALL
        .into_iter()
        .filter(|&app| is_installed_for(app, distro, &installed, steam))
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
    if !crate::core::provisioning::RuntimeArtifact::for_active_workspace().is_bootable(&root()) {
        log::warn!("optional-apps: the runtime is not a completed Portal install");
        return false;
    }
    if crate::android::proot::system_updates::update_in_progress() {
        log::warn!("optional-apps: a system update is running");
        return false;
    }
    if crate::android::workspace_switch::in_progress() {
        log::warn!("optional-apps: a workspace switch is running");
        return false;
    }
    if install {
        if let Some(reason) = unavailable_reason_for(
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
            entry.message = "Preparing…".to_owned();
        });
        // The update checker and the system updater use apt too.
        let _apt = crate::android::proot::system_updates::apt_lock();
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

fn log_tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let tail: Vec<&str> = text.lines().rev().take(4).collect();
    tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
}

/// Run guest shell as root with apt status on fd 3 reported through
/// `progress`, scaled into `[from, to]`.
fn run_apt(command: &str, from: u16, to: u16, progress: Progress) -> anyhow::Result<()> {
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
    crate::android::proot::system_updates::sync_apt_policy(&root())?;
    let last_error = Arc::new(Mutex::new(None::<String>));
    let callback_error = last_error.clone();
    let shell = format!(
        "exec 3>&1 >>{OPTIONAL_APPS_LOG} 2>&1; echo \"== Portal optional apps $(date -Is) ==\"; {command}"
    );
    let output = PRootRuntime::active().execute(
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
    crate::android::proot::setup::keep_account_databases_readable();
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
/// `OPTIONAL_APPS_LOG` and forwarding lines to `on_line`.
fn run_pacman_lines(
    command: &str,
    on_line: impl Fn(&str) + Send + Sync + 'static,
) -> anyhow::Result<()> {
    use std::io::Write;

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
    let cb_log = log_file.clone();
    let cb_tail = last_lines.clone();
    let shell = format!("echo \"== Portal optional apps $(date -Is) ==\"; {{ {command} ; }} 2>&1");
    let output = PRootRuntime::active().execute(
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
    crate::android::proot::setup::keep_account_databases_readable();
    if !output.status.success() {
        let tail = last_lines
            .lock()
            .ok()
            .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join(" | "))
            .unwrap_or_default();
        anyhow::bail!(
            "pacman exited with status {:?} {tail}; see {OPTIONAL_APPS_LOG}",
            output.status.code()
        );
    }
    Ok(())
}

/// Run a pacman command and map its phase lines smoothly into `[from, to]`.
fn run_pacman(command: &str, from: u16, to: u16, progress: Progress) -> anyhow::Result<()> {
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

fn desktop_user() -> String {
    get_application_context().local_config.user.username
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
        crate::android::proot::setup::validate_optional_app_apt_setup(fs_root)?;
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
        crate::android::proot::setup::sync_arch_deb_installer(fs_root);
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
    if app.is_electron() {
        prepare_electron_launcher(app)?;
    }
    if steam {
        install_steam(progress)?;
    }
    Ok(())
}

/// Official Electron apps ship their own launchers, which need Portal's copy
/// (input-method and shortcut integration) in the user's applications directory.
fn prepare_electron_launcher(app: OptionalApp) -> anyhow::Result<()> {
    let desktop_file = app.desktop_file_id();
    anyhow::ensure!(
        root()
            .join("usr/share/applications")
            .join(desktop_file)
            .is_file(),
        "The official {} desktop entry is missing",
        app.name()
    );
    let command = format!(
        "/usr/local/bin/localdesktop-no-sandbox-entries && grep -q '^X-LocalDesktop-NoSandbox=true$' \"$HOME/.local/share/applications/{desktop_file}\""
    );
    let output = PRootRuntime::active().execute(
        ProcessSpec::new(command).with_user(desktop_user()),
        None,
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "The official {} launcher could not be prepared for Portal's PRoot session: {}",
        app.name(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// Mark Steam installed, sync Portal's files, then seed Valve's ARM64 client
/// so the first start goes straight to the client's own updater.
fn install_steam(progress: Progress) -> anyhow::Result<()> {
    let fs_root = &root();
    write_file(&fs_root.join(STEAM_MARKER_REL), b"1\n", 0o644)?;
    sync_steam_files(fs_root)?;
    progress(42, "Downloading Steam for ARM64…".to_owned());
    let last_publish = Mutex::new(
        Instant::now()
            .checked_sub(PUBLISH_INTERVAL)
            .unwrap_or_else(Instant::now),
    );
    let output = PRootRuntime::active().execute(
        ProcessSpec::new(format!(
            "test -x \"$HOME/{STEAM_ROOT_HOME_REL}/steamrtarm64/steam\" || \
             python3 {GUEST_STEAM_BOOTSTRAP} --root \"$HOME/{STEAM_ROOT_HOME_REL}\""
        ))
        .with_user(desktop_user()),
        Some(Arc::new(move |line: String| {
            let Some((done, total)) = parse_bootstrap_progress(&line) else {
                return;
            };
            let Ok(mut last) = last_publish.lock() else {
                return;
            };
            if last.elapsed() < PUBLISH_INTERVAL && done < total {
                return;
            }
            *last = Instant::now();
            let scaled = 42 + (done * 56 / total) as u16;
            progress(
                scaled,
                format!(
                    "Downloading Steam… {} / {} MB",
                    done / 1_000_000,
                    total / 1_000_000
                ),
            );
        })),
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "The Steam client could not be downloaded: {}",
        log_tail(&output.stderr)
    );
    Ok(())
}

/// Remove one app. Guest package apps go through apt or pacman; Steam's client
/// and Portal's files are deleted, but its game library (`steamapps`) is always kept.
fn remove(app: OptionalApp) -> anyhow::Result<()> {
    let fs_root = &root();
    let distro = crate::core::config::active_distro();
    if let Some(command) = remove_command_for(app, distro) {
        if distro.supports_apt_updates() {
            crate::android::proot::setup::validate_optional_app_apt_setup(fs_root)?;
            run_apt(&command, 5, 96, entry_progress(app))?;
        } else {
            run_pacman(&command, 5, 96, entry_progress(app))?;
        }
        if app.is_electron() {
            let _ = fs::remove_file(
                user_home(fs_root)
                    .join(".local/share/applications")
                    .join(app.desktop_file_id()),
            );
        }
        return Ok(());
    }
    // Steam: stop the client, then remove everything but the games.
    let output = PRootRuntime::active().execute(
        ProcessSpec::new(format!(
            "pkill -f '/steamrtarm64/steam' ; sleep 1; \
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
    sync_steam_integration(fs_root);
    Ok(())
}

fn ignore_missing(error: std::io::Error) -> std::io::Result<()> {
    if error.kind() == std::io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(error)
    }
}

fn user_home(fs_root: &Path) -> std::path::PathBuf {
    fs_root.join("home").join(desktop_user())
}

fn write_file(path: &Path, contents: &[u8], mode: u32) -> anyhow::Result<()> {
    if fs::read(path).is_ok_and(|current| current == contents)
        && fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o777 == mode)
    {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("portal-tmp");
    fs::write(&temporary, contents)?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))?;
    fs::rename(&temporary, path)?;
    // PRoot's fake-root sidecar would override the host mode we just set.
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let _ = fs::remove_file(
            parent.join(format!(".proot-meta-file.{}.meta", name.to_string_lossy())),
        );
    }
    Ok(())
}

/// Guest text from a Windows checkout may carry CRLF; a shebang must not.
fn guest_text(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n").into_bytes()
}

fn sync_steam_files(fs_root: &Path) -> anyhow::Result<()> {
    write_file(
        &fs_root.join(STEAM_LAUNCHER_REL),
        &guest_text(STEAM_LAUNCHER),
        0o755,
    )?;
    write_file(
        &fs_root.join(STEAM_BOOTSTRAP_REL),
        &guest_text(STEAM_BOOTSTRAP),
        0o755,
    )?;
    write_file(
        &fs_root.join(STEAM_DESKTOP_REL),
        &guest_text(STEAM_DESKTOP),
        0o644,
    )?;
    write_file(&fs_root.join(STEAM_ICON_REL), STEAM_ICON, 0o644)?;
    let compat = fs_root.join(STEAM_COMPAT_DIR_REL);
    write_file(
        &compat.join("compatibilitytool.vdf"),
        &guest_text(STEAM_COMPAT_TOOL_VDF),
        0o644,
    )?;
    write_file(
        &compat.join("toolmanifest.vdf"),
        &guest_text(STEAM_COMPAT_MANIFEST_VDF),
        0o644,
    )?;
    write_file(
        &compat.join("portal-proton"),
        &guest_text(STEAM_COMPAT_SCRIPT),
        0o755,
    )?;
    let box64 = fs_root.join(STEAM_BOX64_DIR_REL);
    write_file(
        &box64.join("compatibilitytool.vdf"),
        &guest_text(STEAM_BOX64_TOOL_VDF),
        0o644,
    )?;
    write_file(
        &box64.join("toolmanifest.vdf"),
        &guest_text(STEAM_BOX64_MANIFEST_VDF),
        0o644,
    )?;
    write_file(
        &box64.join("portal-box64"),
        &guest_text(STEAM_BOX64_SCRIPT),
        0o755,
    )?;
    write_file(&box64.join("box64"), STEAM_BOX64_BIN, 0o755)?;
    write_file(&box64.join("BOX64-LICENSE"), STEAM_BOX64_LICENSE, 0o644)?;
    write_file(
        &fs_root.join(STEAM_COMPAT_MAPPER_REL),
        &guest_text(STEAM_COMPAT_MAPPER),
        0o755,
    )?;
    write_file(&fs_root.join(PORTAL_LSOF_REL), PORTAL_LSOF, 0o755)?;
    write_file(&fs_root.join(STEAM_TOUCHDRAG_REL), STEAM_TOUCHDRAG, 0o755)?;
    write_file(&fs_root.join(STEAM_NATIVE_REL), STEAM_NATIVE, 0o755)?;
    write_file(&fs_root.join(STEAM_EXECMOD_REL), STEAM_EXECMOD, 0o755)?;
    write_file(
        &fs_root.join(STEAM_APPINDICATOR_REL),
        STEAM_APPINDICATOR,
        0o755,
    )?;
    Ok(())
}

/// Keep Portal's Steam files current while Steam is installed and gone when
/// it is not. Runs before every session.
pub fn sync_steam_integration(fs_root: &Path) {
    let _ = fs::remove_file(fs_root.join(STEAM_KGSL_SYNC_RETIRED_REL));
    if fs_root.join(STEAM_MARKER_REL).is_file() {
        if let Err(error) = sync_steam_files(fs_root) {
            log::warn!("optional-apps: could not sync Steam files: {error:#}");
        }
        return;
    }
    for rel in [
        STEAM_LAUNCHER_REL,
        STEAM_BOOTSTRAP_REL,
        STEAM_COMPAT_MAPPER_REL,
        STEAM_DESKTOP_REL,
        STEAM_ICON_REL,
        PORTAL_LSOF_REL,
        STEAM_TOUCHDRAG_REL,
        STEAM_NATIVE_REL,
        STEAM_EXECMOD_REL,
        STEAM_APPINDICATOR_REL,
    ] {
        let path = fs_root.join(rel);
        let ours = match rel {
            STEAM_ICON_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_ICON),
            PORTAL_LSOF_REL => fs::read(&path).is_ok_and(|bytes| bytes == PORTAL_LSOF),
            STEAM_TOUCHDRAG_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_TOUCHDRAG),
            STEAM_NATIVE_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_NATIVE),
            STEAM_EXECMOD_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_EXECMOD),
            STEAM_APPINDICATOR_REL => {
                fs::read(&path).is_ok_and(|bytes| bytes == STEAM_APPINDICATOR)
            }
            _ => fs::read_to_string(&path).is_ok_and(|text| {
                text.contains("Managed by Portal")
                    || text.contains("X-Portal-Managed=true")
                    || text.contains("Valve's native ARM64 Linux Steam client")
            }),
        };
        if ours {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir_all(fs_root.join(STEAM_COMPAT_DIR_REL));
    let _ = fs::remove_dir_all(fs_root.join(STEAM_BOX64_DIR_REL));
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
    /// apt more than once (Claude's repository, ChatGPT's .deb).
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
        crate::android::proot::setup::sync_arch_deb_installer(&root());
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
                        || trimmed.starts_with("portal-arch-deb: Downloading")
                    {
                        (0.25, false)
                    } else if trimmed.starts_with("installing ")
                        || trimmed.starts_with("upgrading ")
                        || trimmed.starts_with("portal-arch-deb: Packaging")
                        || trimmed.starts_with("portal-arch-deb: Installing")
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

/// Electron launcher follow-up for first-run setup.
pub fn prepare_electron_launchers_for_setup(apps: &[OptionalApp]) -> anyhow::Result<()> {
    for &app in apps.iter().filter(|app| app.is_electron()) {
        prepare_electron_launcher(app)?;
    }
    Ok(())
}

const ARCH_MIRROR_CANDIDATES: &[&str] = &[
    "https://mirrors.dotsrc.org/archlinuxarm",
    "http://dk.mirror.archlinuxarm.org",
    "http://fl.us.mirror.archlinuxarm.org",
    "http://ca.us.mirror.archlinuxarm.org",
    "http://tw.mirror.archlinuxarm.org",
    "http://mirror.archlinuxarm.org",
];
const ARCH_FALLBACK_MIRROR: &str = "http://mirror.archlinuxarm.org";

/// Race live official Arch Linux ARM mirrors in parallel (~1-3 s) and rank the
/// workspace's `/etc/pacman.d/mirrorlist` fastest-first so `pacman` does not
/// get pinned to a throttled geo-redirect stream. Only rewrites the stock
/// ArchPortal default mirrorlist once; user edits are preserved.
fn rank_arch_mirrors_if_default(fs_root: &Path) {
    let mirrorlist = fs_root.join("etc/pacman.d/mirrorlist");
    let Ok(existing) = fs::read_to_string(&mirrorlist) else {
        return;
    };
    if existing.contains("# Portal ranked mirrors")
        || !existing.contains("# Arch Linux ARM mirrors")
        || !existing.contains("mirror.archlinuxarm.org")
    {
        return;
    }

    let handles: Vec<_> = ARCH_MIRROR_CANDIDATES
        .iter()
        .map(|&base| {
            thread::spawn(move || -> Option<(&'static str, f64)> {
                let client = reqwest::blocking::Client::builder()
                    .connect_timeout(Duration::from_millis(2500))
                    .timeout(Duration::from_secs(4))
                    .user_agent("pacman/7.0")
                    .build()
                    .ok()?;
                let url = format!("{base}/aarch64/extra/extra.db");
                let started = Instant::now();
                let mut resp = client.get(&url).send().ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let mut buf = [0u8; 32 * 1024];
                let mut total = 0usize;
                const SAMPLE_BYTES: usize = 512 * 1024;
                while total < SAMPLE_BYTES {
                    match resp.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => total += n,
                        Err(_) => break,
                    }
                }
                if total < 64 * 1024 {
                    return None;
                }
                let secs = started.elapsed().as_secs_f64().max(0.01);
                Some((base, total as f64 / secs))
            })
        })
        .collect();

    let mut ranked: Vec<(&'static str, f64)> = handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();
    if ranked.is_empty() {
        return;
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut out = String::from("# Portal ranked mirrors (Arch Linux ARM)\n");
    let mut saw_fallback = false;
    for &(base, _) in &ranked {
        if base == ARCH_FALLBACK_MIRROR {
            saw_fallback = true;
        }
        out.push_str("Server = ");
        out.push_str(base);
        out.push_str("/$arch/$repo\n");
    }
    if !saw_fallback {
        out.push_str("Server = ");
        out.push_str(ARCH_FALLBACK_MIRROR);
        out.push_str("/$arch/$repo\n");
    }

    let tmp = mirrorlist.with_extension("portal.tmp");
    if fs::write(&tmp, &out).is_ok() && fs::rename(&tmp, &mirrorlist).is_ok() {
        if let Some((best, bps)) = ranked.first() {
            log::info!(
                "Ranked {} Arch Linux ARM mirrors; fastest is {} ({:.0} KB/s)",
                ranked.len(),
                best,
                bps / 1024.0
            );
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

fn pacman_cache_bytes(cache_dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

fn parse_pacman_total_download_bytes(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("Total Download Size:")?.trim();
    let mut parts = rest.split_whitespace();
    let value: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("MiB");
    let multiplier = match unit {
        "B" => 1.0,
        "KiB" | "KB" => 1024.0,
        "MiB" | "MB" => 1024.0 * 1024.0,
        "GiB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1024.0 * 1024.0,
    };
    let bytes = (value * multiplier).round();
    if bytes.is_finite() && bytes > 0.0 {
        Some(bytes as u64)
    } else {
        None
    }
}

fn parse_pacman_package_count(line: &str) -> Option<u32> {
    let rest = line.strip_prefix("Packages (")?;
    let end = rest.find(')')?;
    rest[..end].trim().parse::<u32>().ok().filter(|&n| n > 0)
}

fn parse_pacman_step_progress(line: &str) -> Option<(u32, u32)> {
    // Matches "( 1/42) installing foo..." or "(12/42) upgrading bar..."
    let rest = line.strip_prefix('(')?;
    let close = rest.find(')')?;
    let after = rest[close + 1..].trim_start();
    if !after.starts_with("installing ") && !after.starts_with("upgrading ") {
        return None;
    }
    let slash = rest[..close].find('/')?;
    let done: u32 = rest[..slash].trim().parse().ok()?;
    let total: u32 = rest[slash + 1..close].trim().parse().ok()?;
    (total > 0).then_some((done.min(total), total))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtrasPhase {
    Syncing,
    Downloading,
    Installing,
}

struct ExtrasProgressState {
    phase: ExtrasPhase,
    total_download_bytes: Option<u64>,
    total_packages: u32,
    installed_packages: u32,
    fraction: f32,
}

/// Install optional Arch first-run extras (`base-devel`/`git`/`yay` for AUR
/// and/or `caelestia-kde` + `quickshell` for Caelestia Shell) in one pacman
/// transaction, then configure Caelestia if selected.
pub fn install_arch_extras_for_setup(
    install_aur: bool,
    install_caelestia: bool,
    report: SetupAppsProgress,
) -> anyhow::Result<()> {
    if !install_aur && !install_caelestia {
        return Ok(());
    }
    let label = match (install_aur, install_caelestia) {
        (true, true) => "Setting up AUR and Caelestia Shell",
        (true, false) => "Setting up AUR",
        (false, true) => "Setting up Caelestia Shell",
        (false, false) => unreachable!(),
    };
    report(0.02, format!("{label} (selecting fastest mirror)"));
    rank_arch_mirrors_if_default(&root());

    let mut packages: Vec<&str> = Vec::new();
    if install_aur {
        packages.extend(["base-devel", "git", "yay"]);
    }
    if install_caelestia {
        packages.extend(["caelestia-kde", "quickshell"]);
    }
    let cmd = format!("pacman -Syu --noconfirm --needed {}", packages.join(" "));
    report(0.06, format!("{label} (refreshing package lists)"));

    let cache_dir = root().join("var/cache/pacman/pkg");
    let baseline_bytes = pacman_cache_bytes(&cache_dir);
    let state = Arc::new(Mutex::new(ExtrasProgressState {
        phase: ExtrasPhase::Syncing,
        total_download_bytes: None,
        total_packages: 0,
        installed_packages: 0,
        fraction: 0.06,
    }));
    let finished = Arc::new(AtomicBool::new(false));

    // Poll pacman's package cache every second during the download phase so
    // large single packages (like gcc) show live MB progress instead of
    // appearing frozen.
    let poller = {
        let state = Arc::clone(&state);
        let finished = Arc::clone(&finished);
        let report = report.clone();
        let label_owned = label.to_owned();
        let cache_dir = cache_dir.clone();
        thread::spawn(move || {
            let mut last_mb = u64::MAX;
            while !finished.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(750));
                if finished.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut st) = state.lock() else {
                    break;
                };
                if st.phase != ExtrasPhase::Downloading {
                    continue;
                }
                let downloaded = pacman_cache_bytes(&cache_dir).saturating_sub(baseline_bytes);
                let done_mb = downloaded / 1_000_000;
                if let Some(total_bytes) = st.total_download_bytes {
                    let total_mb = (total_bytes / 1_000_000).max(1);
                    let clamped_mb = done_mb.min(total_mb);
                    let ratio = (downloaded as f64 / total_bytes.max(1) as f64).clamp(0.0, 1.0);
                    let next_frac = 0.12 + 0.48 * ratio as f32;
                    if clamped_mb != last_mb || next_frac > st.fraction + 0.01 {
                        last_mb = clamped_mb;
                        st.fraction = st.fraction.max(next_frac);
                        let frac = st.fraction;
                        drop(st);
                        report(
                            frac,
                            format!("{label_owned}: downloading {clamped_mb} / {total_mb} MB"),
                        );
                    }
                } else if done_mb > 0 && done_mb != last_mb {
                    last_mb = done_mb;
                    let frac = st.fraction.max(0.20);
                    st.fraction = frac;
                    drop(st);
                    report(frac, format!("{label_owned}: downloading ({done_mb} MB)"));
                }
            }
        })
    };

    let cb_report = report.clone();
    let cb_state = Arc::clone(&state);
    let label_owned = label.to_owned();
    let pacman_result = run_pacman_lines(&cmd, move |line| {
        let trimmed = line.trim();
        let Ok(mut st) = cb_state.lock() else {
            return;
        };
        if let Some(count) = parse_pacman_package_count(trimmed) {
            st.total_packages = count;
            return;
        }
        if let Some(bytes) = parse_pacman_total_download_bytes(trimmed) {
            st.total_download_bytes = Some(bytes);
            return;
        }
        if let Some((done, total)) = parse_pacman_step_progress(trimmed) {
            st.phase = ExtrasPhase::Installing;
            st.total_packages = total;
            st.installed_packages = done;
            let frac = st
                .fraction
                .max(0.62 + 0.26 * (done as f32 / total.max(1) as f32));
            st.fraction = frac;
            drop(st);
            cb_report(frac, format!("{label_owned}: installing {done} of {total}"));
            return;
        }
        if trimmed.starts_with(":: Retrieving packages")
            || trimmed.ends_with("downloading...")
            || trimmed.starts_with("downloading ")
        {
            if st.phase == ExtrasPhase::Syncing {
                st.phase = ExtrasPhase::Downloading;
                st.fraction = st.fraction.max(0.12);
                let frac = st.fraction;
                let total_mb = st.total_download_bytes.map(|b| (b / 1_000_000).max(1));
                drop(st);
                let msg = match total_mb {
                    Some(mb) => format!("{label_owned}: downloading 0 / {mb} MB"),
                    None => format!("{label_owned} (downloading)"),
                };
                cb_report(frac, msg);
            }
            return;
        }
        if trimmed.starts_with(":: Processing package changes")
            || trimmed.starts_with("installing ")
            || trimmed.starts_with("upgrading ")
        {
            let entering = st.phase != ExtrasPhase::Installing;
            st.phase = ExtrasPhase::Installing;
            if trimmed.starts_with("installing ") || trimmed.starts_with("upgrading ") {
                st.installed_packages = st.installed_packages.saturating_add(1);
            }
            let total = st.total_packages;
            let done = st.installed_packages;
            let frac = if total > 0 {
                st.fraction
                    .max(0.62 + 0.26 * (done.min(total) as f32 / total as f32))
            } else {
                st.fraction.max(0.65)
            };
            st.fraction = frac;
            if entering || (total > 0 && done <= total) {
                drop(st);
                let msg = if total > 0 && done > 0 {
                    format!("{label_owned}: installing {done} of {total}")
                } else {
                    format!("{label_owned} (installing)")
                };
                cb_report(frac, msg);
            }
        }
    });
    finished.store(true, Ordering::Relaxed);
    let _ = poller.join();
    pacman_result?;
    let installed = installed_pacman_packages(&root().join("var/lib/pacman/local"));
    if install_aur {
        for required in ["base-devel", "fakeroot", "git", "yay"] {
            anyhow::ensure!(
                installed.contains(required),
                "Arch AUR package {required} is not installed after pacman completed"
            );
        }
    }
    if install_caelestia {
        for required in ["caelestia-kde", "quickshell"] {
            anyhow::ensure!(
                installed.contains(required),
                "Caelestia package {required} is not installed after pacman completed"
            );
        }
        report(0.92, "Configuring Caelestia Shell".to_owned());
        let output = PRootRuntime::active().execute(
            ProcessSpec::new("/usr/local/lib/portal/portal-setup-caelestia")
                .with_env("HOME", "/root")
                .with_env(
                    "PATH",
                    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                ),
            None,
            None,
        );
        anyhow::ensure!(
            output.status.success(),
            "portal-setup-caelestia exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let ready = match (install_aur, install_caelestia) {
        (true, true) => "AUR and Caelestia Shell ready",
        (true, false) => "AUR ready",
        (false, true) => "Caelestia Shell ready",
        (false, false) => unreachable!(),
    };
    report(1.0, ready.to_owned());
    Ok(())
}
