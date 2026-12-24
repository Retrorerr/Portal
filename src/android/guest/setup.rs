use super::{
    anland_repair::{
        anland_repair_coordinator, attach_to_anland_repair, publish_repair_snapshot,
        AnlandRepairResult, AnlandRepairState, ANLAND_REPAIR_ERROR_MESSAGE, PREPARED_ANLAND_LAUNCH,
    },
    assets::write_executable,
    debian::{
        ensure_app_compatibility, ensure_battery_widget, ensure_desktop_extras,
        finish_interrupted_package_work, install_mozilla_firefox, installed_dpkg_packages,
        provision_ibus_packages, repair_package_dependencies, setup_mozilla_firefox,
        sync_firefox_esr_diversion, DPKG_INFO_MIGRATION_MARKER,
    },
    first_look::{
        apply_initial_preferences_before_commit, can_launch_pending_initial_preferences,
        retire_provisional_session,
    },
    network_files::{sync_guest_network_config, GuestDnsFollower},
    overlays::sync_crash_handler,
    session_files::{
        prepare_desktop_login, refresh_chromium_entries, sync_arch_shell_setup_scripts,
        sync_bwrap_shim, sync_sudo_access, sync_system_services, try_sync_session_runtime_files,
        CHROMIUM_ENTRIES_HELPER,
    },
    user_config::setup_plasma_wayland,
};
use crate::{
    android::{
        app::build::PolarBearBackend,
        backend::{
            status::{ErrorVariant, StatusBackend},
            wayland::{Compositor, TouchMode, WaylandBackend},
        },
        diagnostics,
        runtime::guest::GuestRuntime,
        utils::{
            application_context::get_application_context,
            ndk::{
                active_refresh_millihz, long_press_timeout_ms, run_in_jvm, scale_factor,
                touch_slop_px,
            },
        },
    },
    core::{
        config::{rootfs, APP_FILES_ROOT},
        guest_browser as browser,
        install_plan::{
            AppearanceChoice, AppliedAppearance, InstallPlan, InstallPlanState, OptionalApp,
            PersistedInstallPlan, INSTALL_PLAN_FILE,
        },
        provisioning::{InstallOperationState, ProvisioningPhase, ProvisioningSnapshot},
        runtime::ProcessSpec,
        signal::{self, Signal},
    },
};
use anyhow::Context;
use jni::{objects::JObject, sys::_jobject};
use smithay::utils::Clock;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process,
    sync::{atomic::Ordering, Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use winit::platform::android::activity::AndroidApp;

pub(super) struct SetupOptions {
    pub progress: Arc<dyn Fn(ProvisioningSnapshot) + Send + Sync>,
    /// Exact native-validated choices accepted before this worker started.
    /// Stages must never recover choices from Compose defaults or current
    /// Android settings.
    pub install_plan: Option<InstallPlan>,
    /// Optional apt selections are first-install work only. Existing
    /// bootable runtimes never replay this transaction on launch.
    pub install_optional_apps: bool,
}

/// Completion hook used by the lifecycle owner to leave the setup status backend
/// and send an event through its event-loop proxy. Keeping this hook outside
/// `StatusBackend` avoids recreating the NativeActivity just to swap to the
/// Wayland backend.
pub type SetupCompletionCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// Setup is a process that should be done **only once** when the user installed the app.
/// The setup process consists of several stages.
/// Each stage is a function that takes the `SetupOptions` and returns a `StageOutput`.
type SetupStage = Box<dyn Fn(&SetupOptions) -> StageOutput + Send>;
type NamedSetupStage = (&'static str, SetupStage);

/// Each stage should indicate whether the associated task is done previously or not.
/// Thus, it should return a finished status if the task is done, so that the setup process can move on to the next stage.
/// Otherwise, it should return a `JoinHandle`, so that the setup process can wait for the task to finish, but not block the main thread so that the setup progress can be reported to the user.
///
/// Where work belongs:
/// - Heavy/long work belongs inside the spawned thread of a returned `Some(JoinHandle)`, so it runs once at install and surfaces as setup progress.
/// - Simple/light tasks or important settings that must be run every launch (e.g. the Firefox config) can be done inline on the `None` path.
pub(super) type StageOutput = Option<JoinHandle<anyhow::Result<()>>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SetupFailureKind {
    Network,
    Storage,
    Verification,
    Extraction,
    Graphics,
    Filesystem,
    Stage,
}

#[derive(Clone, Debug)]
pub(super) struct SetupFailure {
    pub stage: String,
    pub kind: SetupFailureKind,
    /// Detailed diagnostics stay in native logs/diagnostics and never cross
    /// the installer UI boundary.
    pub diagnostic: String,
    pub user_message: String,
}

impl SetupFailure {
    pub(super) fn from_detail(index: usize, name: &str, detail: impl Into<String>) -> Self {
        let diagnostic = detail.into();
        let lower = diagnostic.to_ascii_lowercase();
        // The overlay installer's own verdict, below pacman's download log.
        let kind = if lower.contains("graphics don't match this omarchy yet") {
            SetupFailureKind::Graphics
        // Network first: download errors quote the URL, whose ".tar.xz"
        // would otherwise read as an extraction failure.
        } else if lower.contains("waiting for a network connection")
            || lower.contains("error sending request")
            || lower.contains("dns error")
            || lower.contains("connection")
        {
            SetupFailureKind::Network
        } else if lower.contains("no space")
            || lower.contains("enospc")
            || lower.contains("storage")
            || lower.contains("free space")
        {
            SetupFailureKind::Storage
        } else if lower.contains("plasma") {
            // Handoff failures; "start" must not read as "tar" below.
            SetupFailureKind::Stage
        } else if lower.contains("sha-256")
            || lower.contains("sha256")
            || lower.contains("size mismatch")
            || lower.contains("content-range")
            || lower.contains("verify")
        {
            SetupFailureKind::Verification
        } else if lower.contains("extract")
            || lower.contains("archive")
            || lower.contains(".tar")
            || lower.contains("tar:")
            || lower.contains("unsafe runtime")
        {
            SetupFailureKind::Extraction
        } else if lower.contains("http")
            || lower.contains("download")
            || lower.contains("timeout")
            || lower.contains("connection")
            || lower.contains("dns")
        {
            SetupFailureKind::Network
        } else if lower.contains("mesa") || lower.contains("kgsl") || lower.contains("gbm") {
            SetupFailureKind::Graphics
        } else if lower.contains("permission")
            || lower.contains("filesystem")
            || lower.contains("file system")
            || lower.contains("failed to")
        {
            SetupFailureKind::Filesystem
        } else {
            SetupFailureKind::Stage
        };
        let action = match kind {
            SetupFailureKind::Network => {
                "Portal lost its internet connection. Check it and tap Try again.".to_string()
            }
            SetupFailureKind::Storage => {
                "Your device is out of space. Free some up and tap Try again.".to_string()
            }
            SetupFailureKind::Verification => {
                "The download was damaged on the way. Tap Try again.".to_string()
            }
            SetupFailureKind::Extraction => format!(
                "{} couldn’t be unpacked. Tap Try again.",
                crate::core::config::active_distro().short_name()
            ),
            SetupFailureKind::Graphics => {
                "Portal’s graphics drivers couldn’t be set up. Tap Try again.".to_string()
            }
            SetupFailureKind::Filesystem => {
                "Portal couldn’t write its setup files. Tap Try again.".to_string()
            }
            SetupFailureKind::Stage => {
                "Portal couldn’t finish setting up. Tap Try again.".to_string()
            }
        };
        Self {
            stage: format!("{index} ({name})"),
            kind,
            diagnostic,
            user_message: action,
        }
    }

    fn from_panic(index: usize, name: &str, payload: &(dyn std::any::Any + Send)) -> Self {
        Self::from_detail(index, name, panic_text(payload))
    }
}

struct SetupSink {
    android_app: AndroidApp,
    progress: Arc<Mutex<u16>>,
    on_complete: Option<SetupCompletionCallback>,
}

#[derive(Clone)]
pub(super) struct SetupRegistration {
    // The worker owns this shared sink rather than a particular Activity. A
    // recreation can bind a fresh UI to the same running
    // operation without starting a second worker or sending JNI calls to a
    // stale Activity instance.
    sink: Arc<Mutex<SetupSink>>,
}

impl SetupRegistration {
    pub(super) fn new(
        android_app: AndroidApp,
        progress: Arc<Mutex<u16>>,
        on_complete: Option<SetupCompletionCallback>,
    ) -> Self {
        Self {
            sink: Arc::new(Mutex::new(SetupSink {
                android_app,
                progress,
                on_complete,
            })),
        }
    }

    pub(super) fn rebind_from(&self, other: &Self) {
        if Arc::ptr_eq(&self.sink, &other.sink) {
            return;
        }
        let Some((android_app, progress, on_complete)) = other.sink.lock().ok().map(|sink| {
            (
                sink.android_app.clone(),
                sink.progress.clone(),
                sink.on_complete.clone(),
            )
        }) else {
            return;
        };
        if let Ok(mut sink) = self.sink.lock() {
            sink.android_app = android_app;
            sink.progress = progress;
            sink.on_complete = on_complete;
        }
    }

    pub(super) fn android_app(&self) -> Option<AndroidApp> {
        self.sink.lock().ok().map(|sink| sink.android_app.clone())
    }

    pub(super) fn progress(&self) -> Option<Arc<Mutex<u16>>> {
        self.sink.lock().ok().map(|sink| sink.progress.clone())
    }

    pub(super) fn completion_callback(&self) -> Option<SetupCompletionCallback> {
        self.sink
            .lock()
            .ok()
            .and_then(|sink| sink.on_complete.clone())
    }
}

pub(super) struct SetupCoordinator {
    pub(super) state: InstallOperationState,
    pub(super) snapshot: ProvisioningSnapshot,
    pub(super) registration: Option<SetupRegistration>,
    /// The plan used by the running operation.  The app-private persisted
    /// record remains authoritative across process death; this copy only
    /// keeps a live worker from rereading mutable UI state.
    pub(super) install_plan: Option<InstallPlan>,
    pub(super) initial_preferences_handoff: InitialPreferencesHandoff,
    pub(super) pending_initial_preferences_failure: Option<String>,
}

/// A provisional guest is permitted only to apply a user-accepted initial
/// appearance/scale plan.  It has no Portal completion marker until the live
/// KScreen/Plasma proof validates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum InitialPreferencesHandoff {
    Idle,
    Pending(InstallPlan),
    Launched(InstallPlan),
    Proven(InstallPlan),
    Failed(String),
}

impl Default for SetupCoordinator {
    fn default() -> Self {
        Self {
            state: InstallOperationState::Idle,
            snapshot: ProvisioningSnapshot::update(
                ProvisioningPhase::Idle,
                0,
                "Portal setup is waiting to begin.",
            ),
            registration: None,
            install_plan: None,
            initial_preferences_handoff: InitialPreferencesHandoff::Idle,
            pending_initial_preferences_failure: None,
        }
    }
}

pub(super) fn setup_coordinator() -> &'static Mutex<SetupCoordinator> {
    static COORDINATOR: OnceLock<Mutex<SetupCoordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| Mutex::new(SetupCoordinator::default()))
}

