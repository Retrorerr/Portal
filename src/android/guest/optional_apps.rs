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
        guest::payload::{compressed_payload, CompressedPayload},
        runtime::guest::GuestRuntime,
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
/// 22 MB raw: stored xz-compressed (build.rs `COMPRESSED_PAYLOADS`).
const STEAM_BOX64_BIN: CompressedPayload = compressed_payload!("guest-arm64/portal-box64");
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
const STEAM_LOCAL_DESKTOP_REL: &str = "usr/local/share/applications/steam.desktop";
const STEAM_DISTRO_DESKTOP_REL: &str = "usr/share/applications/steam.desktop";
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

/// Whether an install, removal, Arch shell switch, AUR setup, or username
/// rename owns package management or workspace state right now.
pub fn is_busy() -> bool {
    shell_switch_busy()
        || aur_setup_busy()
        || crate::android::guest::desktop_account::rename_busy()
        || coordinator()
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
    optional_app_catalog(distro, |app| {
        unavailable_reason_for(app, caps, distro).map(str::to_owned)
    })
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
    if crate::android::guest::system_updates::update_in_progress() {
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
    crate::android::guest::setup::keep_account_databases_readable();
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
    crate::android::guest::setup::keep_account_databases_readable();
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
    let output = GuestRuntime::active().execute(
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
    remove_fake_root_record(path);
    Ok(())
}

/// The engine's fake-root sidecar would override the host mode just set.
fn remove_fake_root_record(path: &Path) {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let _ = fs::remove_file(
            parent.join(format!(".proot-meta-file.{}.meta", name.to_string_lossy())),
        );
    }
}

/// `write_file` for a compressed payload. A copy written by an older
/// release has no stamp yet, so it is hashed once instead of rewritten.
fn write_payload(path: &Path, payload: &CompressedPayload, mode: u32) -> anyhow::Result<()> {
    let mode_ok = || fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o777 == mode);
    if super::setup::payload_is_current(path, payload) && mode_ok() {
        return Ok(());
    }
    if payload.matches_file(path) && mode_ok() {
        super::setup::mark_payload_current(path, payload);
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("portal-tmp");
    super::payload::write_file(&temporary, payload)?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))?;
    fs::rename(&temporary, path)?;
    remove_fake_root_record(path);
    super::setup::mark_payload_current(path, payload);
    Ok(())
}

/// Guest text from a Windows checkout may carry CRLF; a shebang must not.
fn guest_text(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n").into_bytes()
}

/// Arch and Omarchy merge `/usr/sbin` into `/usr/bin` via a symlink.
/// Never overwrite `/usr/sbin/lsof` there: it would replace pacman's
/// `/usr/bin/lsof` (which works natively via tawcroot's `/proc/net/tcp`)
/// and cause `portal-lsof` to re-exec itself on non-TCP queries.
fn usr_sbin_is_separate_dir(fs_root: &Path) -> bool {
    fs::symlink_metadata(fs_root.join("usr/sbin")).is_ok_and(|meta| meta.file_type().is_dir())
}

/// Whether Steam is installed in `fs_root`. On Omarchy, the signed `steam`
/// package (`/usr/bin/steam`) is authoritative so both Portal's Apps panel
/// and Omarchy's native `omarchy install/remove gaming steam` stay in sync.
fn steam_present(fs_root: &Path) -> bool {
    if crate::core::distro::os_release_is_omarchy(fs_root) {
        fs_root.join("usr/bin/steam").is_file()
    } else {
        fs_root.join(STEAM_MARKER_REL).is_file()
    }
}

