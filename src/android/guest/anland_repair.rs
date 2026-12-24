//! Switching an existing system to the GPU renderer, from Portal's settings.

use super::{
    assets::write_guest_binary_result,
    overlays::{
        sync_crash_handler, sync_kwin_anland_overlay_for_repair, DRMSHIM_BINARY,
        KWIN_ANLAND_LIBRARY,
    },
    session_files::{
        sync_guest_session_directories, sync_portal_runtime_assets, validate_required_session_files,
    },
    setup::{
        panic_text, publish_repair_failure, setup_coordinator, validate_firefox_anland_config,
        SetupRegistration,
    },
};
use crate::{
    android::diagnostics,
    core::{
        config::rootfs,
        guest_browser as browser,
        provisioning::{InstallOperationState, ProvisioningPhase, ProvisioningSnapshot},
    },
};
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
};

/// One-shot handoff token set only after targeted repair validation. It keeps
/// the immediately following `launch()` from replaying the broad normal
/// per-launch sync; the token is consumed before the guest starts, and every
/// later launch uses the normal repair path again.
pub(super) static PREPARED_ANLAND_LAUNCH: AtomicBool = AtomicBool::new(false);

pub(super) const ANLAND_REPAIR_ERROR_MESSAGE: &str =
    "Portal is installed, but Anland graphics repair could not complete. Tap Try again.";

/// Result of the explicit, existing-install Anland graphics migration. This
/// is intentionally separate from installation completion: a successful
/// repair never changes the Debian installation truth.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AnlandRepairResult {
    Succeeded,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AnlandRepairState {
    Idle,
    Running,
    Failed,
    Complete,
}

pub(super) struct AnlandRepairCoordinator {
    pub(super) state: AnlandRepairState,
    pub(super) snapshot: ProvisioningSnapshot,
    pub(super) result: Option<AnlandRepairResult>,
}

impl Default for AnlandRepairCoordinator {
    fn default() -> Self {
        Self {
            state: AnlandRepairState::Idle,
            snapshot: ProvisioningSnapshot::update(
                ProvisioningPhase::Idle,
                0,
                "Anland graphics repair is ready.",
            ),
            result: None,
        }
    }
}

pub(super) fn anland_repair_coordinator() -> &'static Mutex<AnlandRepairCoordinator> {
    static COORDINATOR: OnceLock<Mutex<AnlandRepairCoordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| Mutex::new(AnlandRepairCoordinator::default()))
}

/// Native state exposed to the Return-to-Plasma affordance. Availability is
/// deliberately derived here, next to the repair coordinator, so Compose
/// never guesses from a stale flag or from the presence of Mesa files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnlandRepairAvailability {
    Unavailable,
    Available,
    Running,
    Failed,
    Complete,
}

impl AnlandRepairAvailability {
    pub const fn code(self) -> i32 {
        match self {
            Self::Unavailable => 0,
            Self::Available => 1,
            Self::Running => 2,
            Self::Failed => 3,
            Self::Complete => 4,
        }
    }
}

/// Return the current process-lifetime repair state and its real native
/// progress snapshot. The normal renderer policy remains conservative: a
/// completed runtime is merely *eligible* when it still resolves to QPainter;
/// this query never changes renderer-mode or starts repair work.
pub fn anland_repair_ui_snapshot() -> (AnlandRepairAvailability, ProvisioningSnapshot) {
    let (state, snapshot) = anland_repair_coordinator()
        .lock()
        .ok()
        .map(|coordinator| (coordinator.state, coordinator.snapshot.clone()))
        .unwrap_or_else(|| {
            (
                AnlandRepairState::Idle,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Idle,
                    0,
                    "Anland graphics repair is ready.",
                ),
            )
        });

    let availability = match state {
        AnlandRepairState::Running => AnlandRepairAvailability::Running,
        AnlandRepairState::Failed => AnlandRepairAvailability::Failed,
        AnlandRepairState::Complete => AnlandRepairAvailability::Complete,
        AnlandRepairState::Idle => {
            let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
            let root = &rootfs();
            let eligible = crate::android::anland::kgsl_available()
                && !crate::core::distro::arch_console_selected(root)
                && artifact.classify_runtime(root).is_trusted_recovery()
                && matches!(
                    crate::android::anland::active_renderer(),
                    crate::android::anland::RendererKind::Smithay
                );
            if eligible {
                AnlandRepairAvailability::Available
            } else {
                AnlandRepairAvailability::Unavailable
            }
        }
    };
    (availability, snapshot)
}