/// App-private durable record for a committed first-run plan.  It lives next
/// to `runtime-B`, not inside it, because extraction/promotion is allowed to
/// replace an incomplete image but must never lose a choice already accepted
/// by the user.
fn persisted_install_plan_path() -> PathBuf {
    crate::core::config::workspace_dir().join(INSTALL_PLAN_FILE)
}

pub(super) fn load_persisted_install_plan() -> anyhow::Result<Option<PersistedInstallPlan>> {
    PersistedInstallPlan::read(&persisted_install_plan_path())
}

fn persist_install_plan_state(plan: &InstallPlan, state: InstallPlanState) -> anyhow::Result<()> {
    let path = persisted_install_plan_path();
    let existing = PersistedInstallPlan::read(&path)?;
    if let Some(existing) = existing {
        anyhow::ensure!(
            existing.plan() == plan,
            "Persisted install plan does not match the active native plan"
        );
        existing.with_state(state).write_atomic(&path)
    } else {
        anyhow::ensure!(
            state == InstallPlanState::InProgress,
            "Cannot create a failed or completed plan without its accepted record"
        );
        PersistedInstallPlan::new(state, plan.clone())?.write_atomic(&path)
    }
}

fn persist_system_appearance(
    plan: &InstallPlan,
    appearance: AppliedAppearance,
) -> anyhow::Result<AppliedAppearance> {
    let path = persisted_install_plan_path();
    let existing = PersistedInstallPlan::read(&path)?
        .context("Accepted install plan disappeared before appearance application")?;
    anyhow::ensure!(
        existing.plan() == plan,
        "Persisted install plan changed before appearance application"
    );
    if let Some(resolved) = existing.resolved_appearance() {
        return Ok(resolved);
    }
    let resolved = existing.with_resolved_appearance(appearance)?;
    resolved.write_atomic(&path)?;
    Ok(appearance)
}

fn current_android_appearance(android_app: &AndroidApp) -> anyhow::Result<AppliedAppearance> {
    run_in_jvm(
        |env, app| -> anyhow::Result<AppliedAppearance> {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            let resources = env
                .call_method(
                    &activity,
                    "getResources",
                    "()Landroid/content/res/Resources;",
                    &[],
                )?
                .l()?;
            let configuration = env
                .call_method(
                    &resources,
                    "getConfiguration",
                    "()Landroid/content/res/Configuration;",
                    &[],
                )?
                .l()?;
            let ui_mode = env.get_field(&configuration, "uiMode", "I")?.i()?;
            match ui_mode & 0x30 {
                0x20 => Ok(AppliedAppearance::Dark),
                0x10 => Ok(AppliedAppearance::Light),
                value => anyhow::bail!(
                    "Android uiMode did not resolve a System appearance (night mask {value:#x})"
                ),
            }
        },
        android_app.clone(),
    )
}

pub(super) fn resolve_initial_appearance(
    android_app: &AndroidApp,
    plan: &InstallPlan,
) -> anyhow::Result<AppliedAppearance> {
    let record = load_persisted_install_plan()?
        .context("Accepted install plan disappeared before appearance application")?;
    anyhow::ensure!(
        record.plan() == plan,
        "Persisted install plan changed before appearance application"
    );
    if let Some(resolved) = record.resolved_appearance() {
        return Ok(resolved);
    }
    anyhow::ensure!(
        plan.appearance() == AppearanceChoice::System,
        "Explicit appearance plan is missing its committed resolution"
    );
    let current = current_android_appearance(android_app)?;
    persist_system_appearance(plan, current)
}

/// Validate a new JNI proposal or recover the single durable accepted plan.
/// The `InProgress` write is deliberately complete before the caller changes
/// the process coordinator or spawns a provisioning thread.
fn persist_plan_before_start(
    proposed: Option<InstallPlan>,
    retrying: bool,
) -> anyhow::Result<InstallPlan> {
    let path = persisted_install_plan_path();
    match PersistedInstallPlan::read(&path)? {
        Some(existing) => {
            if let Some(proposed) = proposed {
                anyhow::ensure!(
                    existing.plan() == &proposed,
                    "A different first-run plan was already accepted; retry must use that plan"
                );
            }
            anyhow::ensure!(
                existing.state() != InstallPlanState::Complete,
                "The persisted install plan is already complete"
            );
            anyhow::ensure!(
                retrying || existing.state() != InstallPlanState::Failed,
                "A failed install plan must use the explicit retry action"
            );
            let plan = existing.plan().clone();
            existing
                .with_state(InstallPlanState::InProgress)
                .write_atomic(&path)?;
            Ok(plan)
        }
        None => {
            let plan = proposed.context(
                "No first-run plan is persisted; Portal cannot infer setup choices from UI defaults",
            )?;
            let root = &rootfs();
            anyhow::ensure!(
                is_truly_fresh_runtime(root),
                "A first-run plan cannot replace or resume an existing or partial runtime without its accepted plan; export diagnostics or recover the accepted plan"
            );
            plan.validate()?;
            PersistedInstallPlan::new(InstallPlanState::InProgress, plan.clone())?
                .write_atomic(&path)?;
            Ok(plan)
        }
    }
}

fn mark_active_plan_failed() {
    if crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()) {
        // The installation marker is the authoritative commit point. A late
        // bookkeeping/setup error must not downgrade a committed runtime or
        // move its immutable plan back to retryable Failed state.
        log::warn!(
            "Not marking the accepted plan failed because the installation marker is bootable"
        );
        return;
    }
    let plan = setup_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| coordinator.install_plan.clone());
    let Some(plan) = plan else { return };
    if let Err(error) = persist_install_plan_state(&plan, InstallPlanState::Failed) {
        // The worker already reports its real setup failure.  Do not mask it
        // with a secondary record-write error, but keep enough native detail
        // to diagnose why a later process may conservatively resume it.
        log::error!("Could not persist failed install-plan state: {error:#}");
    }
}

fn mark_active_plan_complete() {
    let plan = setup_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| coordinator.install_plan.clone());
    let Some(plan) = plan else { return };
    if let Err(error) = persist_install_plan_state(&plan, InstallPlanState::Complete) {
        // The Portal completion marker is already the durable installation
        // commit point.  Keep this record for audit/restart behavior when we
        // can, but never downgrade a validated completed installation.
        log::warn!("Could not persist completed install-plan state: {error:#}");
    }
}

fn setup_debian_runtime(options: &SetupOptions) -> StageOutput {
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    if crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()) {
        return None;
    }
    let report = options.progress.clone();
    let base = crate::core::config::workspace_dir();
    Some(thread::spawn(move || {
        // An offline image staged in app-private storage uses the same pinned
        // size, digest and image validation as a downloaded archive. Leave the
        // source intact so additional workspaces can reuse it.
        let offline = Path::new(APP_FILES_ROOT)
            .join("runtime-images")
            .join(format!("portal-{}.tar.zst", artifact.version));
        let archive = base.join("portal-runtime.tar.xz");
        if !archive.exists() && offline.is_file() && artifact.verify(&offline).is_ok() {
            fs::create_dir_all(&base)?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&archive)?;
            std::io::copy(&mut fs::File::open(offline)?, &mut output)?;
            output.sync_all()?;
        }
        artifact.provision_with_progress(&base, |snapshot| {
            diagnostics::host_event("runtime-provisioning", &snapshot.message);
            report(snapshot);
        })
    }))
}

pub(super) fn validate_optional_app_apt_setup(fs_root: &Path) -> anyhow::Result<()> {
    let apt_sandbox = fs::read_to_string(fs_root.join("etc/apt/apt.conf.d/01no-sandbox"))
        .context("Portal's apt sandbox policy is missing")?;
    anyhow::ensure!(
        apt_sandbox.contains("APT::Sandbox::User \"root\";"),
        "Portal's apt sandbox policy is invalid"
    );
    let policy_rc_d = fs_root.join("usr/sbin/policy-rc.d");
    let metadata =
        fs::metadata(&policy_rc_d).context("Portal's service-start policy is missing")?;
    #[cfg(unix)]
    anyhow::ensure!(
        metadata.permissions().mode() & 0o111 != 0,
        "Portal's service-start policy is not executable"
    );
    anyhow::ensure!(
        fs_root.join(DPKG_INFO_MIGRATION_MARKER).is_file(),
        "Debian multiarch package metadata is not ready for apt"
    );
    let architectures = fs::read_to_string(fs_root.join("var/lib/dpkg/arch"))
        .context("Debian dpkg architecture metadata is missing")?;
    anyhow::ensure!(
        architectures.lines().any(|line| line.trim() == "arm64"),
        "Debian dpkg arm64 architecture is not configured"
    );
    anyhow::ensure!(
        fs_root.join("etc/apt/sources.list").is_file(),
        "Debian apt sources are not configured"
    );
    Ok(())
}