fn remove_if_portal_managed(path: &Path) {
    let ours = fs::read_to_string(path).is_ok_and(|text| {
        text.contains("Managed by Portal")
            || text.contains("X-Portal-Managed=true")
            || text.contains("Valve's native ARM64 Linux Steam client")
    });
    if ours {
        let _ = fs::remove_file(path);
    }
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
    if fs_root.join(STEAM_DISTRO_DESKTOP_REL).is_file() {
        // Distro owns `/usr/share/applications/steam.desktop` (e.g. Omarchy's
        // `steam` package). Shadow it in `/usr/local/share/applications/` per
        // XDG precedence so there is a single Steam entry and `gtk-launch steam`
        // invokes Portal's launcher without touching pacman-owned files.
        write_file(
            &fs_root.join(STEAM_LOCAL_DESKTOP_REL),
            &guest_text(STEAM_DESKTOP),
            0o644,
        )?;
        remove_if_portal_managed(&fs_root.join(STEAM_DESKTOP_REL));
        let icon_path = fs_root.join(STEAM_ICON_REL);
        if !icon_path.exists() {
            write_file(&icon_path, STEAM_ICON, 0o644)?;
        }
    } else {
        write_file(
            &fs_root.join(STEAM_DESKTOP_REL),
            &guest_text(STEAM_DESKTOP),
            0o644,
        )?;
        remove_if_portal_managed(&fs_root.join(STEAM_LOCAL_DESKTOP_REL));
        write_file(&fs_root.join(STEAM_ICON_REL), STEAM_ICON, 0o644)?;
    }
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
    write_payload(&box64.join("box64"), &STEAM_BOX64_BIN, 0o755)?;
    write_file(&box64.join("BOX64-LICENSE"), STEAM_BOX64_LICENSE, 0o644)?;
    write_file(
        &fs_root.join(STEAM_COMPAT_MAPPER_REL),
        &guest_text(STEAM_COMPAT_MAPPER),
        0o755,
    )?;
    if usr_sbin_is_separate_dir(fs_root) {
        write_file(&fs_root.join(PORTAL_LSOF_REL), PORTAL_LSOF, 0o755)?;
    }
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
    if steam_present(fs_root) {
        if let Err(error) = sync_steam_files(fs_root) {
            log::warn!("optional-apps: could not sync Steam files: {error:#}");
        }
        return;
    }
    if crate::core::distro::os_release_is_omarchy(fs_root) {
        let _ = fs::remove_file(fs_root.join(STEAM_MARKER_REL));
    }
    let separate_sbin = usr_sbin_is_separate_dir(fs_root);
    let has_distro_desktop = fs_root.join(STEAM_DISTRO_DESKTOP_REL).is_file();
    for rel in [
        STEAM_LAUNCHER_REL,
        STEAM_BOOTSTRAP_REL,
        STEAM_COMPAT_MAPPER_REL,
        STEAM_DESKTOP_REL,
        STEAM_LOCAL_DESKTOP_REL,
        STEAM_ICON_REL,
        PORTAL_LSOF_REL,
        STEAM_TOUCHDRAG_REL,
        STEAM_NATIVE_REL,
        STEAM_EXECMOD_REL,
        STEAM_APPINDICATOR_REL,
    ] {
        if rel == PORTAL_LSOF_REL && !separate_sbin {
            continue;
        }
        if rel == STEAM_ICON_REL && has_distro_desktop {
            continue;
        }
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
                let mut buf = vec![0u8; 32 * 1024];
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

/// Optional alternate desktop shell installed during Arch first-run setup or
/// switched on the fly from the veil.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchDesktopShell {
    Plasma,
    Caelestia,
    Noctalia,
    NextKde,
    Console,
    CaelestiaHypr,
    Vanilla,
    Dms,
    IllogicalImpulse,
    Ambxst,
    NoctaliaHypr,
}

impl ArchDesktopShell {
    pub const ALL: [Self; 11] = [
        Self::Plasma,
        Self::Caelestia,
        Self::Noctalia,
        Self::NextKde,
        Self::Console,
        Self::CaelestiaHypr,
        Self::Vanilla,
        Self::Dms,
        Self::IllogicalImpulse,
        Self::Ambxst,
        Self::NoctaliaHypr,
    ];

    pub fn setup_marker(self) -> Option<&'static str> {
        use crate::core::workspaces::*;
        match self {
            Self::Plasma => None,
            Self::Caelestia => Some(ARCH_CAELESTIA_SETUP_FILE),
            Self::Noctalia => Some(ARCH_NOCTALIA_SETUP_FILE),
            Self::NextKde => Some(ARCH_NEXTKDE_SETUP_FILE),
            Self::Console => Some(ARCH_CONSOLE_SETUP_FILE),
            Self::CaelestiaHypr => Some(ARCH_CAELESTIA_HYPR_SETUP_FILE),
            Self::Vanilla => Some(ARCH_VANILLA_SETUP_FILE),
            Self::Dms => Some(ARCH_DMS_SETUP_FILE),
            Self::IllogicalImpulse => Some(ARCH_ILLOGICAL_IMPULSE_SETUP_FILE),
            Self::Ambxst => Some(ARCH_AMBXST_SETUP_FILE),
            Self::NoctaliaHypr => Some(ARCH_NOCTALIA_HYPR_SETUP_FILE),
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Plasma => "plasma",
            Self::Caelestia => "caelestia",
            Self::Noctalia => "noctalia",
            Self::NextKde => "nextkde",
            Self::Console => "console",
            Self::CaelestiaHypr => "caelestia-hypr",
            Self::Vanilla => "vanilla",
            Self::Dms => "dms",
            Self::IllogicalImpulse => "illogical-impulse",
            Self::Ambxst => "ambxst",
            Self::NoctaliaHypr => "noctalia-hypr",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "plasma" => Some(Self::Plasma),
            "caelestia" => Some(Self::Caelestia),
            "noctalia" => Some(Self::Noctalia),
            "nextkde" => Some(Self::NextKde),
            "console" => Some(Self::Console),
            "caelestia-hypr" => Some(Self::CaelestiaHypr),
            "vanilla" => Some(Self::Vanilla),
            "dms" => Some(Self::Dms),
            "illogical-impulse" => Some(Self::IllogicalImpulse),
            "ambxst" => Some(Self::Ambxst),
            "noctalia-hypr" => Some(Self::NoctaliaHypr),
            _ => None,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Plasma => "KDE Plasma 6",
            Self::Caelestia => "Caelestia Shell",
            Self::Noctalia => "Noctalia Shell",
            Self::NextKde => "NextKde Shell",
            Self::Console => "Arch terminal",
            Self::CaelestiaHypr => "Caelestia (Hyprland)",
            Self::Vanilla => "Vanilla Hyprland",
            Self::Dms => "Dux Modular Shell",
            Self::IllogicalImpulse => "Illogical Impulse",
            Self::Ambxst => "Ambxst",
            Self::NoctaliaHypr => "Noctalia (Hyprland)",
        }
    }

    pub const fn setup_script(self) -> &'static str {
        match self {
            Self::Plasma => "/usr/local/lib/portal/portal-setup-plasma",
            Self::Caelestia => "/usr/local/lib/portal/portal-setup-caelestia",
            Self::Noctalia => "/usr/local/lib/portal/portal-setup-noctalia",
            Self::NextKde => "/usr/local/lib/portal/portal-setup-nextkde",
            Self::Console => "/usr/local/lib/portal/portal-setup-console",
            Self::CaelestiaHypr => "/usr/local/lib/portal/portal-setup-caelestia-hypr",
            Self::Vanilla => "/usr/local/lib/portal/portal-setup-vanilla",
            Self::Dms => "/usr/local/lib/portal/portal-setup-dms",
            Self::IllogicalImpulse => "/usr/local/lib/portal/portal-setup-illogical-impulse",
            Self::Ambxst => "/usr/local/lib/portal/portal-setup-ambxst",
            Self::NoctaliaHypr => "/usr/local/lib/portal/portal-setup-noctalia-hypr",
        }
    }

    pub const fn uses_hyprland(self) -> bool {
        matches!(
            self,
            Self::CaelestiaHypr
                | Self::Vanilla
                | Self::Dms
                | Self::IllogicalImpulse
                | Self::Ambxst
                | Self::NoctaliaHypr
        )
    }

    pub fn is_installed(self, fs_root: &Path) -> bool {
        if self != Self::Console
            && !self.uses_hyprland()
            && !crate::core::distro::arch_has_plasma(fs_root)
        {
            return false;
        }
        let has_hyprland = crate::core::distro::arch_has_hyprland(fs_root);
        let has_quickshell =
            fs_root.join("usr/bin/quickshell").is_file() || fs_root.join("usr/bin/qs").is_file();
        match self {
            Self::Console => crate::core::distro::arch_has_console(fs_root),
            Self::CaelestiaHypr => {
                has_hyprland
                    && has_quickshell
                    && fs_root
                        .join("opt/caelestia-hypr/quickshell/caelestia/shell.qml")
                        .is_file()
                    && user_home(fs_root)
                        .join(".config/portal-hypr/caelestia-hypr/hyprland.lua")
                        .is_file()
            }
            Self::Plasma => true,
            Self::Caelestia => {
                fs_root.join("usr/bin/quickshell").is_file()
                    && fs_root
                        .join("etc/xdg/quickshell/caelestia/shell.qml")
                        .is_file()
            }
            Self::Noctalia => fs_root.join("usr/bin/noctalia").is_file(),
            Self::NextKde => {
                let home = user_home(fs_root);
                has_quickshell
                    && home.join(".local/libexec/kos-platform").is_file()
                    && home.join(".local/libexec/kos-data-service").is_file()
                    && home.join(".config/quickshell/kos/shell.qml").is_file()
            }
            Self::Vanilla => {
                let config = user_home(fs_root).join(".config/portal-hypr/vanilla");
                has_hyprland
                    && fs_root.join("usr/bin/waybar").is_file()
                    && fs_root.join("usr/bin/nwg-drawer").is_file()
                    && fs_root.join("usr/bin/mako").is_file()
                    && [
                        "hyprland.lua",
                        "waybar.json",
                        "style.css",
                        "launcher",
                        "drawer.css",
                    ]
                    .iter()
                    .all(|name| config.join(name).is_file())
            }
            Self::Dms => {
                let home = user_home(fs_root);
                has_hyprland
                    && has_quickshell
                    && fs_root.join("usr/bin/dms").is_file()
                    && home.join(".config/portal-hypr/dms/hyprland.lua").is_file()
            }
            Self::IllogicalImpulse => {
                let home = user_home(fs_root);
                has_hyprland
                    && has_quickshell
                    && home.join(".config/quickshell/ii/shell.qml").is_file()
                    && home
                        .join(".config/portal-hypr/illogical-impulse/hyprland.lua")
                        .is_file()
            }
            Self::Ambxst => {
                let home = user_home(fs_root);
                has_hyprland
                    && has_quickshell
                    && fs_root.join("usr/local/bin/ambxst").is_file()
                    && home.join(".local/src/ambxst/shell.qml").is_file()
                    && home
                        .join(".config/portal-hypr/ambxst/hyprland.lua")
                        .is_file()
            }
            Self::NoctaliaHypr => {
                let home = user_home(fs_root);
                has_hyprland
                    && fs_root.join("usr/bin/noctalia").is_file()
                    && home
                        .join(".config/portal-hypr/noctalia-hypr/hyprland.lua")
                        .is_file()
            }
        }
    }
}