pub fn anland_repair_failed() -> bool {
    anland_repair_coordinator()
        .lock()
        .map(|coordinator| coordinator.state == AnlandRepairState::Failed)
        .unwrap_or(false)
}

pub(super) fn take_prepared_anland_launch() -> bool {
    PREPARED_ANLAND_LAUNCH.swap(false, Ordering::AcqRel)
}

pub fn cancel_prepared_anland_launch() {
    PREPARED_ANLAND_LAUNCH.store(false, Ordering::Release);
}

/// The explicit Anland migration deliberately avoids the broad normal-launch
/// repair routine. It refreshes only root-owned session assets and graphics
/// integration; Debian package state and all user home/configuration files
/// remain untouched.
fn sync_anland_required_session_files(fs_root: &Path, ui_scale: i32) -> anyhow::Result<()> {
    sync_guest_session_directories(fs_root)?;
    browser::sync_firefox_config(fs_root);
    sync_portal_runtime_assets(fs_root, ui_scale);
    // Normal launch keeps size-gated overlay checks cheap. An explicit repair
    // is the point where same-size corruption must also be replaced.
    if crate::core::config::active_distro().uses_apk_binary_overlays() {
        sync_kwin_anland_overlay_for_repair(fs_root)?;
    }
    let drmshim = fs_root.join("usr/local/lib/portal/drmshim.so");
    if !fs::read(&drmshim)
        .map(|bytes| bytes == DRMSHIM_BINARY)
        .unwrap_or(false)
    {
        write_guest_binary_result(&drmshim, DRMSHIM_BINARY)?;
    }
    sync_crash_handler(fs_root)?;
    validate_required_session_files(fs_root)
}

fn validate_anland_repair_state(fs_root: &Path) -> anyhow::Result<()> {
    let distro = crate::core::config::active_distro();
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let classification = artifact.classify_runtime(fs_root);
    anyhow::ensure!(
        classification.is_trusted_recovery(),
        "Portal runtime lost its completion marker during Anland repair"
    );
    anyhow::ensure!(
        matches!(
            crate::android::anland::active_renderer(),
            crate::android::anland::RendererKind::Anland
        ),
        "Anland renderer selection is not active after repair"
    );
    if distro.uses_host_mesa_layer() {
        anyhow::ensure!(
            super::mesa_layer::is_provisioned(),
            "Mesa KGSL layer is not provisioned after Anland repair"
        );
    }
    crate::android::anland::validate_launch_contract()?;
    validate_required_session_files(fs_root)?;
    validate_firefox_anland_config(fs_root)?;

    if distro.uses_apk_binary_overlays() {
        let anland_library = fs_root.join("usr/local/lib/portal-anland/libkwin.so.6.3.6");
        anyhow::ensure!(
            KWIN_ANLAND_LIBRARY.matches_file(&anland_library),
            "Anland KWin overlay does not match the pinned Portal asset"
        );
    }
    let drmshim = fs_root.join("usr/local/lib/portal/drmshim.so");
    anyhow::ensure!(
        fs::read(&drmshim)
            .map(|bytes| bytes == DRMSHIM_BINARY)
            .unwrap_or(false),
        "Portal drmshim is missing or corrupt"
    );
    for relative in [
        "usr/local/lib/localdesktop-crash-handler.so",
        "usr/local/bin/portal-ibus-engine",
        "usr/local/lib/portal/input-method-env.sh",
        "usr/local/lib/portal/input-method-choice.sh",
        "usr/local/bin/portal-ibus-lazy",
        "usr/share/ibus/component/portal.xml",
        "usr/share/applications/portal-ime.desktop",
    ] {
        anyhow::ensure!(
            fs_root.join(relative).is_file(),
            "Required Anland session integration is missing: {relative}"
        );
    }
    Ok(())
}