/// Install only the fixed native allowlist selected in the durable plan.
/// Debian apt/dpkg preparation has already run in `plasma-wayland`; retry
/// checks package state and installs only missing selections. An app that
/// still cannot be installed is handed to the app manager; setup goes on.
fn setup_optional_apps(options: &SetupOptions) -> StageOutput {
    if !options.install_optional_apps {
        return None;
    }
    let distro = crate::core::config::active_distro();
    if !distro.supports_apt_updates() {
        let workspace = crate::core::config::workspace_dir();
        let aur_marker = workspace.join(crate::core::workspaces::ARCH_AUR_SETUP_FILE);
        use super::optional_apps::ArchDesktopShell;
        let want_aur = aur_marker.is_file();
        let shell = ArchDesktopShell::ALL
            .into_iter()
            .rev()
            .find(|s| {
                s.setup_marker()
                    .is_some_and(|m| workspace.join(m).is_file())
            })
            .or_else(|| {
                fs::read_to_string(rootfs().join("var/lib/localdesktop/desktop-shell"))
                    .ok()
                    .and_then(|s| ArchDesktopShell::from_id(&s))
            })
            .unwrap_or(ArchDesktopShell::Plasma);
        let apps_path = workspace.join(crate::core::workspaces::ARCH_APPS_SETUP_FILE);
        let apps = fs::read_to_string(&apps_path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if distro == crate::core::distro::GuestDistro::ArchArm {
            sync_arch_shell_setup_scripts(&rootfs());
            // NextKde's installer runs sudo, and extraction strips its setuid bit.
            sync_sudo_access(&rootfs());
            let (from, to) = stage_span("optional-apps", options);
            let report = options.progress.clone();
            let reached = Arc::new(std::sync::atomic::AtomicU16::new(from));
            let extras_report: super::optional_apps::SetupAppsProgress =
                Arc::new(move |done, message| {
                    let progress = from + (f32::from(to - from) * done.clamp(0.0, 1.0)) as u16;
                    let progress = reached
                        .fetch_max(progress, std::sync::atomic::Ordering::Relaxed)
                        .max(progress);
                    report(ProvisioningSnapshot::update(
                        ProvisioningPhase::Configuring,
                        progress,
                        message,
                    ));
                });
            return Some(thread::spawn(move || -> anyhow::Result<()> {
                let install = |aur, shell, apps| {
                    super::optional_apps::install_arch_modules(
                        aur,
                        Some(shell),
                        apps,
                        extras_report.clone(),
                    )
                };
                let first = install(want_aur, shell, apps);
                let Err(error) = first else {
                    return Ok(());
                };
                log::warn!("Arch extras setup failed, trying once more: {error:#}");
                thread::sleep(Duration::from_secs(3));
                let Err(error) = install(want_aur, shell, apps) else {
                    return Ok(());
                };
                // Something upstream broke must not leave a system that can
                // never start: try without the extras, then another shell with
                // them, then that shell alone. Without a network this fails
                // too, and the request stays for the next try.
                let extras = want_aur || apps != 0;
                let fallback = super::optional_apps::fallback_arch_shell(shell);
                let attempts = [
                    extras.then_some((false, shell, 0)),
                    fallback.map(|used| (want_aur, used, apps)),
                    fallback.filter(|_| extras).map(|used| (false, used, 0)),
                ];
                for (aur, used, apps) in attempts.into_iter().flatten() {
                    log::error!(
                        "Arch setup continues with {}, aur={aur} apps={apps:#x}",
                        used.id()
                    );
                    if used != shell {
                        extras_report(
                            0.0,
                            format!(
                                "{} couldn't be installed. Setting up {} instead",
                                shell.display_name(),
                                used.display_name()
                            ),
                        );
                    }
                    if let Err(error) = install(aur, used, apps) {
                        log::error!("{} failed too: {error:#}", used.id());
                        continue;
                    }
                    crate::android::diagnostics::host_event(
                        "arch-setup-fallback",
                        &format!("wanted={} used={} {error:#}", shell.id(), used.id()),
                    );
                    if used != shell {
                        super::optional_apps::note_arch_shell_fallback(shell, used);
                        // An interrupted setup must resume with what is installed.
                        if let Some(marker) = used.setup_marker() {
                            fs::write(workspace.join(marker), "1\n")?;
                        }
                        if let Some(marker) = shell.setup_marker() {
                            let _ = fs::remove_file(workspace.join(marker));
                        }
                    }
                    return Ok(());
                }
                Err(error)
            }));
        }
    }
    let plan = options.install_plan.as_ref()?;
    let selected_apps = plan.selected_apps();
    if selected_apps.is_empty() {
        return if distro.supports_apt_updates() {
            provision_ibus_stage()
        } else {
            None
        };
    }
    let fs_root = &rootfs();
    let installed = if distro.supports_apt_updates() {
        if let Err(error) = validate_optional_app_apt_setup(fs_root) {
            let detail = format!("{error:#}");
            return Some(thread::spawn(move || Err(anyhow::anyhow!(detail))));
        }
        match installed_dpkg_packages(fs_root) {
            Ok(installed) => installed,
            Err(error) => {
                let detail = format!("{error:#}");
                return Some(thread::spawn(move || Err(anyhow::anyhow!(detail))));
            }
        }
    } else {
        crate::core::optional_apps::installed_pacman_packages(&fs_root.join("var/lib/pacman/local"))
    };
    let missing = selected_apps
        .iter()
        .copied()
        .filter(|app| {
            crate::core::optional_apps::install_command_for(*app, distro).is_some()
                && (!app
                    .required_packages_for(distro)
                    .iter()
                    .all(|package| installed.contains(*package))
                    || (*app == OptionalApp::Steam
                        && !fs_root
                            .join(crate::core::optional_apps::STEAM_MARKER_REL)
                            .is_file()))
        })
        .collect::<Vec<_>>();
    if missing.is_empty() {
        // An app an earlier attempt deferred has been installed since.
        clear_deferred_optional_apps();
    }
    if missing.is_empty() {
        return if distro.supports_apt_updates() {
            provision_ibus_stage()
        } else {
            None
        };
    }
    // The stage owns its slice of the bar; each app moves through it.
    let (from, to) = stage_span("optional-apps", options);
    let report = options.progress.clone();
    // A second attempt starts its count over; the bar holds where it was.
    let reached = Arc::new(std::sync::atomic::AtomicU16::new(from));
    let apps_report: super::optional_apps::SetupAppsProgress = Arc::new(move |done, message| {
        let progress = from + (f32::from(to - from) * done.clamp(0.0, 1.0)) as u16;
        let progress = reached
            .fetch_max(progress, std::sync::atomic::Ordering::Relaxed)
            .max(progress);
        report(ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            progress,
            message,
        ));
    });
    Some(thread::spawn(move || -> anyhow::Result<()> {
        // Every package token comes from fixed allowlist commands in
        // core::optional_apps; the UI only chooses which apps are included.
        let mut installed = super::optional_apps::install_for_setup(&missing, apps_report.clone());
        if let Err(error) = &installed {
            log::warn!("Optional app installation failed, trying once more: {error:#}");
            thread::sleep(Duration::from_secs(3));
            installed = super::optional_apps::install_for_setup(&missing, apps_report);
        }
        match installed {
            Ok(()) => {
                clear_deferred_optional_apps();
                super::optional_apps::refresh_app_launchers();
            }
            // An extra app must never stand between the user and the
            // desktop: the app manager installs it once Plasma is up.
            Err(error) => {
                log::warn!("Deferring optional apps to the app manager: {error:#}");
                diagnostics::host_event("optional-apps-deferred", &format!("{error:#}"));
                defer_optional_apps(&missing)?;
            }
        }
        provision_ibus_packages(&rootfs());
        // Before the first desktop, so its tray shows the battery at once.
        ensure_battery_widget(&rootfs(), &|| true);
        Ok(())
    }))
}

/// The optional-apps stage with no app to install: only the IBus check
/// and the battery widget.
fn provision_ibus_stage() -> StageOutput {
    let root = rootfs();
    Some(thread::spawn(move || {
        provision_ibus_packages(&root);
        ensure_battery_widget(&root, &|| true);
        Ok(())
    }))
}

/// Optional apps setup could not install; queued for the app manager.
const DEFERRED_OPTIONAL_APPS: &str = crate::core::workspaces::DEFERRED_OPTIONAL_APPS_FILE;

fn defer_optional_apps(apps: &[OptionalApp]) -> anyhow::Result<()> {
    let ids = apps
        .iter()
        .map(|app| app.id())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS),
        ids,
    )
    .context("could not record the optional apps left for later")
}

fn clear_deferred_optional_apps() {
    let _ = fs::remove_file(crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS));
}

/// IDs the latest optional-apps run left for the app manager.
pub(super) fn deferred_optional_app_ids() -> Vec<String> {
    fs::read_to_string(crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS))
        .map(|ids| {
            ids.lines()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Hand apps setup deferred to the app manager. Runs once the runtime is
/// bootable, after first setup or on the next start if the process died.
fn queue_deferred_optional_apps() {
    let path = crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS);
    let Ok(ids) = fs::read_to_string(&path) else {
        return;
    };
    let mut all_queued = true;
    for id in ids.lines().map(str::trim).filter(|id| !id.is_empty()) {
        if !super::optional_apps::request(id, true) {
            log::warn!("Could not queue deferred optional app {id}; a later start retries");
            all_queued = false;
        }
    }
    if all_queued {
        let _ = fs::remove_file(&path);
    }
}

/// Establish renderer selection before Mesa and Plasma stages inspect it.
/// This is a small durable config transaction, not a renderer probe: fresh
/// and image-only installs get Anland, while a completed legacy/older v1
/// Portal marker gets an explicit QPainter compatibility value. A write
/// failure is a retryable setup error and therefore cannot be hidden by the
/// final marker.
fn setup_renderer_mode(_options: &SetupOptions) -> StageOutput {
    match crate::android::anland::ensure_renderer_mode() {
        Ok(_) => None,
        Err(error) => Some(thread::spawn(move || -> anyhow::Result<()> { Err(error) })),
    }
}

fn simulate_linux_sysdata_stage(options: &SetupOptions) -> StageOutput {
    let fs_root = rootfs();
    let report = options.progress.clone();
    let (at, _) = stage_span("linux-sysdata", options);

    if !fs_root.join("proc/.version").exists() {
        return Some(thread::spawn(move || {
            report(ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                at,
                "Preparing Linux system data…",
            ));

            // Create necessary directories - don't fail if they already exist
            fs::create_dir_all(fs_root.join("proc"))?;
            fs::create_dir_all(fs_root.join("sys"))?;
            fs::create_dir_all(fs_root.join("sys/.empty"))?;

            // Set permissions on the guest directories. A failure is a real
            // setup failure, not something the installer may silently ignore.
            #[cfg(unix)]
            {
                fs::set_permissions(fs_root.join("proc"), fs::Permissions::from_mode(0o700))?;
                fs::set_permissions(fs_root.join("sys"), fs::Permissions::from_mode(0o700))?;
                fs::set_permissions(
                    fs_root.join("sys/.empty"),
                    fs::Permissions::from_mode(0o700),
                )?;
            }

            // Create fake proc files
            let proc_files = [
                ("proc/.version", "Linux version 6.1.0-portal\n"),
                ("proc/.sysctl_entry_cap_last_cap", "40\n"),
                ("proc/.sysctl_inotify_max_user_watches", "4096\n"),
            ];

            for (path, content) in proc_files {
                fs::write(fs_root.join(path), content)?;
            }
            Ok(())
        }));
    }
    None
}

fn setup_machine_id(_: &SetupOptions) -> StageOutput {
    let fs_root = &rootfs();
    let machine_id = fs_root.join("etc/machine-id");

    let existing = fs::read_to_string(&machine_id).unwrap_or_default();
    if !is_valid_machine_id(&existing) {
        if let Some(parent) = machine_id.parent() {
            fs::create_dir_all(parent).expect("Failed to create /etc for machine-id");
        }

        // The file is left read-only (0444) after a successful seed. chmod
        // before rewriting so a repair after a crashed first install does not
        // fail with EACCES and panic every subsequent setup.
        let _ = fs::set_permissions(&machine_id, fs::Permissions::from_mode(0o644));
        fs::write(&machine_id, format!("{}\n", generate_machine_id()))
            .expect("Failed to write machine-id");
        let _ = fs::set_permissions(&machine_id, fs::Permissions::from_mode(0o444));
        log::info!("Seeded guest /etc/machine-id");
    }

    let dbus_dir = fs_root.join("var/lib/dbus");
    fs::create_dir_all(&dbus_dir).expect("Failed to create /var/lib/dbus");
    let dbus_machine_id = dbus_dir.join("machine-id");
    match fs::symlink_metadata(&dbus_machine_id) {
        // A regular file or dangling symlink from a crashed install would
        // otherwise pin divergent IDs forever. Replace anything that is not a
        // symlink to /etc/machine-id.
        Ok(meta) => {
            let needs_repair = if meta.file_type().is_symlink() {
                fs::read_link(&dbus_machine_id).ok().as_deref()
                    != Some(Path::new("/etc/machine-id"))
            } else {
                true
            };
            if needs_repair {
                let _ = fs::remove_file(&dbus_machine_id);
                symlink("/etc/machine-id", &dbus_machine_id)
                    .expect("Failed to symlink /var/lib/dbus/machine-id");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            symlink("/etc/machine-id", &dbus_machine_id)
                .expect("Failed to symlink /var/lib/dbus/machine-id");
        }
        Err(err) => panic!("Failed to inspect /var/lib/dbus/machine-id: {}", err),
    }

    None
}

fn is_valid_machine_id(value: &str) -> bool {
    let value = value.trim();
    value.len() == 32
        && value.chars().all(|c| c.is_ascii_hexdigit())
        && value.chars().any(|c| c != '0')
}

fn generate_machine_id() -> String {
    if let Ok(uuid) = fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let id = uuid.trim().replace('-', "").to_ascii_lowercase();
        if is_valid_machine_id(&id) {
            return id;
        }
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{:016x}{:016x}", nanos as u64, process::id() as u64)
}

pub(super) fn validate_firefox_anland_config(fs_root: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        browser::firefox_installed(fs_root),
        "Firefox is not installed in the Portal runtime"
    );

    let mut checked = 0usize;
    for dir in browser::firefox_install_dirs(fs_root) {
        if !dir.is_dir() {
            continue;
        }
        checked += 1;
        let autoconfig = fs::read_to_string(dir.join("defaults/pref/autoconfig.js"))
            .map_err(|error| anyhow::anyhow!("Firefox autoconfig is unreadable: {error}"))?;
        anyhow::ensure!(
            autoconfig.contains("pref(\"general.config.filename\", \"localdesktop.cfg\");"),
            "Firefox Portal autoconfig is incomplete"
        );
        let config = fs::read_to_string(dir.join("localdesktop.cfg"))
            .map_err(|error| anyhow::anyhow!("Firefox Portal config is unreadable: {error}"))?;
        for required in [
            "defaultPref(\"gfx.webrender.all\", true);",
            "defaultPref(\"layers.acceleration.force-enabled\", true);",
        ] {
            anyhow::ensure!(
                config.contains(required),
                "Firefox Portal GPU preference is missing: {required}"
            );
        }
    }
    anyhow::ensure!(checked > 0, "Firefox configuration directory is missing");
    Ok(())
}