fn configured_arch_shell(fs_root: &Path) -> Option<ArchDesktopShell> {
    let raw = fs::read_to_string(fs_root.join("var/lib/localdesktop/desktop-shell")).ok()?;
    ArchDesktopShell::from_id(&raw)
}

pub(super) fn arch_hyprland_selected(fs_root: &Path) -> bool {
    configured_arch_shell(fs_root).is_some_and(ArchDesktopShell::uses_hyprland)
}

fn active_arch_shell(fs_root: &Path) -> ArchDesktopShell {
    match configured_arch_shell(fs_root) {
        Some(shell)
            if shell.is_installed(fs_root) || !crate::core::distro::arch_has_plasma(fs_root) =>
        {
            shell
        }
        _ => ArchDesktopShell::Plasma,
    }
}

#[derive(Default)]
struct ArchShellSwitchState {
    busy: bool,
    target: Option<ArchDesktopShell>,
    progress: u16,
    message: String,
    error: Option<String>,
}

static ARCH_SHELL_STATE: OnceLock<Mutex<ArchShellSwitchState>> = OnceLock::new();

fn arch_shell_state() -> &'static Mutex<ArchShellSwitchState> {
    ARCH_SHELL_STATE.get_or_init(|| Mutex::new(ArchShellSwitchState::default()))
}

/// Whether an on-the-fly Arch desktop shell switch/install is running.
pub fn shell_switch_busy() -> bool {
    arch_shell_state().lock().map(|st| st.busy).unwrap_or(false)
}

/// JSON snapshot of Arch desktop shell availability, active/installed shells,
/// and any switch currently in progress for the Veil Shell card.
pub fn arch_shell_state_json() -> String {
    let fs_root = root();
    let distro = crate::core::config::active_distro();
    let available = distro == crate::core::distro::GuestDistro::ArchArm
        && crate::core::provisioning::RuntimeArtifact::for_active_workspace().is_bootable(&fs_root);
    let active = if available {
        active_arch_shell(&fs_root)
    } else {
        ArchDesktopShell::Plasma
    };
    let installed: Vec<&str> = if available {
        ArchDesktopShell::ALL
            .into_iter()
            .filter(|shell| shell.is_installed(&fs_root))
            .map(ArchDesktopShell::id)
            .collect()
    } else {
        vec!["plasma"]
    };
    let (switching, progress, message, error) = arch_shell_state()
        .lock()
        .map(|st| {
            (
                st.target.map(ArchDesktopShell::id),
                st.progress,
                st.message.clone(),
                st.error.clone(),
            )
        })
        .unwrap_or((None, 0, String::new(), None));
    serde_json::json!({
        "available": available,
        "active": active.id(),
        "installed": installed,
        "switching": switching,
        "progress": progress,
        "message": message,
        "error": error,
    })
    .to_string()
}

/// Push the current Arch desktop shell state (and unified workspace settings)
/// to the Compose overlay.
pub fn publish_arch_shell_state() {
    compose_overlay::publish_arch_shell_state(&arch_shell_state_json());
    publish_workspace_settings_state();
}

fn update_arch_shell_progress(progress: u16, message: impl Into<String>) {
    if let Ok(mut st) = arch_shell_state().lock() {
        st.progress = st.progress.max(progress.min(100));
        st.message = message.into();
    }
    publish_arch_shell_state();
}