pub(super) fn publish_repair_snapshot(
    registration: &SetupRegistration,
    snapshot: ProvisioningSnapshot,
) {
    if let Ok(mut coordinator) = anland_repair_coordinator().lock() {
        coordinator.snapshot = snapshot.clone();
    }
    if let Some(android_app) = registration.android_app() {
        let (status, _) = anland_repair_ui_snapshot();
        crate::android::utils::compose_overlay::publish_anland_repair_state(
            &android_app,
            status,
            &snapshot,
        );
    }
}

fn publish_repair_success(registration: &SetupRegistration) {
    PREPARED_ANLAND_LAUNCH.store(true, Ordering::Release);
    if let Ok(mut coordinator) = anland_repair_coordinator().lock() {
        coordinator.state = AnlandRepairState::Complete;
        coordinator.result = Some(AnlandRepairResult::Succeeded);
    }
    // Do not publish ProvisioningPhase::Complete here. The Debian install
    // marker is intentionally unchanged by modern-runtime repair; this is a
    // graphics-repair result, not a second installation commit.
    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Finalising,
            99,
            "Anland graphics ready. Restarting the desktop…",
        ),
    );
    diagnostics::host_event(
        "anland-repair-complete",
        "targeted graphics repair committed",
    );
    crate::android::utils::webview_handoff::wake_event_loop();
}

fn run_anland_repair_inner(registration: &SetupRegistration) -> anyhow::Result<()> {
    let distro = crate::core::config::active_distro();
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let root = &rootfs();
    let initial_classification = artifact.classify_runtime(root);
    anyhow::ensure!(
        initial_classification.is_trusted_recovery(),
        "explicit Anland repair requires an existing Portal completion marker (found {initial_classification:?})"
    );

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Preparing,
            70,
            "Preparing targeted Anland graphics repair…",
        ),
    );
    // The worker, rather than a JNI/UI caller, owns the bounded stop/reap so
    // an explicit repair action never blocks the Android main thread.
    crate::android::guest::launch::stop();

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            73,
            "Enabling the Anland renderer…",
        ),
    );
    crate::android::anland::force_anland_renderer()?;

    if distro.uses_host_mesa_layer() {
        publish_repair_snapshot(
            registration,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                76,
                "Checking Portal's Mesa/KGSL graphics layer…",
            ),
        );
        if super::mesa_layer::is_provisioned() {
            diagnostics::host_event("anland-repair", "Mesa KGSL layer already provisioned");
            publish_repair_snapshot(
                registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    82,
                    "Mesa/KGSL layer is already ready.",
                ),
            );
        } else {
            let progress_registration = registration.clone();
            super::mesa_layer::provision_with_progress(move |message| {
                diagnostics::host_event("mesa-provisioning", &message);
                let display_message = if message.starts_with("Mesa layer unavailable:")
                    || message.to_ascii_lowercase().contains("failed")
                {
                    "Preparing Portal graphics…".to_string()
                } else {
                    message
                };
                publish_repair_snapshot(
                    &progress_registration,
                    ProvisioningSnapshot::update(
                        ProvisioningPhase::Configuring,
                        82,
                        display_message,
                    ),
                );
            })?;
        }
    }

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            88,
            "Refreshing Anland session integration…",
        ),
    );
    // This scoped helper writes only Portal-owned runtime assets. In
    // particular it does not call the broad normal-launch sync that edits
    // Plasma defaults, package metadata, or files in the user's home.
    sync_anland_required_session_files(root, 1)?;

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Finalising,
            96,
            "Verifying Anland graphics and Firefox acceleration…",
        ),
    );
    validate_anland_repair_state(root)?;

    // A legacy two-line Portal marker is already an installed runtime. Once
    // the targeted repair has succeeded, upgrade only that marker to the
    // modern durable form so the normal committed handoff can use it. The
    // Debian tree itself is never reprovisioned or replaced.
    if initial_classification == crate::core::provisioning::RuntimeClassification::LegacyPortal {
        artifact.mark_installation_complete(root)?;
        anyhow::ensure!(
            artifact.is_bootable(root),
            "legacy Portal marker did not migrate after Anland repair"
        );
    } else {
        artifact.validate_compatible(root)?;
    }
    validate_anland_repair_state(root)?;
    Ok(())
}