fn setup_firefox_config(_: &SetupOptions) -> StageOutput {
    let active_runtime = crate::android::runtime::guest::GuestRuntime::active();
    browser::sync_firefox_config(active_runtime.rootfs_path());
    None
}

fn setup_fake_bwrap(_: &SetupOptions) -> StageOutput {
    sync_bwrap_shim(&rootfs());
    None
}

/// The system bus and what it starts (polkit, PackageKit, Flatpak's
/// helper), run by the desktop session's engine before the user's session
/// (see `ProcessSpec::system_services`).
fn setup_system_services(_: &SetupOptions) -> StageOutput {
    sync_system_services(&rootfs());
    None
}

fn setup_chromium_no_sandbox(_: &SetupOptions) -> StageOutput {
    let fs_root = &rootfs();

    // Chromium's sandbox needs user and PID namespaces, which the kernel lacks;
    // both guest engines emulate them, so it only runs without one where
    // /proc/self/ns/user is missing.  Electron also initializes Node against
    // inherited descriptors that PRoot cannot faithfully expose, and Xwayland
    // authentication is not a reliable boundary for guest-launched clients.
    // Keep an opt-in helper for Chromium/Electron desktop entries. Never run it
    // from session startup or apt: those hooks recreated user-removed entries.
    // Only its `--refresh` mode, which cannot create one, runs on its own
    // (see `refresh_chromium_entries`).
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-no-sandbox-entries"),
        CHROMIUM_ENTRIES_HELPER,
    );

    // Same check for terminal launches, following the /usr/local/bin PATH-priority pattern.
    write_executable(
        &fs_root.join("usr/local/bin/chromium"),
        r#"#!/bin/sh
[ -x /usr/bin/chromium ] || { echo "chromium is not installed" >&2; exit 127; }
[ -L /proc/self/ns/user ] || set -- --no-sandbox "$@"
exec /usr/bin/chromium "$@"
"#,
    );

    None
}

/// Downloads the desktop can start without (everyday tools, Mozilla's
/// Firefox, optional apps first setup deferred) run here, behind the running
/// desktop instead of in front of it. Each keeps its own marker, so an
/// offline launch simply leaves it for the next one.
///
/// The launch guard joins this worker before releasing the active workspace.
/// Never cancel inside a package transaction. The switch and update gates
/// reject new shutdowns while the package mutex is held.
pub(super) fn spawn_background_installs(cancel: Arc<Signal>) -> JoinHandle<()> {
    use crate::core::workspaces::{MaintenanceOwner, Registry};
    let files = Path::new(APP_FILES_ROOT);
    let owner = MaintenanceOwner::capture(files, Registry::load(files).active());
    thread::spawn(move || {
        let root = owner.root.clone();
        let started = std::time::Instant::now();
        let current = || {
            !crate::android::workspace_switch::in_progress()
                && !super::system_updates::update_in_progress()
                && Registry::read(files).is_ok_and(|registry| {
                    owner.ready(
                        registry.active(),
                        &rootfs(),
                        started.elapsed(),
                        cancel.is_raised(),
                    )
                })
        };
        let delay = MaintenanceOwner::DELAY;
        while started.elapsed() < delay {
            if cancel.is_raised() {
                return;
            }
            signal::wait(
                &[&cancel],
                &[],
                Some(delay.saturating_sub(started.elapsed())),
            );
        }
        if !current() {
            return;
        }
        if owner.workspace.distro.supports_apt_updates() {
            let _apt = loop {
                if !current() {
                    return;
                }
                if let Some(lock) = super::system_updates::try_package_lock() {
                    break lock;
                }
                thread::park_timeout(Duration::from_millis(250));
            };
            type Step = fn(&Path, &dyn Fn() -> bool);
            let steps: &[Step] = &[
                |root, _| finish_interrupted_package_work(root),
                repair_package_dependencies,
                |root, _| provision_ibus_packages(root),
                ensure_app_compatibility,
                ensure_desktop_extras,
                ensure_battery_widget,
            ];
            for step in steps {
                if !current() {
                    return;
                }
                step(&root, &current);
            }
            if current() && sync_firefox_esr_diversion(&root) && current() {
                install_mozilla_firefox(&root, &current);
            }
        }
        if current() {
            refresh_chromium_entries(&root);
        }
        if current() {
            queue_deferred_optional_apps();
        }
    })
}

fn setup_desktop_login(_: &SetupOptions) -> StageOutput {
    Some(thread::spawn(|| {
        prepare_desktop_login(false, Arc::new(Signal::new()))
    }))
}

fn setup_mesa_layer(options: &SetupOptions) -> StageOutput {
    // QPainter sessions and distros with native KGSL Mesa skip the host layer.
    if !crate::android::anland::is_anland_requested()
        || !crate::core::config::active_distro().uses_host_mesa_layer()
    {
        return None;
    }
    if super::mesa_layer::is_provisioned() {
        return None;
    }
    // Heavy work belongs in the spawned thread so the setup UI stays live
    // during the ~11 MB download/verify/extract/promote. The stage
    // completes (success or clearly reported failure) before Plasma setup
    // runs, so KWin can never launch while provisioning is unfinished.
    let report = options.progress.clone();
    let (at, _) = stage_span("mesa-kgsl-layer", options);
    Some(thread::spawn(move || {
        super::mesa_layer::provision_with_progress(|message| {
            diagnostics::host_event("mesa-provisioning", &message);
            // Mesa keeps detailed failure text in native diagnostics. Do not
            // let its low-level error string briefly become installer copy.
            let display_message = if message.starts_with("Mesa layer unavailable:") {
                "Preparing Portal graphics…".to_string()
            } else {
                message
            };
            report(ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                at,
                display_message,
            ));
        })
    }))
}

/// Portal's KGSL Mesa for Flatpak apps (the GL.portal extension, every
/// supported runtime branch), installed before the desktop first starts so
/// a Flatpak app the user installs later gets GPU GL from its first launch
/// instead of the runtime's CPU-bound llvmpipe. Never fails setup: each
/// session start repeats the install while it is incomplete (offline setup).
fn setup_flatpak_gl(_: &SetupOptions) -> StageOutput {
    if !crate::android::anland::is_anland_requested() {
        return None;
    }
    Some(thread::spawn(|| {
        // First setup reaches here before the session files (DNS among
        // them) are synced.
        sync_guest_network_config(&rootfs());
        let mut install = ProcessSpec::new("/usr/local/sbin/portal-system-services flatpak-gl");
        // The driver names the Flatpak build that belongs to it.
        if crate::core::config::active_distro().uses_host_mesa_layer() {
            install
                .extra_binds
                .extend(super::mesa_layer::release_bind());
        }
        let output = GuestRuntime::active().execute(install, None, None);
        if !output.status.success() {
            log::warn!(
                "Flatpak GL extension install failed; the next session start retries: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(())
    }))
}

/// The hardware video decode driver (VA layer). Never fails setup: launch
/// retries a failed download in the background.
fn setup_va_layer(_: &SetupOptions) -> StageOutput {
    Some(thread::spawn(|| {
        crate::android::backend::video_decode::install_for_setup();
        Ok(())
    }))
}

pub(super) fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else {
        "unknown panic".to_string()
    }
}

/// Publish one native provisioning state to both the process coordinator and
/// the Compose installer. The native
/// coordinator owns this state; a screen disappearing cannot stop the worker.
pub(super) fn publish_snapshot(registration: &SetupRegistration, snapshot: ProvisioningSnapshot) {
    if let Some(progress) = registration.progress() {
        if let Ok(mut progress) = progress.lock() {
            *progress = snapshot.progress;
        }
    }
    if let Ok(mut coordinator) = setup_coordinator().lock() {
        coordinator.snapshot = snapshot.clone();
    }
    if let Some(android_app) = registration.android_app() {
        crate::android::utils::compose_overlay::publish_install_state(&android_app, &snapshot);
    }
}

fn publish_failure(registration: &SetupRegistration, failure: &SetupFailure) {
    log::error!(
        "Portal setup stage {} failed ({:?}): {}",
        failure.stage,
        failure.kind,
        failure.diagnostic
    );
    let progress = registration
        .progress()
        .and_then(|progress| progress.lock().ok().map(|progress| *progress))
        .unwrap_or(0);
    let mut snapshot = ProvisioningSnapshot::failed(failure.user_message.clone());
    snapshot.progress = progress;
    let provisional_handoff_failed = if let Ok(mut coordinator) = setup_coordinator().lock() {
        let provisional = matches!(
            &coordinator.initial_preferences_handoff,
            InitialPreferencesHandoff::Pending(_)
                | InitialPreferencesHandoff::Launched(_)
                | InitialPreferencesHandoff::Proven(_)
        );
        if provisional {
            coordinator.initial_preferences_handoff =
                InitialPreferencesHandoff::Failed(failure.user_message.clone());
            coordinator.pending_initial_preferences_failure = Some(failure.user_message.clone());
        }
        coordinator.state = InstallOperationState::Failed;
        coordinator.snapshot = snapshot.clone();
        provisional
    } else {
        false
    };
    mark_active_plan_failed();
    if provisional_handoff_failed {
        crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
        crate::android::utils::webview_handoff::wake_event_loop();
    }
    if let Some(current) = registration.progress() {
        if let Ok(mut current) = current.lock() {
            *current = progress;
        }
    }
    if let Some(android_app) = registration.android_app() {
        crate::android::utils::compose_overlay::publish_install_state(&android_app, &snapshot);
    }
}

pub(super) fn publish_repair_failure(
    registration: &SetupRegistration,
    diagnostic: impl Into<String>,
) {
    PREPARED_ANLAND_LAUNCH.store(false, Ordering::Release);
    let diagnostic = diagnostic.into();
    log::error!("Anland graphics repair failed: {diagnostic}");
    diagnostics::host_event("anland-repair-failed", &diagnostic);
    if let Ok(mut coordinator) = anland_repair_coordinator().lock() {
        coordinator.state = AnlandRepairState::Failed;
        coordinator.result = Some(AnlandRepairResult::Failed(
            ANLAND_REPAIR_ERROR_MESSAGE.to_string(),
        ));
    }
    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::failed(ANLAND_REPAIR_ERROR_MESSAGE),
    );
    crate::android::utils::webview_handoff::wake_event_loop();
}