/// Request an on-the-fly Arch desktop shell switch (installing/building the
/// target shell first if needed, then restarting the guest session behind the
/// veil). Returns false when refused (reason published in `error`).
pub fn request_arch_shell_switch(shell_id: &str) -> bool {
    let Some(target) = ArchDesktopShell::from_id(shell_id) else {
        log::warn!("arch-shell: ignoring unknown shell {shell_id:?}");
        return false;
    };
    let fs_root = root();
    if crate::core::config::active_distro() != crate::core::distro::GuestDistro::ArchArm
        || !crate::core::provisioning::RuntimeArtifact::for_active_workspace().is_bootable(&fs_root)
    {
        return false;
    }
    let blocker: Option<&str> = if crate::android::guest::system_updates::update_in_progress() {
        Some("Wait for the system update to finish first.")
    } else if crate::android::workspace_switch::in_progress() {
        Some("Wait for the workspace switch to finish first.")
    } else if crate::android::guest::setup::anland_repair_running() {
        Some("Wait for the graphics repair to finish first.")
    } else if crate::android::guest::desktop_account::rename_busy() {
        Some("Wait for the username change to finish first.")
    } else if aur_setup_busy() {
        Some("Wait for AUR setup to finish first.")
    } else if coordinator()
        .lock()
        .map(|c| c.worker || !c.queue.is_empty())
        .unwrap_or(true)
    {
        Some("Wait for optional app installs to finish first.")
    } else {
        None
    };
    let already_installed = target.is_installed(&fs_root);
    {
        let Ok(mut st) = arch_shell_state().lock() else {
            return false;
        };
        if st.busy {
            return false;
        }
        if let Some(reason) = blocker {
            st.error = Some(reason.to_owned());
            drop(st);
            publish_arch_shell_state();
            return false;
        }
        if active_arch_shell(&fs_root) == target {
            st.error = None;
            drop(st);
            publish_arch_shell_state();
            return false;
        }
        st.busy = true;
        st.target = Some(target);
        st.progress = 4;
        st.message = if already_installed {
            format!("Configuring {}…", target.display_name())
        } else {
            format!("Setting up {}…", target.display_name())
        };
        st.error = None;
    }
    publish_arch_shell_state();
    diagnostics::host_event(
        "arch-shell",
        &format!(
            "switch-start target={} installed={already_installed}",
            target.id()
        ),
    );
    let spawned = thread::Builder::new()
        .name("arch-shell-switch".into())
        .spawn(move || run_arch_shell_switch(target));
    if let Err(error) = spawned {
        log::error!("arch-shell: could not spawn worker: {error}");
        if let Ok(mut st) = arch_shell_state().lock() {
            st.busy = false;
            st.target = None;
            st.progress = 0;
            st.message.clear();
            st.error = Some("Portal couldn't start the shell switch.".into());
        }
        publish_arch_shell_state();
        return false;
    }
    true
}

fn run_arch_shell_switch(target: ArchDesktopShell) {
    let outcome = std::panic::catch_unwind(|| -> anyhow::Result<()> {
        let _apt = crate::android::guest::system_updates::apt_lock();
        let fs_root = root();
        crate::android::guest::setup::sync_arch_shell_setup_scripts(&fs_root);
        let needs_install = !target.is_installed(&fs_root);
        if needs_install {
            let progress: SetupAppsProgress = Arc::new(|frac, msg| {
                let pct = (4.0 + frac.clamp(0.0, 1.0) * 84.0).round() as u16;
                update_arch_shell_progress(pct, msg);
            });
            install_arch_modules(false, Some(target), 0, progress)?;
        } else {
            update_arch_shell_progress(35, format!("Configuring {}…", target.display_name()));
            let output = GuestRuntime::active().execute(
                ProcessSpec::new(target.setup_script())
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
                "{} exited with {}: {}",
                target.setup_script(),
                output.status,
                log_tail(&output.stderr)
            );
        }
        drop(_apt);
        update_arch_shell_progress(92, format!("Restarting into {}…", target.display_name()));
        crate::android::workspace_switch::restart_active_workspace_for_shell(target.display_name())
            .map_err(|reason| anyhow::anyhow!("{reason}"))?;
        Ok(())
    })
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the shell switch worker panicked")));

    match outcome {
        Ok(()) => {
            diagnostics::host_event(
                "arch-shell",
                &format!("switch-complete target={}", target.id()),
            );
            if let Ok(mut st) = arch_shell_state().lock() {
                st.busy = false;
                st.target = None;
                st.progress = 100;
                st.message.clear();
                st.error = None;
            }
        }
        Err(error) => {
            let detail = format!("{error:#}");
            log::error!("arch-shell: switch to {} failed: {detail}", target.id());
            diagnostics::host_event(
                "arch-shell-failed",
                &format!("target={} {detail}", target.id()),
            );
            if let Ok(mut st) = arch_shell_state().lock() {
                st.busy = false;
                st.target = None;
                st.progress = 0;
                st.message.clear();
                st.error = Some(detail);
            }
        }
    }
    publish_arch_shell_state();
}

/// JNI: current Arch desktop shell state as JSON for the Veil Shell card.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeArchShellState(
    env: jni::JNIEnv,
    _class: jni::objects::JObject,
) -> jni::sys::jstring {
    match env.new_string(arch_shell_state_json()) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            log::error!("Could not allocate Arch shell state: {error}");
            let _ = env.exception_clear();
            std::ptr::null_mut()
        }
    }
}

/// JNI: switch (and install/build if needed) the active Arch workspace's
/// desktop shell on the fly, restarting the guest session behind the veil.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeSwitchArchShell(
    mut env: jni::JNIEnv,
    _class: jni::objects::JObject,
    shell_id: jni::objects::JString,
) -> jni::sys::jboolean {
    let Ok(id) = env.get_string(&shell_id) else {
        let _ = env.exception_clear();
        return 0;
    };
    let id = id.to_string_lossy().into_owned();
    u8::from(request_arch_shell_switch(&id))
}

#[derive(Default)]
struct ArchAurSetupState {
    busy: bool,
    progress: u16,
    message: String,
    error: Option<String>,
}

static ARCH_AUR_STATE: OnceLock<Mutex<ArchAurSetupState>> = OnceLock::new();

fn arch_aur_state() -> &'static Mutex<ArchAurSetupState> {
    ARCH_AUR_STATE.get_or_init(|| Mutex::new(ArchAurSetupState::default()))
}

/// Whether on-demand Arch AUR setup (`base-devel`, `git`, `yay`) is running.
pub fn aur_setup_busy() -> bool {
    arch_aur_state().lock().map(|st| st.busy).unwrap_or(false)
}

/// Whether AUR tooling (`base-devel`, `fakeroot`, `git`, `yay`) is already
/// installed on the Arch workspace rooted at `fs_root`.
pub fn is_arch_aur_installed(fs_root: &Path) -> bool {
    if !fs_root.join("usr/bin/yay").is_file() {
        return false;
    }
    // Reading every package's `desc` is ~1000 files: the answer is cached
    // per local database, which pacman's add/remove of a package entry
    // always touches (directory mtime).
    static CACHE: Mutex<Option<(std::path::PathBuf, std::time::SystemTime, bool)>> =
        Mutex::new(None);
    let local = fs_root.join("var/lib/pacman/local");
    let stamp = fs::metadata(&local).and_then(|meta| meta.modified()).ok();
    if let (Some(stamp), Ok(cache)) = (stamp, CACHE.lock()) {
        if let Some((path, cached, answer)) = cache.as_ref() {
            if *path == local && *cached == stamp {
                return *answer;
            }
        }
    }
    let installed = installed_pacman_packages(&local);
    let answer = ["base-devel", "fakeroot", "git", "yay"]
        .iter()
        .all(|pkg| installed.contains(*pkg));
    if let (Some(stamp), Ok(mut cache)) = (stamp, CACHE.lock()) {
        *cache = Some((local, stamp, answer));
    }
    answer
}