fn run_anland_repair(registration: SetupRegistration) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_anland_repair_inner(&registration)
    }));
    match result {
        Ok(Ok(())) => publish_repair_success(&registration),
        Ok(Err(error)) => publish_repair_failure(&registration, format!("{error:#}")),
        Err(payload) => publish_repair_failure(&registration, panic_text(payload.as_ref())),
    }
}

/// Start or attach to the one explicit existing-install Anland repair.
///
/// This is intentionally a native action rather than a Compose coroutine.
/// It is accepted only for a currently marked Portal runtime, never invokes
/// Debian provisioning/extraction, and leaves the installation coordinator
/// and completion marker alone. A caller may invoke it again after a consumed
/// failure/result; while the worker is active all callers attach to it.
/// Whether the explicit Anland repair owns the guest right now.
pub fn anland_repair_running() -> bool {
    anland_repair_coordinator()
        .lock()
        .map(|coordinator| {
            coordinator.state == AnlandRepairState::Running || coordinator.result.is_some()
        })
        .unwrap_or(true)
}

pub fn repair_enable_anland() -> bool {
    if crate::android::workspace_switch::in_progress() {
        log::warn!("Ignoring Anland repair while a workspace switch runs");
        return false;
    }
    let registration = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            log::warn!("Ignoring Anland repair while Portal installation is running");
            return false;
        }
        let Some(registration) = coordinator.registration.clone() else {
            log::warn!("Ignoring Anland repair because native setup registration is unavailable");
            return false;
        };
        let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
        let classification = artifact.classify_runtime(&rootfs());
        if !classification.is_trusted_recovery() {
            log::warn!(
                "Ignoring Anland repair because the runtime is not a completed Portal install: {classification:?}"
            );
            return false;
        }
        registration
    };

    let (start, snapshot) = {
        let Ok(mut coordinator) = anland_repair_coordinator().lock() else {
            return false;
        };
        if coordinator.state == AnlandRepairState::Running || coordinator.result.is_some() {
            (false, coordinator.snapshot.clone())
        } else {
            coordinator.state = AnlandRepairState::Running;
            coordinator.snapshot = ProvisioningSnapshot::update(
                ProvisioningPhase::Preparing,
                70,
                "Preparing targeted Anland graphics repair…",
            );
            (true, coordinator.snapshot.clone())
        }
    };

    publish_repair_snapshot(&registration, snapshot);
    if !start {
        return true;
    }

    let worker_registration = registration.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        thread::spawn(move || run_anland_repair(worker_registration))
    })) {
        Ok(_) => true,
        Err(payload) => {
            publish_repair_failure(&registration, panic_text(payload.as_ref()));
            false
        }
    }
}

/// Consume the completion edge of the explicit repair operation. The result
/// is consumed only by the event-loop owner; the coordinator state remains
/// Complete/Failed so a later explicit request can retry after this edge.
pub fn take_anland_repair_result() -> Option<AnlandRepairResult> {
    anland_repair_coordinator()
        .lock()
        .ok()
        .and_then(|mut coordinator| coordinator.result.take())
}

/// Rebind a recreated Activity to an existing repair worker before the normal
/// completed-runtime path can synchronously replay setup. The worker keeps its
/// original registration handle, so the handle is rebound in place rather than
/// replaced underneath it. A pending result is included too: the event-loop
/// owner still consumes that result and performs the single Wayland handoff.
pub(super) fn attach_to_anland_repair(
    registration: &SetupRegistration,
    progress: &Arc<Mutex<u16>>,
) -> Option<ProvisioningSnapshot> {
    let snapshot = anland_repair_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| {
            if coordinator.state == AnlandRepairState::Running || coordinator.result.is_some() {
                Some(coordinator.snapshot.clone())
            } else {
                None
            }
        })?;
    let active_registration = setup_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| coordinator.registration.clone())?;
    active_registration.rebind_from(registration);
    if let Ok(mut current) = progress.lock() {
        *current = snapshot.progress;
    }
    publish_repair_snapshot(&active_registration, snapshot.clone());
    Some(snapshot)
}