/// Invoke a stage behind a panic boundary. Remaining legacy helper functions
/// use `expect` for invariant-like guest writes; this boundary converts any
/// environmental failure into a retryable structured error and keeps panic
/// diagnostics native-only.
fn invoke_stage(
    index: usize,
    name: &'static str,
    stage: &SetupStage,
    options: &SetupOptions,
) -> Result<StageOutput, SetupFailure> {
    diagnostics::setup_stage(index, name, "start");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stage(options)));
    match result {
        Ok(output) => Ok(output),
        Err(payload) => {
            diagnostics::setup_stage(index, name, "failed");
            Err(SetupFailure::from_panic(index, name, payload.as_ref()))
        }
    }
}

fn complete_stage(index: usize, name: &'static str) {
    diagnostics::setup_stage(index, name, "complete");
}

fn stage_progress(done: usize, total: usize) -> u16 {
    // Debian image work occupies 0..70; setup stages occupy 70..99. The
    // final marker write owns 100, so no stage can visually finish early.
    70 + ((done * 29) / total.max(1)).min(28) as u16
}

/// Share of the 70..99 band a stage gets. Every stage takes about the same
/// few seconds except optional apps, which can take minutes: each selected
/// app gets room to move the bar instead of all of them sharing one notch.
fn stage_weight(name: &str, options: &SetupOptions) -> usize {
    // Alternate Arch desktops include a full system upgrade and a second
    // payload or build. Their packages aren't in the optional app catalog.
    if name == "optional-apps" && crate::core::config::active_distro().supports_pacman_updates() {
        let workspace = crate::core::config::workspace_dir();
        if super::optional_apps::ArchDesktopShell::ALL
            .iter()
            .filter_map(|shell| shell.setup_marker())
            .any(|marker| workspace.join(marker).is_file())
        {
            return 36;
        }
    }
    match (
        name,
        options.install_optional_apps,
        options.install_plan.as_ref(),
    ) {
        ("optional-apps", true, Some(plan)) => 1 + 2 * plan.selected_apps().len(),
        ("mozilla-firefox", _, _) => 2,
        ("flatpak-gl", _, _) => 2,
        ("omarchy-gpu", _, _) => 2,
        _ => 1,
    }
}

/// The progress a stage starts and ends at.
fn stage_span(name: &str, options: &SetupOptions) -> (u16, u16) {
    let weights = stages()
        .iter()
        .map(|(stage, _)| (*stage, stage_weight(stage, options)))
        .collect::<Vec<_>>();
    let total = weights.iter().map(|(_, weight)| weight).sum::<usize>();
    let before = weights
        .iter()
        .take_while(|(stage, _)| *stage != name)
        .map(|(_, weight)| weight)
        .sum::<usize>();
    let own = stage_weight(name, options);
    (
        stage_progress(before, total),
        stage_progress(before + own, total),
    )
}

fn join_stage(
    index: usize,
    name: &'static str,
    handle: JoinHandle<anyhow::Result<()>>,
) -> Result<(), SetupFailure> {
    match handle.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(SetupFailure::from_detail(index, name, format!("{error:#}"))),
        Err(payload) => Err(SetupFailure::from_panic(index, name, payload.as_ref())),
    }
}

fn stages() -> Vec<NamedSetupStage> {
    let distro = crate::core::config::active_distro();
    let mut list: Vec<NamedSetupStage> = vec![
        ("debian-runtime", Box::new(setup_debian_runtime)),
        ("renderer-mode", Box::new(setup_renderer_mode)),
        ("linux-sysdata", Box::new(simulate_linux_sysdata_stage)),
        ("machine-id", Box::new(setup_machine_id)),
        ("firefox-config", Box::new(setup_firefox_config)),
        ("bwrap-shim", Box::new(setup_fake_bwrap)),
        ("system-services", Box::new(setup_system_services)),
        ("chromium-no-sandbox", Box::new(setup_chromium_no_sandbox)),
        ("mesa-kgsl-layer", Box::new(setup_mesa_layer)),
        ("flatpak-gl", Box::new(setup_flatpak_gl)),
        ("va-layer", Box::new(setup_va_layer)),
        ("plasma-wayland", Box::new(setup_plasma_wayland)),
        ("desktop-login", Box::new(setup_desktop_login)),
        ("mozilla-firefox", Box::new(setup_mozilla_firefox)),
        ("optional-apps", Box::new(setup_optional_apps)),
    ];
    if !distro.uses_host_mesa_layer() {
        list.retain(|(name, _)| *name != "mesa-kgsl-layer");
    }
    if !distro.uses_host_va_layer() {
        list.retain(|(name, _)| *name != "va-layer");
    }
    if !distro.supports_apt_updates() {
        list.retain(|(name, _)| *name != "mozilla-firefox");
    }
    if distro == crate::core::distro::GuestDistro::ArchArm {
        // The base has no compositor. Resolve the selected packages before
        // session validation or any stage that configures desktop programs.
        list.retain(|(name, _)| *name != "optional-apps");
        let index = list
            .iter()
            .position(|(name, _)| *name == "firefox-config")
            .unwrap();
        list.insert(index, ("arch-keyring", Box::new(setup_arch_keyring)));
        list.insert(index + 1, ("optional-apps", Box::new(setup_optional_apps)));
    }
    if distro == crate::core::distro::GuestDistro::Omarchy {
        // Omarchy's image is installed the way its ISO installs a laptop;
        // its apps come from Omarchy's own installers, not Portal's catalog.
        list.retain(|(name, _)| *name != "optional-apps");
        for (name, stage) in list.iter_mut() {
            if *name == "plasma-wayland" {
                *name = "omarchy-session";
                *stage = Box::new(setup_omarchy_session);
            }
        }
        let login = list
            .iter()
            .position(|(name, _)| *name == "desktop-login")
            .map_or(list.len(), |index| index + 1);
        list.insert(login, ("omarchy-gpu", Box::new(setup_omarchy_gpu)));
        list.insert(login, ("omarchy-keyring", Box::new(setup_omarchy_keyring)));
    }
    list
}

/// Portal's session files for an Omarchy root (see `sync_omarchy_session_files`).
fn setup_omarchy_session(_: &SetupOptions) -> StageOutput {
    if let Err(error) = try_sync_session_runtime_files(&rootfs(), 1) {
        return Some(thread::spawn(move || Err(error)));
    }
    None
}