fn update_arch_aur_progress(progress: u16, message: impl Into<String>) {
    if let Ok(mut st) = arch_aur_state().lock() {
        st.progress = st.progress.max(progress.min(100));
        st.message = message.into();
    }
    publish_workspace_settings_state();
}

/// Start on-demand Arch AUR setup (`base-devel`, `git`, `yay`) in the
/// background while the desktop keeps running.
pub fn request_arch_aur_setup() -> bool {
    let fs_root = root();
    if crate::core::config::active_distro() != crate::core::distro::GuestDistro::ArchArm
        || !crate::core::provisioning::RuntimeArtifact::for_active_workspace().is_bootable(&fs_root)
    {
        return false;
    }
    if is_arch_aur_installed(&fs_root) {
        if let Ok(mut st) = arch_aur_state().lock() {
            st.error = None;
        }
        publish_workspace_settings_state();
        return false;
    }
    let blocker: Option<&str> = if crate::android::guest::system_updates::update_in_progress() {
        Some("Wait for the system update to finish first.")
    } else if crate::android::workspace_switch::in_progress() {
        Some("Wait for the workspace switch to finish first.")
    } else if crate::android::guest::setup::anland_repair_running() {
        Some("Wait for the graphics repair to finish first.")
    } else if crate::android::guest::desktop_account::rename_busy() {
        Some("Wait for the username change to finish first.")
    } else if shell_switch_busy() {
        Some("Wait for the desktop shell switch to finish first.")
    } else if coordinator()
        .lock()
        .map(|c| c.worker || !c.queue.is_empty())
        .unwrap_or(true)
    {
        Some("Wait for optional app installs to finish first.")
    } else {
        None
    };
    {
        let Ok(mut st) = arch_aur_state().lock() else {
            return false;
        };
        if st.busy {
            return false;
        }
        if let Some(reason) = blocker {
            st.error = Some(reason.to_owned());
            drop(st);
            publish_workspace_settings_state();
            return false;
        }
        st.busy = true;
        st.progress = 3;
        st.message = "Setting up AUR…".to_owned();
        st.error = None;
    }
    publish_workspace_settings_state();
    diagnostics::host_event("arch-aur", "setup-start");
    let spawned = thread::Builder::new()
        .name("arch-aur-setup".into())
        .spawn(run_arch_aur_setup);
    if let Err(error) = spawned {
        log::error!("arch-aur: could not spawn worker: {error}");
        if let Ok(mut st) = arch_aur_state().lock() {
            st.busy = false;
            st.progress = 0;
            st.message.clear();
            st.error = Some("Portal couldn't start AUR setup.".into());
        }
        publish_workspace_settings_state();
        return false;
    }
    true
}

fn run_arch_aur_setup() {
    let outcome = std::panic::catch_unwind(|| -> anyhow::Result<()> {
        let _apt = crate::android::guest::system_updates::apt_lock();
        let progress: SetupAppsProgress = Arc::new(|frac, msg| {
            let pct = (3.0 + frac.clamp(0.0, 1.0) * 96.0).round() as u16;
            update_arch_aur_progress(pct, msg);
        });
        install_arch_modules(true, None, 0, progress)?;
        Ok(())
    })
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the AUR setup worker panicked")));

    match outcome {
        Ok(()) => {
            diagnostics::host_event("arch-aur", "setup-complete");
            if let Ok(mut st) = arch_aur_state().lock() {
                st.busy = false;
                st.progress = 100;
                st.message.clear();
                st.error = None;
            }
        }
        Err(error) => {
            let detail = format!("{error:#}");
            log::error!("arch-aur: setup failed: {detail}");
            diagnostics::host_event("arch-aur-failed", &detail);
            if let Ok(mut st) = arch_aur_state().lock() {
                st.busy = false;
                st.progress = 0;
                st.message.clear();
                st.error = Some(detail);
            }
        }
    }
    publish_workspace_settings_state();
}

/// Unified Workspace Settings JSON snapshot for the Veil card: Linux user
/// account, Arch AUR availability/status/progress, and Arch desktop shell state.
pub fn workspace_settings_state_json() -> String {
    let fs_root = root();
    let distro = crate::core::config::active_distro();
    let bootable =
        crate::core::provisioning::RuntimeArtifact::for_active_workspace().is_bootable(&fs_root);
    let is_arch = distro == crate::core::distro::GuestDistro::ArchArm && bootable;
    let aur_installed = if is_arch {
        is_arch_aur_installed(&fs_root)
    } else {
        false
    };
    let (aur_busy, aur_progress, aur_message, aur_error) = arch_aur_state()
        .lock()
        .map(|st| (st.busy, st.progress, st.message.clone(), st.error.clone()))
        .unwrap_or((false, 0, String::new(), None));
    let user = crate::android::guest::desktop_account::ui_snapshot();
    serde_json::json!({
        "username": user.account.login,
        "displayName": user.account.display_name,
        "userHome": user.account.home,
        "userRenaming": user.busy,
        "userRenameTarget": user.target,
        "userRenameProgress": user.progress,
        "userRenameMessage": user.message,
        "userRenameError": user.error,
        "aurAvailable": is_arch,
        "aurInstalled": aur_installed,
        "aurBusy": aur_busy,
        "aurProgress": aur_progress,
        "aurMessage": aur_message,
        "aurError": aur_error,
    })
    .to_string()
}

/// Push the unified Workspace Settings snapshot to the Compose overlay.
pub fn publish_workspace_settings_state() {
    compose_overlay::publish_workspace_settings_state(&workspace_settings_state_json());
}

/// JNI: current Workspace Settings state (user account + AUR) as JSON.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeWorkspaceSettingsState(
    env: jni::JNIEnv,
    _class: jni::objects::JObject,
) -> jni::sys::jstring {
    match env.new_string(workspace_settings_state_json()) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            log::error!("Could not allocate workspace settings state: {error}");
            let _ = env.exception_clear();
            std::ptr::null_mut()
        }
    }
}