fn setup_arch_keyring(_: &SetupOptions) -> StageOutput {
    if !crate::core::distro::arch_is_base(&rootfs()) {
        return None;
    }
    Some(thread::spawn(|| {
        let output = GuestRuntime::active().execute(ProcessSpec::new(
            "pacman-key --init && pacman-key --populate archlinuxarm; status=$?; gpgconf --homedir /etc/pacman.d/gnupg --kill all 2>/dev/null; exit $status"
        ), None, None);
        anyhow::ensure!(
            output.status.success(),
            "Arch keyring setup failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }))
}

/// The image ships no pacman keyring, as Omarchy's own image doesn't: a
/// master key built into it would be the same on every device. Make this
/// device's own and trust the keyrings the image installed (Arch Linux ARM's
/// and Omarchy's), as Omarchy's installer does on a laptop.
fn setup_omarchy_keyring(_: &SetupOptions) -> StageOutput {
    if rootfs().join("etc/pacman.d/gnupg/trustdb.gpg").is_file() {
        return None;
    }
    Some(thread::spawn(|| {
        let output = GuestRuntime::active().execute(
            ProcessSpec::new(
                "pacman-key --init && pacman-key --populate; status=$?; gpgconf --homedir /etc/pacman.d/gnupg --kill all 2>/dev/null; exit $status",
            ),
            None,
            None,
        );
        anyhow::ensure!(
            output.status.success(),
            "Omarchy's package keyring could not be set up: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }))
}

/// Portal's KGSL Mesa and Xwayland for Omarchy's Hyprland, unpacked beside
/// Omarchy's own packages (assets/portal-omarchy-gpu.sh) so pacman never
/// sees them. The session repairs a missing overlay; this only fetches it
/// while setup is already online.
fn setup_omarchy_gpu(_: &SetupOptions) -> StageOutput {
    Some(thread::spawn(|| {
        let output = GuestRuntime::active().execute(
            ProcessSpec::new("exec /usr/local/lib/portal/portal-omarchy-gpu --install"),
            None,
            None,
        );
        anyhow::ensure!(
            output.status.success(),
            "Portal's graphics drivers for Omarchy could not be installed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }))
}

fn run_all_stages(
    stages: Vec<NamedSetupStage>,
    options: &SetupOptions,
    registration: &SetupRegistration,
) -> Result<(), SetupFailure> {
    let mut dns_follower = None;
    // Completing a stage can consume its selection marker. Keep the
    // original spans through the last stage so progress never regresses.
    let spans: Vec<_> = stages
        .iter()
        .map(|(name, _)| stage_span(name, options))
        .collect();
    for (index, (name, stage)) in stages.into_iter().enumerate() {
        // The first stage creates the root filesystem; nothing may write
        // into it before that stage has committed it.
        if index == 1 {
            dns_follower = Some(GuestDnsFollower::start());
        }
        let (start, end) = spans[index];
        publish_snapshot(
            registration,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                start,
                format!("Configuring Portal ({name})…"),
            ),
        );
        let output = invoke_stage(index + 1, name, &stage, options)?;
        if let Some(handle) = output {
            join_stage(index + 1, name, handle)?;
        }
        complete_stage(index + 1, name);
        publish_snapshot(
            registration,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                end,
                format!("Portal setup stage complete: {name}"),
            ),
        );
    }
    drop(dns_follower);
    Ok(())
}

fn finalise_installation(registration: &SetupRegistration) -> Result<(), SetupFailure> {
    publish_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Finalising,
            99,
            "Finalising Portal installation…",
        ),
    );
    let renderer = crate::android::anland::ensure_renderer_mode()
        .map_err(|error| SetupFailure::from_detail(2, "renderer-mode", format!("{error:#}")))?;
    if matches!(renderer, crate::android::anland::RendererKind::Anland)
        && crate::core::config::active_distro().uses_host_mesa_layer()
        && !super::mesa_layer::is_provisioned()
    {
        return Err(SetupFailure::from_detail(
            8,
            "mesa-kgsl-layer",
            "Mesa KGSL layer is not provisioned after the setup stage",
        ));
    }
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    artifact
        .mark_installation_complete(&rootfs())
        .map_err(|error| {
            SetupFailure::from_detail(11, "installation-marker", format!("{error:#}"))
        })?;
    if !artifact.is_bootable(&rootfs()) {
        return Err(SetupFailure::from_detail(
            11,
            "installation-marker",
            "final installation marker did not validate after being written",
        ));
    }
    if crate::core::config::active_distro() == crate::core::distro::GuestDistro::ArchArm {
        use crate::core::workspaces::{ARCH_APPS_SETUP_FILE, ARCH_AUR_SETUP_FILE};
        let workspace = crate::core::config::workspace_dir();
        for marker in super::optional_apps::ArchDesktopShell::ALL
            .into_iter()
            .filter_map(|s| s.setup_marker())
            .chain([ARCH_APPS_SETUP_FILE, ARCH_AUR_SETUP_FILE])
        {
            let _ = fs::remove_file(workspace.join(marker));
        }
    }
    Ok(())
}

/// After a failed accelerated first session: stop it, select QPainter and
/// re-arm the accepted plan for one more try. False when that does not
/// apply: no session was started, it already ran on QPainter, the
/// distribution's KWin has no QPainter compositor, or the failed one would
/// not stop. The Return screen offers acceleration again later, so the
/// fallback is never silent.
pub(super) fn prepare_compatibility_renderer_retry(
    registration: &SetupRegistration,
    plan: &InstallPlan,
    error: &anyhow::Error,
) -> bool {
    let started = setup_coordinator().lock().is_ok_and(|coordinator| {
        matches!(
            coordinator.initial_preferences_handoff,
            InitialPreferencesHandoff::Launched(_) | InitialPreferencesHandoff::Failed(_)
        )
    });
    // A KWin without QPainter (Arch) would only fail again there.
    if !started
        || !crate::core::config::active_distro().has_qpainter_compositor()
        || crate::android::anland::active_renderer() != crate::android::anland::RendererKind::Anland
    {
        return false;
    }
    log::warn!("Accelerated first session failed; retrying with compatibility graphics: {error:#}");
    diagnostics::host_event("setup-renderer-fallback", &format!("{error:#}"));
    if !retire_provisional_session(&format!("{error:#}")) {
        log::error!("The failed accelerated session did not stop; not retrying it");
        return false;
    }
    if let Err(error) = crate::android::anland::select_compatibility_renderer() {
        log::error!("Could not select the compatibility renderer: {error:#}");
        return false;
    }
    match registration.android_app() {
        Some(android_app) if recycle_native_surface(&android_app) => {}
        _ => log::warn!(
            "The native surface was not replaced; the compatibility retry may not get a window"
        ),
    }
    if let Err(error) = persist_install_plan_state(plan, InstallPlanState::InProgress) {
        log::error!("Could not re-arm the accepted plan for the compatibility retry: {error:#}");
        restore_accelerated_renderer();
        return false;
    }
    true
}

/// How long Android gets to take the old surface away.
const SURFACE_RECYCLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Anland connects Portal's window to the CPU buffer API and Android has no
/// public call that disconnects it, so QPainter's EGL surface cannot be made
/// on it. Ask the activity for a fresh surface and wait until the old one is
/// released and, unless Portal went to the background meanwhile, the new one
/// is attached. A surface that comes back later is fresh either way.
fn recycle_native_surface(android_app: &AndroidApp) -> bool {
    crate::android::utils::ndk::recycle_native_surface(android_app);
    let deadline = Instant::now() + SURFACE_RECYCLE_TIMEOUT;
    let mut released = false;
    while Instant::now() < deadline {
        match android_app.native_window() {
            None => released = true,
            Some(_) if released => return true,
            Some(_) => {}
        }
        thread::sleep(Duration::from_millis(20));
    }
    released
}

pub(super) fn restore_accelerated_renderer() {
    if let Err(error) = crate::android::anland::force_anland_renderer() {
        log::error!("Could not select the accelerated renderer again: {error:#}");
    }
}

/// Whether a failed attempt may be re-run in place, with no user action:
/// only before the provisional Plasma handoff, for the same running plan, on
/// a runtime that is still a plain image (exactly what Retry would accept).
fn can_rerun_in_place(failure: &SetupFailure) -> bool {
    if matches!(failure.kind, SetupFailureKind::Storage) {
        return false;
    }
    let idle = setup_coordinator().lock().is_ok_and(|coordinator| {
        coordinator.state == InstallOperationState::Running
            && matches!(
                coordinator.initial_preferences_handoff,
                InitialPreferencesHandoff::Idle
            )
    });
    idle && matches!(
        crate::core::provisioning::RuntimeArtifact::for_active_workspace()
            .classify_runtime(&rootfs()),
        crate::core::provisioning::RuntimeClassification::Absent
            | crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
    )
}

fn run_installation(registration: SetupRegistration) {
    // Setup heals itself before it asks for help: a lost connection is waited
    // out for as long as it lasts, and any other failure gets one automatic
    // re-run (stages are idempotent and resume where they stopped).
    let mut automatic_retries = 0;
    let mut offline_waits = 0;
    let result = loop {
        let result = run_installation_attempt(&registration);
        let Ok(Err(failure)) = &result else {
            break result;
        };
        if !can_rerun_in_place(failure) {
            break result;
        }
        let progress = registration
            .progress()
            .and_then(|progress| progress.lock().ok().map(|progress| *progress))
            .unwrap_or(0);
        let offline = failure
            .diagnostic
            .to_ascii_lowercase()
            .contains("waiting for a network connection");
        let delay = if offline {
            offline_waits += 1;
            log::warn!(
                "Portal setup is offline at stage {}; waiting",
                failure.stage
            );
            publish_snapshot(
                &registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    progress,
                    "Waiting for an internet connection…",
                ),
            );
            crate::core::provisioning::offline_backoff(offline_waits)
        } else if automatic_retries < 1 {
            automatic_retries += 1;
            log::warn!(
                "Portal setup stage {} failed ({:?}), re-running once: {}",
                failure.stage,
                failure.kind,
                failure.diagnostic
            );
            diagnostics::host_event("setup-auto-retry", &failure.diagnostic);
            publish_snapshot(
                &registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    progress,
                    "Something went wrong; trying again…",
                ),
            );
            Duration::from_secs(3)
        } else {
            break result;
        };
        thread::sleep(delay);
    };
    finish_installation(&registration, result);
}

fn run_installation_attempt(
    registration: &SetupRegistration,
) -> std::thread::Result<Result<(), SetupFailure>> {
    let registration = registration.clone();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let progress_registration = registration.clone();
        let progress: Arc<dyn Fn(ProvisioningSnapshot) + Send + Sync> = Arc::new(move |snapshot| {
            publish_snapshot(&progress_registration, snapshot);
        });
        let Some(android_app) = registration.android_app() else {
            return Err(SetupFailure::from_detail(
                0,
                "setup-coordinator",
                "setup UI binding is unavailable",
            ));
        };
        let install_plan = setup_coordinator()
            .lock()
            .ok()
            .and_then(|coordinator| coordinator.install_plan.clone())
            .context("Accepted install plan is unavailable to the worker")
            .map_err(|error| {
                SetupFailure::from_detail(0, "setup-coordinator", format!("{error:#}"))
            })?;
        let options = SetupOptions {
            progress,
            install_plan: Some(install_plan.clone()),
            install_optional_apps: true,
        };
        run_all_stages(stages(), &options, &registration)
            .and_then(|()| {
                apply_initial_preferences_before_commit(&registration, &android_app, &install_plan)
            })
            .and_then(|()| finalise_installation(&registration))
    }))
}

fn finish_installation(
    registration: &SetupRegistration,
    result: std::thread::Result<Result<(), SetupFailure>>,
) {
    let registration = registration.clone();
    match result {
        Ok(Ok(())) => {
            mark_active_plan_complete();
            queue_deferred_optional_apps();
            crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
            let snapshot =
                ProvisioningSnapshot::complete("Portal installed. Starting the desktop…");
            if let Ok(mut coordinator) = setup_coordinator().lock() {
                coordinator.state = InstallOperationState::Complete;
                coordinator.snapshot = snapshot.clone();
            }
            publish_snapshot(&registration, snapshot);
            diagnostics::host_event("setup-complete", "all guest provisioning stages completed");
            // A first-run plan already closed the fallback popup and is now
            // running through the provisional Wayland backend. Calling the
            // ordinary marker-backed completion callback here would publish a
            // second, semantically different handoff edge.
            let initial_plan = setup_coordinator()
                .lock()
                .ok()
                .is_some_and(|coordinator| coordinator.install_plan.is_some());
            if !initial_plan {
                if let Some(on_complete) = registration.completion_callback() {
                    if let Err(payload) =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            on_complete();
                        }))
                    {
                        log::error!(
                            "Portal setup handoff callback panicked after installation commit: {}",
                            panic_text(payload.as_ref())
                        );
                    }
                }
            }
        }
        Ok(Err(failure)) => publish_failure(&registration, &failure),
        Err(payload) => {
            let failure = SetupFailure::from_panic(0, "setup-coordinator", payload.as_ref());
            publish_failure(&registration, &failure);
        }
    }
}

fn set_registration(
    registration: SetupRegistration,
    state: InstallOperationState,
    snapshot: ProvisioningSnapshot,
) {
    let (active_registration, active_snapshot) =
        if let Ok(mut coordinator) = setup_coordinator().lock() {
            if coordinator.state == InstallOperationState::Running {
                if let Some(active_registration) = coordinator.registration.clone() {
                    active_registration.rebind_from(&registration);
                    (active_registration, coordinator.snapshot.clone())
                } else {
                    coordinator.registration = Some(registration.clone());
                    coordinator.state = state;
                    coordinator.snapshot = snapshot.clone();
                    (registration, snapshot)
                }
            } else {
                coordinator.registration = Some(registration.clone());
                coordinator.state = state;
                coordinator.snapshot = snapshot.clone();
                (registration, snapshot)
            }
        } else {
            (registration, snapshot)
        };
    publish_snapshot(&active_registration, active_snapshot);
}

fn set_operation_complete(registration: &SetupRegistration) {
    let snapshot = ProvisioningSnapshot::complete("Portal installation is complete.");
    if let Ok(mut coordinator) = setup_coordinator().lock() {
        coordinator.state = InstallOperationState::Complete;
        coordinator.snapshot = snapshot.clone();
    }
    publish_snapshot(registration, snapshot);
}

fn start_installation_worker(registration: SetupRegistration, plan: InstallPlan) -> bool {
    let snapshot = ProvisioningSnapshot::update(
        ProvisioningPhase::Preparing,
        0,
        "Preparing Portal installation…",
    );
    {
        let Ok(mut coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            return coordinator.install_plan.as_ref() == Some(&plan);
        }
        if coordinator.state == InstallOperationState::Complete
            || coordinator
                .install_plan
                .as_ref()
                .is_some_and(|current| current != &plan)
        {
            return false;
        }
        coordinator.registration = Some(registration.clone());
        coordinator.state = InstallOperationState::Running;
        coordinator.snapshot = snapshot.clone();
        coordinator.install_plan = Some(plan);
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Idle;
        coordinator.pending_initial_preferences_failure = None;
    }
    publish_snapshot(&registration, snapshot);
    let worker_registration = registration.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        thread::spawn(move || run_installation(worker_registration))
    })) {
        Ok(_) => true,
        Err(payload) => {
            let failure = SetupFailure::from_panic(0, "setup-coordinator", payload.as_ref());
            publish_failure(&registration, &failure);
            false
        }
    }
}

/// Whether the installer may be left: it hasn't started, or it stopped on a
/// failure. A running install owns the workspace's files.
pub fn installation_idle_or_failed() -> bool {
    setup_coordinator().lock().is_ok_and(|coordinator| {
        matches!(
            coordinator.state,
            InstallOperationState::Idle | InstallOperationState::Failed
        )
    })
}

/// Persist the exact proposal before process state changes or guest work
/// begins. Duplicate calls attach only when they match the already accepted
/// native plan.
pub fn begin_install(plan_json: &str) -> bool {
    let proposed = match InstallPlan::from_json(plan_json) {
        Ok(plan) => plan,
        Err(error) => {
            log::error!("Rejected first-run install plan: {error:#}");
            return false;
        }
    };
    let registration = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        let Some(registration) = coordinator.registration.clone() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            let matches = coordinator.install_plan.as_ref() == Some(&proposed);
            if !matches {
                log::error!("Rejected a different plan while first-run installation is active");
            }
            return matches;
        }
        if coordinator.state == InstallOperationState::Complete
            || coordinator
                .install_plan
                .as_ref()
                .is_some_and(|current| current != &proposed)
        {
            return false;
        }
        registration
    };
    let accepted = match persist_plan_before_start(Some(proposed), false) {
        Ok(plan) => plan,
        Err(error) => {
            log::error!("Could not persist first-run install plan: {error:#}");
            return false;
        }
    };
    start_installation_worker(registration, accepted)
}

/// Retry only the immutable app-private plan. This call has no plan argument
/// by design, so recreated UI defaults and changed display metrics cannot
/// replace the choices already accepted by the user.
pub fn retry_install() -> bool {
    let registration = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            return true;
        }
        if coordinator.state == InstallOperationState::Complete {
            return false;
        }
        let Some(registration) = coordinator.registration.clone() else {
            return false;
        };
        registration
    };
    let record = match load_persisted_install_plan() {
        Ok(Some(record)) => record,
        Ok(None) => {
            log::error!("Retry rejected because no accepted install plan is persisted");
            return false;
        }
        Err(error) => {
            log::error!("Retry rejected because the persisted install plan is invalid: {error:#}");
            return false;
        }
    };
    // A full disk can have kept the failure itself from being recorded. No
    // worker runs here, so a plan still in progress is the one that failed.
    if record.state() == InstallPlanState::Complete {
        log::error!("Retry rejected because the accepted plan is complete");
        return false;
    }
    let root = &rootfs();
    let classification =
        crate::core::provisioning::RuntimeArtifact::for_active_workspace().classify_runtime(root);
    if !matches!(
        classification,
        crate::core::provisioning::RuntimeClassification::Absent
            | crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
    ) {
        log::error!("Retry rejected to preserve unclassified runtime state: {classification:?}");
        return false;
    }
    let plan = match persist_plan_before_start(None, true) {
        Ok(plan) => plan,
        Err(error) => {
            log::error!("Could not re-arm accepted install plan for retry: {error:#}");
            return false;
        }
    };
    start_installation_worker(registration, plan)
}

/// Re-publish the process-lifetime snapshot after an Activity/Compose
/// recreation. Compose also retains the value itself, but this native replay
/// makes a late overlay show deterministic.
pub fn publish_current_install_state(android_app: &AndroidApp) {
    let snapshot = setup_coordinator()
        .lock()
        .ok()
        .map(|coordinator| coordinator.snapshot.clone());
    if let Some(snapshot) = snapshot {
        crate::android::utils::compose_overlay::publish_install_state(android_app, &snapshot);
    }
}

/// Build the temporary Wayland backend used only to run first-session
/// appearance/scale provisioning. The runtime marker remains absent until the
/// setup worker validates the helper's readback proof.
pub fn build_pending_wayland_backend(android_app: AndroidApp) -> anyhow::Result<PolarBearBackend> {
    let root = &rootfs();
    anyhow::ensure!(
        can_launch_pending_initial_preferences(root),
        "No validated first-run preferences handoff is pending"
    );
    {
        let mut coordinator = setup_coordinator()
            .lock()
            .map_err(|_| anyhow::anyhow!("Setup coordinator state is unavailable"))?;
        match &coordinator.initial_preferences_handoff {
            InitialPreferencesHandoff::Pending(plan) => {
                coordinator.initial_preferences_handoff =
                    InitialPreferencesHandoff::Launched(plan.clone());
            }
            InitialPreferencesHandoff::Launched(_) => {}
            _ => anyhow::bail!("Initial-preferences handoff is no longer pending"),
        }
    }
    build_wayland_backend(android_app)
}

/// Record a failed provisional Plasma launch and wake the lifecycle owner so
/// it can stop the temporary guest and return to setup under the same plan.
pub fn fail_initial_preferences_handoff(reason: &str) -> bool {
    if crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()) {
        return false;
    }
    let reason = reason.chars().take(512).collect::<String>();
    let accepted = if let Ok(mut coordinator) = setup_coordinator().lock() {
        let active_plan = match &coordinator.initial_preferences_handoff {
            InitialPreferencesHandoff::Pending(plan)
            | InitialPreferencesHandoff::Launched(plan) => Some(plan.clone()),
            InitialPreferencesHandoff::Failed(_) => return true,
            InitialPreferencesHandoff::Idle | InitialPreferencesHandoff::Proven(_) => None,
        };
        let Some(plan) = active_plan else {
            return false;
        };
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Failed(reason.clone());
        coordinator.pending_initial_preferences_failure = Some(
            "Portal couldn’t apply your appearance and display size. Tap Try again.".to_string(),
        );
        Some(plan)
    } else {
        None
    };
    let Some(_plan) = accepted else { return false };
    log::error!("Initial-preferences Plasma handoff failed: {reason}");
    diagnostics::host_event("initial-preferences-failed", &reason);
    mark_active_plan_failed();
    crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
    crate::android::utils::webview_handoff::wake_event_loop();
    true
}

/// Consume the one pending provisional failure event. The worker owns durable
/// plan failure publication; the event-loop owner uses this edge to swap away
/// from the temporary Wayland backend.
pub fn take_initial_preferences_failure() -> Option<String> {
    setup_coordinator()
        .lock()
        .ok()
        .and_then(|mut coordinator| coordinator.pending_initial_preferences_failure.take())
}

fn build_wayland_backend(android_app: AndroidApp) -> anyhow::Result<PolarBearBackend> {
    let size = android_app
        .native_window()
        .map(|nw| (nw.width(), nw.height()))
        .unwrap_or((1920, 1080));
    let guest_scale_factor = scale_factor(&android_app);
    let mut compositor = Compositor::new(size, guest_scale_factor)
        .map_err(|error| anyhow::anyhow!("Failed to build compositor: {error}"))?;
    compositor.enable_android_clipboard(android_app.clone());
    Ok(PolarBearBackend::Wayland(WaylandBackend {
        compositor,
        graphic_renderer: None,
        clock: Clock::new(),
        key_counter: 0,
        guest_scale_factor,
        touch_points: std::collections::HashMap::new(),
        scroll_centroid: None,
        touch_scroll_started: false,
        native_touch_active: false,
        native_touch_preferred: std::fs::read_to_string(format!(
            "{}/touch-mode",
            crate::core::config::APP_FILES_ROOT
        ))
        .map(|value| !value.trim().eq_ignore_ascii_case("pointer"))
        .unwrap_or(true),
        touch_mode: TouchMode::Undecided,
        touch_down_position: None,
        touch_down_time: None,
        touch_down_generation: None,
        touch_slop_px: touch_slop_px(&android_app),
        long_press_timeout_ms: long_press_timeout_ms(&android_app),
        pointer_pressed: false,
        finger_scroll_axes: Default::default(),
        continuous_scroll_axes: Default::default(),
        presentation_sequence: 0,
        // Nominal output mode is the stable preferred target resolved from
        // `Display.getSupportedModes()` (144 Hz on the OnePlus Pad 3,
        // otherwise the device maximum): never the transient cold-start VRR
        // reading. The live physical rate is tracked separately in
        // `physical_refresh_millihz` for diagnostics/pacing and never
        // rewrites `wl_output`.
        refresh_rate_millihz: crate::android::utils::ndk::preferred_high_refresh_millihz(
            &android_app,
        ),
        physical_refresh_millihz: active_refresh_millihz(&android_app),
        pressed_keys: std::collections::HashSet::new(),
        function_keys: Default::default(),
        button_tracker: crate::core::pointer_buttons::PointerButtonTracker::new(),
        suppressed_touch_ids: std::collections::HashSet::new(),
        last_plasma_poll_ms: None,
        last_refresh_poll_ms: None,
        frame_rate_requested: false,
        kwin_commit_gate: crate::core::presentation::KwinCommitGate::new(),
        socket_watcher: None,
        output_dirty: true,
        output_damage_tracker: None,
        output_damage_signature: None,
        frame_pacer: crate::android::accessibility::event_loop_proxy()
            .and_then(crate::android::utils::frame_pacing::AndroidFramePacer::new),
        frame_timeline: None,
        frame_timeline_stats: Default::default(),
        pipeline_stats: Default::default(),
        surface_control_cursor: None,
        frame_in_flight: false,
        anland: None,
        surface_convergence: crate::core::surface_geometry::SurfaceConvergence::new(),
        android_app,
    }))
}

/// Construct the Wayland backend after a provisioning worker has committed
/// and revalidated the durable installation marker. This deliberately does
/// not call any setup stage: the immediate first-install handoff must not
/// replay work that has just succeeded. Normal future launches use the
/// committed-runtime repair path, which leaves first-run stages behind.
pub fn build_committed_wayland_backend(
    android_app: AndroidApp,
) -> anyhow::Result<PolarBearBackend> {
    anyhow::ensure!(
        crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()),
        "Committed Portal runtime is no longer bootable"
    );
    // The completion marker is not enough to choose a renderer: a process
    // could have died after an older install committed but before this config
    // was initialized. Repair/validate the durable choice at the handoff
    // boundary so a fresh Anland-capable install can never silently take the
    // QPainter path because the flag is absent.
    crate::android::anland::ensure_renderer_mode()
        .map_err(|error| anyhow::anyhow!("renderer-mode is not durable: {error:#}"))?;
    build_wayland_backend(android_app)
}

/// Backwards-compatible setup entry point. Lifecycle owners that can dismiss
/// the provisioning popup in-process should use `setup_with_completion`.
pub fn setup(android_app: AndroidApp) -> PolarBearBackend {
    setup_with_completion(android_app, None)
}