/// JNI: rename the active workspace's Linux user (login, display name, home)
/// and restart the desktop session cleanly behind the veil.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeRenameDesktopUser(
    mut env: jni::JNIEnv,
    _class: jni::objects::JObject,
    username: jni::objects::JString,
) -> jni::sys::jboolean {
    let Ok(name) = env.get_string(&username) else {
        let _ = env.exception_clear();
        return 0;
    };
    let name = name.to_string_lossy().into_owned();
    u8::from(crate::android::guest::desktop_account::request_rename_user(
        &name,
    ))
}

/// JNI: install Arch AUR tooling (`base-devel`, `git`, `yay`) on the active
/// Arch workspace while the desktop keeps running.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeSetupArchAur(
    _env: jni::JNIEnv,
    _class: jni::objects::JObject,
) -> jni::sys::jboolean {
    u8::from(request_arch_aur_setup())
}

fn parse_ninja_step_progress(line: &str) -> Option<(u32, u32)> {
    // Matches "[12/140] Building CXX object ..."
    let rest = line.strip_prefix('[')?;
    let close = rest.find(']')?;
    let slash = rest[..close].find('/')?;
    let done: u32 = rest[..slash].trim().parse().ok()?;
    let total: u32 = rest[slash + 1..close].trim().parse().ok()?;
    (total > 0).then_some((done.min(total), total))
}

// The console is part of the base. Graphics are installed only for a desktop.
const ARCH_GRAPHICS: &[&str] = &[
    "mesa",
    "vulkan-freedreno",
    "vulkan-mesa-implicit-layers",
    "xorg-xwayland",
    "xorg-xauth",
    "xorg-xrdb",
    "xorg-xinput",
    "wl-clipboard",
    "xdg-user-dirs",
    "xdg-utils",
    "desktop-file-utils",
    "shared-mime-info",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk",
    "pipewire",
    "pipewire-pulse",
    "pipewire-alsa",
    "pipewire-jack",
    "pipewire-v4l2",
    "gst-plugin-pipewire",
    "wireplumber",
    "libcanberra",
    "sound-theme-freedesktop",
    "ibus",
    "ffmpeg",
    "gst-libav",
    "gst-plugins-base",
    "gst-plugins-good",
    "noto-fonts",
    "noto-fonts-emoji",
    "ttf-liberation",
    "inter-font",
    "gsettings-desktop-schemas",
];

const ARCH_PLASMA_PACKAGES: &[&str] = &[
    "kwin",
    "plasma-desktop",
    "plasma-workspace",
    "plasma-pa",
    "plasma-systemmonitor",
    "kscreen",
    "kde-gtk-config",
    "xdg-desktop-portal-kde",
    "breeze",
    "breeze-gtk",
    "breeze-icons",
    "polkit-kde-agent",
    "kdialog",
    "qt6-tools",
    "kio-extras",
];

// Stable bit assignments shared with ArchApp in PortalSetupScreen.kt.
// Only these package names can enter the command from the setup preferences.
const ARCH_APPS: &[(u32, &str)] = &[
    (1, "firefox"),
    (2, "dolphin"),
    (4, "konsole"),
    (8, "kate"),
    (16, "ark"),
    (32, "spectacle"),
    (64, "flatpak"),
    (128, "noto-fonts-cjk"),
];

// A staged, unpublished ArchPortal build can participate in the same dependency
// resolution as the live repositories. Pacman checks the package against the
// pinned database. Never edit the workspace's pacman.conf or shadow live builds.
#[cfg(feature = "portal-debug")]
fn arch_preview_config(shell: ArchDesktopShell) -> anyhow::Result<&'static str> {
    use sha2::{Digest, Sha256};

    const PACKAGE: &str = "caelestia-hypr-2.6.0-1-aarch64.pkg.tar.zst";
    const INDEX_SHA: &str = "faeb035b596291212d3127ca513f2399315d05f03bbe0968f4952d7c9cc4bb5c";
    let source = Path::new(crate::core::config::APP_FILES_ROOT).join("runtime-images");
    if shell != ArchDesktopShell::CaelestiaHypr || !source.join(PACKAGE).is_file() {
        return Ok("");
    }
    let index = fs::read(source.join("portal-preview.db"))?;
    anyhow::ensure!(
        format!("{:x}", Sha256::digest(&index)) == INDEX_SHA,
        "Unexpected Arch preview package index"
    );
    let cache = root().join("var/cache/portal-preview");
    fs::create_dir_all(&cache)?;
    fs::write(cache.join("portal-preview.db"), index)?;
    fs::copy(source.join(PACKAGE), cache.join(PACKAGE))?;
    let mut config = fs::read_to_string(root().join("etc/pacman.conf"))?;
    config.push_str(
        "\n[portal-preview]\nSigLevel = Optional\nServer = file:///var/cache/portal-preview\n",
    );
    fs::write(cache.join("pacman.conf"), config)?;
    Ok(" --config /var/cache/portal-preview/pacman.conf")
}