fn setup_failure_backend(
    registration: &SetupRegistration,
    plan: Option<InstallPlan>,
    message: &str,
) -> PolarBearBackend {
    if let Some(plan) = plan.as_ref() {
        if let Ok(Some(record)) = load_persisted_install_plan() {
            if record.plan() == plan && record.state() == InstallPlanState::InProgress {
                if let Err(error) = persist_install_plan_state(plan, InstallPlanState::Failed) {
                    log::error!("Could not persist setup recovery failure: {error:#}");
                }
            }
        }
    }
    let snapshot = ProvisioningSnapshot::failed(message.to_string());
    if let Ok(mut coordinator) = setup_coordinator().lock() {
        coordinator.registration = Some(registration.clone());
        coordinator.state = InstallOperationState::Failed;
        coordinator.snapshot = snapshot.clone();
        coordinator.install_plan = plan;
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Idle;
        coordinator.pending_initial_preferences_failure = None;
    }
    crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
    publish_snapshot(registration, snapshot);
    let mut backend = StatusBackend::build();
    backend.error = ErrorVariant::Setup(message.to_string());
    PolarBearBackend::Status(backend)
}

fn is_truly_fresh_runtime(root: &Path) -> bool {
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    if artifact.classify_runtime(root) != crate::core::provisioning::RuntimeClassification::Absent {
        return false;
    }
    let Some(base) = root.parent() else {
        return false;
    };
    [
        "runtime-B.staging",
        "runtime-B.previous",
        "runtime-B.previous.pending",
    ]
    .iter()
    .all(|name| !base.join(name).exists())
}

/// A committed desktop retains its own Plasma and application settings.
/// Check the renderer and crash support here. Login migration and session
/// assets belong to the tracked launch worker.
fn prepare_committed_runtime(registration: &SetupRegistration) -> Result<(), SetupFailure> {
    let root = &rootfs();
    let renderer = crate::android::anland::ensure_renderer_mode()
        .map_err(|error| SetupFailure::from_detail(2, "renderer-mode", format!("{error:#}")))?;
    if matches!(renderer, crate::android::anland::RendererKind::Anland)
        && crate::core::config::active_distro().uses_host_mesa_layer()
        && !super::mesa_layer::is_provisioned()
    {
        super::mesa_layer::provision_with_progress(|message| {
            diagnostics::host_event("mesa-provisioning", &message);
            publish_snapshot(
                registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    78,
                    "Preparing Portal graphics…",
                ),
            );
        })
        .map_err(|error| SetupFailure::from_detail(9, "mesa-kgsl-layer", format!("{error:#}")))?;
    }
    // The launch worker syncs and validates session assets and prepares
    // login immediately before Plasma. A retry always starts from scratch.
    sync_crash_handler(root)
        .map_err(|error| SetupFailure::from_detail(10, "crash-handler", format!("{error:#}")))?;

    Ok(())
}

/// Provision the guest and invoke `on_complete` after the final stage without
/// recreating the NativeActivity. The lifecycle owner can use that callback to
/// send an event through its event-loop proxy and construct the Wayland backend
/// in the current activity.
pub fn setup_with_completion(
    android_app: AndroidApp,
    on_complete: Option<SetupCompletionCallback>,
) -> PolarBearBackend {
    let progress = Arc::new(Mutex::new(0));

    // Before the engine probe, which would fail here too and blame the device.
    let files_dir = get_application_context().data_dir;
    if !crate::core::config::runs_in_primary_profile(&files_dir, Path::new(APP_FILES_ROOT)) {
        log::error!(
            "Portal runs outside the primary Android profile: files dir {}",
            files_dir.display()
        );
        diagnostics::host_event("setup-unsupported", "not the primary Android profile");
        return PolarBearBackend::Status(StatusBackend::unsupported(
            android_app,
            "Portal only runs in your device's main profile. Open it there instead of a work \
             profile, Private Space or another user.",
        ));
    }
    if !GuestRuntime::is_supported(&android_app) {
        log::info!("Guest engine support check failed, showing Device Unsupported page");
        diagnostics::host_event("setup-unsupported", "guest engine support probe failed");
        return PolarBearBackend::Status(StatusBackend::unsupported(
            android_app,
            "This device can't run Portal's Linux environment.",
        ));
    }
    let registration = SetupRegistration::new(android_app.clone(), progress.clone(), on_complete);

    // An explicit Anland migration is a separate process-lifetime operation.
    // Activity/Compose recreation must attach to it before the completed
    // runtime branch below has a chance to replay the broad setup pipeline.
    if attach_to_anland_repair(&registration, &progress).is_some() {
        return PolarBearBackend::Status(StatusBackend::build());
    }

    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let root = &rootfs();
    let existing_operation = setup_coordinator()
        .lock()
        .ok()
        .map(|coordinator| (coordinator.state, coordinator.snapshot.clone()));
    // A new NativeActivity/Compose instance may ask for setup while the
    // process-lifetime worker is still running. Rebind the existing sink and
    // return a receiver for the new UI; never reset the coordinator to Idle or
    // launch a second provisioning worker.
    if matches!(
        existing_operation,
        Some((InstallOperationState::Running, _))
    ) {
        set_registration(
            registration,
            InstallOperationState::Running,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Preparing,
                0,
                "Reconnecting to Portal installation…",
            ),
        );
        return PolarBearBackend::Status(StatusBackend::build());
    }
    // A failed operation is also process-lifetime state. Rebinding after an
    // Activity recreation must keep the Retry screen visible; otherwise a
    // resume would silently turn a known failure back into Idle and the HTML
    // fallback could start an uncontrolled retry loop.
    if let Some((InstallOperationState::Failed, snapshot)) = existing_operation {
        set_registration(registration, InstallOperationState::Failed, snapshot);
        let mut backend = StatusBackend::build();
        backend.error = ErrorVariant::Setup(
            setup_coordinator()
                .lock()
                .ok()
                .and_then(|coordinator| coordinator.snapshot.error.clone())
                .unwrap_or_else(|| "Portal setup paused. Tap Try again.".to_string()),
        );
        return PolarBearBackend::Status(backend);
    }

    // The plan is the source of truth for a first-run transaction. A new
    // process resumes the immutable InProgress record; it never reconstructs
    // accepted selections from whatever defaults a recreated UI happens to
    // display. A malformed record is actionable unless a committed runtime
    // marker already makes that transaction redundant.
    let persisted_plan = match load_persisted_install_plan() {
        Ok(record) => record,
        Err(error)
            if crate::core::provisioning::RuntimeArtifact::is_installed(root)
                || artifact.is_legacy_complete(root) =>
        {
            log::error!("Ignoring invalid first-run plan beside trusted runtime marker: {error:#}");
            None
        }
        Err(error) => {
            let message = format!(
                "Portal found a damaged first-run plan and preserved the existing runtime. Export diagnostics or restore the accepted plan before retrying. ({error:#})"
            );
            return setup_failure_backend(&registration, None, &message);
        }
    };

    if crate::core::provisioning::RuntimeArtifact::is_installed(root)
        || artifact.is_legacy_complete(root)
    {
        // Permanent: an installed Arch workspace has no desktop without the GPU
        // renderer, so say so instead of offering a Retry that can't succeed.
        if let Some(reason) = crate::core::config::active_distro()
            .unavailable_reason(crate::android::anland::kgsl_available())
        {
            log::error!("Installed workspace can't start on this device: {reason}");
            diagnostics::host_event("setup-unsupported", reason);
            return PolarBearBackend::Status(StatusBackend::unsupported(android_app, reason));
        }
        if let Some(record) = persisted_plan.as_ref() {
            if record.state() == InstallPlanState::InProgress {
                // The installation marker is the durable commit point. This
                // repairs a crash between marker creation and Complete-record
                // persistence without re-running first-run-only work.
                if let Err(error) = record
                    .with_state(InstallPlanState::Complete)
                    .write_atomic(&persisted_install_plan_path())
                {
                    log::warn!("Could not reconcile completed install-plan record: {error:#}");
                }
            }
        }
        // A committed runtime has crossed the first-run transaction boundary.
        // Keep its marker and user configuration intact while refreshing only
        // Portal-owned support and migrating the login once.
        let initial = ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            70,
            "Checking the existing Portal installation…",
        );
        set_registration(
            registration.clone(),
            InstallOperationState::Running,
            initial,
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prepare_committed_runtime(&registration)
        }));
        let result = match result {
            Ok(result) => result,
            Err(payload) => Err(SetupFailure::from_panic(
                0,
                "setup-coordinator",
                payload.as_ref(),
            )),
        };
        match result {
            Ok(()) => {
                set_operation_complete(&registration);
                match build_wayland_backend(android_app) {
                    Ok(backend) => return backend,
                    Err(error) => {
                        let failure =
                            SetupFailure::from_detail(12, "wayland-backend", format!("{error:#}"));
                        publish_failure(&registration, &failure);
                        let mut backend = StatusBackend::build();
                        backend.error = ErrorVariant::Setup(failure.user_message);
                        return PolarBearBackend::Status(backend);
                    }
                }
            }
            Err(failure) => {
                publish_failure(&registration, &failure);
                let mut backend = StatusBackend::build();
                backend.error = ErrorVariant::Setup(failure.user_message);
                return PolarBearBackend::Status(backend);
            }
        }
    }

    if let Some(record) = persisted_plan {
        match record.state() {
            InstallPlanState::Complete => {
                return setup_failure_backend(
                    &registration,
                    Some(record.plan().clone()),
                    "Portal has a completed setup plan but its runtime marker is missing. The existing guest was preserved; export diagnostics before recovery.",
                );
            }
            InstallPlanState::Failed | InstallPlanState::InProgress => {
                // Reopening Portal continues setup, whether it was stopped
                // by Android or failed last time: that is what Retry would
                // do, and the user already said Begin.
                let retrying = record.state() == InstallPlanState::Failed;
                let classification = artifact.classify_runtime(root);
                if !matches!(
                    classification,
                    crate::core::provisioning::RuntimeClassification::Absent
                        | crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
                ) {
                    let message = format!(
                        "Portal found a partial runtime for the accepted setup plan ({classification:?}) and preserved it. Export diagnostics before recovery."
                    );
                    return setup_failure_backend(
                        &registration,
                        Some(record.plan().clone()),
                        &message,
                    );
                }
                let plan = match persist_plan_before_start(None, retrying) {
                    Ok(plan) => plan,
                    Err(error) => {
                        let message = format!(
                            "Portal could not resume the accepted setup plan; the guest was preserved. Export diagnostics before recovery. ({error:#})"
                        );
                        return setup_failure_backend(
                            &registration,
                            Some(record.plan().clone()),
                            &message,
                        );
                    }
                };
                if !start_installation_worker(registration.clone(), plan) {
                    return setup_failure_backend(
                        &registration,
                        Some(record.plan().clone()),
                        "Portal could not restart its accepted setup worker. The guest and choices were preserved; tap Try again or export diagnostics.",
                    );
                }
                return PolarBearBackend::Status(StatusBackend::build());
            }
        }
    }

    if !is_truly_fresh_runtime(root) {
        return setup_failure_backend(
            &registration,
            None,
            "Portal found an existing or partial runtime without its accepted setup plan. It was preserved; export diagnostics or restore the plan before retrying.",
        );
    }
    let initial = ProvisioningSnapshot::update(
        ProvisioningPhase::Idle,
        0,
        "Portal setup is ready to begin.",
    );
    set_registration(registration, InstallOperationState::Idle, initial);
    PolarBearBackend::Status(StatusBackend::build())
}