/// None means only AUR tools were requested from the running workspace.
pub fn install_arch_modules(
    install_aur: bool,
    desktop: Option<ArchDesktopShell>,
    apps: u32,
    report: SetupAppsProgress,
) -> anyhow::Result<()> {
    let shell = desktop.unwrap_or(ArchDesktopShell::Console);
    let graphics = shell != ArchDesktopShell::Console;
    let need_plasma =
        graphics && !shell.uses_hyprland() && !crate::core::distro::arch_has_plasma(&root());
    let label = match (install_aur, desktop) {
        (_, None) => "Setting up AUR".to_owned(),
        (true, Some(s)) => format!("Setting up AUR and {}", s.display_name()),
        (false, Some(s)) => format!("Setting up {}", s.display_name()),
    };
    report(0.02, format!("{label} (selecting fastest mirror)"));
    rank_arch_mirrors_if_default(&root());

    let mut packages: Vec<&str> = Vec::new();
    let mut push_pkg = |pkg: &'static str| {
        if !packages.contains(&pkg) {
            packages.push(pkg);
        }
    };
    if graphics {
        for &pkg in ARCH_GRAPHICS {
            push_pkg(pkg);
        }
        for &(flag, name) in ARCH_APPS {
            if apps & flag != 0 {
                push_pkg(name);
            }
        }
    } else if desktop.is_some() && !crate::core::distro::arch_has_console(&root()) {
        push_pkg("foot");
        push_pkg("ttf-dejavu");
    }
    if need_plasma {
        for &pkg in ARCH_PLASMA_PACKAGES {
            push_pkg(pkg);
        }
    }
    if install_aur {
        for pkg in ["base-devel", "git", "yay"] {
            push_pkg(pkg);
        }
    }
    match shell {
        ArchDesktopShell::Caelestia => {
            for pkg in ["caelestia-kde", "quickshell"] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::Noctalia => push_pkg("noctalia"),
        ArchDesktopShell::NextKde => {
            for pkg in [
                "quickshell",
                "cmake",
                "ninja",
                "gcc",
                "go",
                "pkgconf",
                "gettext",
                "extra-cmake-modules",
                "patchelf",
                "vulkan-headers",
                "fcitx5",
                "git",
                "cliphist",
                "wl-clipboard",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::CaelestiaHypr => {
            for pkg in [
                "hyprland",
                "xdg-desktop-portal-hyprland",
                "quickshell",
                "caelestia-hypr",
                "papirus-icon-theme",
                "foot",
                "binutils",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::Console => {}
        ArchDesktopShell::Vanilla => {
            for pkg in [
                "hyprland",
                "xdg-desktop-portal-hyprland",
                "waybar",
                "foot",
                "nwg-drawer",
                "mako",
                "wl-clipboard",
                "binutils",
                "gawk",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::Dms => {
            for pkg in [
                "hyprland",
                "xdg-desktop-portal-hyprland",
                "quickshell",
                "dux-shell",
                "dux-gop",
                "matugen",
                "cava",
                "cliphist",
                "wl-clipboard",
                "qt6ct",
                "qt6-multimedia",
                "adw-gtk-theme",
                "ttf-jetbrains-mono-nerd",
                "grim",
                "slurp",
                "wtype",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::IllogicalImpulse => {
            for pkg in [
                "hyprland",
                "xdg-desktop-portal-hyprland",
                "quickshell",
                "qt6-5compat",
                "qt6-imageformats",
                "qt6-multimedia",
                "qt6-positioning",
                "qt6-quicktimeline",
                "qt6-sensors",
                "qt6-svg",
                "qt6-tools",
                "qt6-translations",
                "qt6-virtualkeyboard",
                "kirigami",
                "kdialog",
                "syntax-highlighting",
                "matugen",
                "cliphist",
                "wl-clipboard",
                "cava",
                "fuzzel",
                "jq",
                "bc",
                "ripgrep",
                "imagemagick",
                "libqalculate",
                "wtype",
                "grim",
                "slurp",
                "adw-gtk-theme",
                "ttf-jetbrains-mono-nerd",
                "fish",
                "starship",
                "foot",
                "git",
                "curl",
                "uv",
                "python",
                "python-pillow",
                "python-psutil",
                "python-requests",
                "python-pywayland",
                "python-gobject",
                "python-cairo",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::Ambxst => {
            for pkg in [
                "hyprland",
                "xdg-desktop-portal-hyprland",
                "quickshell",
                "qt6-svg",
                "qt6-tools",
                "qt6-imageformats",
                "qt6-multimedia",
                "qt6-shadertools",
                "syntax-highlighting",
                "breeze-icons",
                "hicolor-icon-theme",
                "matugen",
                "fuzzel",
                "playerctl",
                "jq",
                "sqlite",
                "inetutils",
                "wtype",
                "zenity",
                "libnotify",
                "adw-gtk-theme",
                "ttf-roboto",
                "ttf-roboto-mono",
                "ttf-nerd-fonts-symbols",
                "cliphist",
                "wl-clipboard",
                "grim",
                "slurp",
                "git",
                "unzip",
                "curl",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::NoctaliaHypr => {
            for pkg in [
                "hyprland",
                "xdg-desktop-portal-hyprland",
                "noctalia",
                "cliphist",
                "wl-clipboard",
                "grim",
                "slurp",
                "adw-gtk-theme",
            ] {
                push_pkg(pkg);
            }
        }
        ArchDesktopShell::Plasma => {}
    }
    if packages.is_empty() {
        if desktop.is_some() {
            run_pacman_lines(shell.setup_script(), |_| {})?;
        }
        return Ok(());
    }
    // Reserve extra progress room for shells that fetch external assets or build
    // from source so the bar advances steadily after pacman completes.
    let (dl_start, dl_span, inst_start, inst_span) = match shell {
        ArchDesktopShell::NextKde => (0.10_f32, 0.20_f32, 0.32_f32, 0.12_f32),
        ArchDesktopShell::IllogicalImpulse | ArchDesktopShell::Ambxst => {
            (0.10_f32, 0.36_f32, 0.48_f32, 0.24_f32)
        }
        _ => (0.12_f32, 0.48_f32, 0.62_f32, 0.26_f32),
    };
    #[cfg(feature = "portal-debug")]
    let config = arch_preview_config(shell)?;
    #[cfg(not(feature = "portal-debug"))]
    let config = "";
    let cmd = format!(
        "pacman -Syu --noconfirm --needed{config} {}",
        packages.join(" ")
    );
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
                    let next_frac = dl_start + dl_span * ratio as f32;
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
                    let frac = st.fraction.max(dl_start + dl_span * 0.20);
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
                .max(inst_start + inst_span * (done as f32 / total.max(1) as f32));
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
                st.fraction = st.fraction.max(dl_start);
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
                    .max(inst_start + inst_span * (done.min(total) as f32 / total as f32))
            } else {
                st.fraction.max(inst_start + inst_span * 0.15)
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
    if need_plasma {
        super::setup::sync_kwin_wrapper(&root());
        anyhow::ensure!(
            crate::core::distro::arch_has_plasma(&root()),
            "KWin or Plasma is missing after the install"
        );
    }
    if install_aur {
        for required in ["base-devel", "fakeroot", "git", "yay"] {
            anyhow::ensure!(
                installed.contains(required),
                "Arch AUR package {required} is not installed after pacman completed"
            );
        }
    }
    match shell {
        ArchDesktopShell::Caelestia => {
            for required in ["caelestia-kde", "quickshell"] {
                anyhow::ensure!(
                    installed.contains(required),
                    "Caelestia package {required} is not installed after pacman completed"
                );
            }
            report(0.92, "Configuring Caelestia Shell".to_owned());
            let output = GuestRuntime::active().execute(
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
        ArchDesktopShell::Noctalia => {
            anyhow::ensure!(
                installed.contains("noctalia"),
                "Noctalia package noctalia is not installed after pacman completed"
            );
            report(0.92, "Configuring Noctalia Shell".to_owned());
            let output = GuestRuntime::active().execute(
                ProcessSpec::new("/usr/local/lib/portal/portal-setup-noctalia")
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
                "portal-setup-noctalia exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        ArchDesktopShell::NextKde => {
            for required in [
                "quickshell",
                "cmake",
                "ninja",
                "go",
                "pkgconf",
                "extra-cmake-modules",
            ] {
                anyhow::ensure!(
                    installed.contains(required),
                    "NextKde build dependency {required} is not installed after pacman completed"
                );
            }
            report(0.45, "Building NextKde Shell".to_owned());
            let build_report = report.clone();
            let build_frac = Arc::new(Mutex::new(0.45_f32));
            let build_frac_cb = Arc::clone(&build_frac);
            let output = GuestRuntime::active().execute(
                ProcessSpec::new("/usr/local/lib/portal/portal-setup-nextkde")
                    .with_env("HOME", "/root")
                    .with_env(
                        "PATH",
                        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                    ),
                Some(Arc::new(move |line: String| {
                    let trimmed = line.trim();
                    if trimmed == "PORTAL_NEXTKDE_STAGE=cloning" {
                        if let Ok(mut f) = build_frac_cb.lock() {
                            *f = f.max(0.46);
                            build_report(*f, "Downloading NextKde Shell".to_owned());
                        }
                    } else if trimmed == "PORTAL_NEXTKDE_STAGE=building" {
                        if let Ok(mut f) = build_frac_cb.lock() {
                            *f = f.max(0.50);
                            build_report(*f, "Building NextKde Shell".to_owned());
                        }
                    } else if trimmed == "PORTAL_NEXTKDE_STAGE=configuring" {
                        if let Ok(mut f) = build_frac_cb.lock() {
                            *f = f.max(0.95);
                            build_report(*f, "Configuring NextKde Shell".to_owned());
                        }
                    } else if let Some((done, total)) = parse_ninja_step_progress(trimmed) {
                        if let Ok(mut f) = build_frac_cb.lock() {
                            let next = 0.50 + 0.43 * (done as f32 / total.max(1) as f32);
                            if next > *f + 0.01 {
                                *f = next;
                                build_report(
                                    *f,
                                    format!("Building NextKde Shell: {done} of {total}"),
                                );
                            }
                        }
                    }
                })),
                None,
            );
            anyhow::ensure!(
                output.status.success(),
                "portal-setup-nextkde exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        ArchDesktopShell::Console if desktop.is_none() => {}
        ArchDesktopShell::Console | ArchDesktopShell::CaelestiaHypr | ArchDesktopShell::Plasma => {
            run_pacman_lines(shell.setup_script(), |_| {})?;
        }
        ArchDesktopShell::Vanilla | ArchDesktopShell::Dms => {
            let required_packages = if shell == ArchDesktopShell::Vanilla {
                ["hyprland", "waybar", "nwg-drawer"]
            } else {
                ["hyprland", "dux-shell", "quickshell"]
            };
            for required in required_packages {
                anyhow::ensure!(
                    installed.contains(required),
                    "{} package {required} is not installed after pacman completed",
                    shell.display_name()
                );
            }
            report(0.92, format!("Configuring {}", shell.display_name()));
            let output = GuestRuntime::active().execute(
                ProcessSpec::new(shell.setup_script())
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
                "{} exited with {}: {}",
                shell.setup_script(),
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        ArchDesktopShell::IllogicalImpulse => {
            for required in ["hyprland", "quickshell", "git"] {
                anyhow::ensure!(
                    installed.contains(required),
                    "Illogical Impulse package {required} is not installed after pacman completed"
                );
            }
            report(0.74, "Downloading Illogical Impulse".to_owned());
            let stage_report = report.clone();
            let output = GuestRuntime::active().execute(
                ProcessSpec::new("/usr/local/lib/portal/portal-setup-illogical-impulse")
                    .with_env("HOME", "/root")
                    .with_env(
                        "PATH",
                        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                    ),
                Some(Arc::new(move |line: String| match line.trim() {
                    "PORTAL_SHELL_STAGE=cloning" => {
                        stage_report(0.76, "Downloading Illogical Impulse".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=deploying" => {
                        stage_report(0.82, "Installing Illogical Impulse files".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=fonts" => {
                        stage_report(0.86, "Installing Material Symbols fonts".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=python" => {
                        stage_report(0.90, "Setting up dynamic color theming".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=configuring" => {
                        stage_report(0.95, "Configuring Illogical Impulse".to_owned())
                    }
                    _ => {}
                })),
                None,
            );
            anyhow::ensure!(
                output.status.success(),
                "portal-setup-illogical-impulse exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        ArchDesktopShell::Ambxst => {
            for required in ["hyprland", "quickshell", "git", "curl", "unzip"] {
                anyhow::ensure!(
                    installed.contains(required),
                    "Ambxst package {required} is not installed after pacman completed"
                );
            }
            report(0.74, "Downloading Ambxst".to_owned());
            let stage_report = report.clone();
            let output = GuestRuntime::active().execute(
                ProcessSpec::new("/usr/local/lib/portal/portal-setup-ambxst")
                    .with_env("HOME", "/root")
                    .with_env(
                        "PATH",
                        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                    ),
                Some(Arc::new(move |line: String| match line.trim() {
                    "PORTAL_SHELL_STAGE=cloning" => {
                        stage_report(0.76, "Downloading Ambxst shell".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=binaries" => {
                        stage_report(0.83, "Downloading Ambxst ARM64 binaries".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=fonts" => {
                        stage_report(0.90, "Installing Phosphor Icons fonts".to_owned())
                    }
                    "PORTAL_SHELL_STAGE=configuring" => {
                        stage_report(0.95, "Configuring Ambxst".to_owned())
                    }
                    _ => {}
                })),
                None,
            );
            anyhow::ensure!(
                output.status.success(),
                "portal-setup-ambxst exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        ArchDesktopShell::NoctaliaHypr => {
            for required in ["hyprland", "noctalia"] {
                anyhow::ensure!(
                    installed.contains(required),
                    "Noctalia (Hyprland) package {required} is not installed after pacman completed"
                );
            }
            report(0.92, "Configuring Noctalia (Hyprland)".to_owned());
            let output = GuestRuntime::active().execute(
                ProcessSpec::new("/usr/local/lib/portal/portal-setup-noctalia-hypr")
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
                "portal-setup-noctalia-hypr exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    if let Some(target) = desktop {
        anyhow::ensure!(
            target.is_installed(&root()),
            "{} is incomplete",
            target.display_name()
        );
    }
    report(
        1.0,
        format!(
            "{} ready",
            desktop.map_or("AUR", ArchDesktopShell::display_name)
        ),
    );
    Ok(())
}
