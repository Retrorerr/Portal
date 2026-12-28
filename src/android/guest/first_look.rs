//! The first desktop session, which applies the appearance, scale and
//! launchers chosen in setup before the system counts as installed.

use super::{
    assets::normalize_guest_text,
    setup::{
        deferred_optional_app_ids, fail_initial_preferences_handoff, load_persisted_install_plan,
        prepare_compatibility_renderer_retry, publish_snapshot, resolve_initial_appearance,
        restore_accelerated_renderer, setup_coordinator, setup_failure, InitialPreferencesHandoff,
        SetupRegistration,
    },
    user_config::chroot_home_dir,
};
use crate::core::setup_failure::SetupFailure;
use crate::{
    android::{diagnostics, utils::application_context::get_application_context},
    core::{
        config::rootfs,
        install_plan::{
            validate_initial_setup_proof_for_shell, AppliedAppearance, InstallPlan,
            InstallPlanState, OptionalApp,
        },
        provisioning::{InstallOperationState, ProvisioningPhase, ProvisioningSnapshot},
    },
};
use anyhow::Context;
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use winit::platform::android::activity::AndroidApp;

const INITIAL_APPEARANCE_PLAN: &str = "var/lib/localdesktop/initial-setup-plan-v2";

const INITIAL_APPEARANCE_PROOF: &str = ".local/state/localdesktop/initial-setup-proof-v2";

/// How long the desktop may take to appear. The session's own start limit
/// (`localdesktop-startplasma.sh`, at most 300 s after its audio wait) reports
/// a failed start before this.
const DESKTOP_START_TIMEOUT: Duration = Duration::from_secs(360);

/// How long a desktop that is on screen gets to prove the chosen appearance
/// and scale, past the 180 s the guest helper keeps trying for.
const INITIAL_APPEARANCE_HANDOFF_TIMEOUT: Duration = Duration::from_secs(270);

/// Written once the desktop's first frame has been on screen.
const DESKTOP_READY: &str = "var/lib/localdesktop/session/plasma-ready";

/// Kept while Android gives Portal no window to draw the desktop in.
const DISPLAY_PAUSED: &str = "var/lib/localdesktop/session/display-paused";

const INITIAL_APPEARANCE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// One-time first-run Plasma color scheme and `KScreen` scale applicator. The
/// autostart entry is inert when native setup has no pending plan or has
/// already accepted the matching attempt-bound proof.
const INITIAL_APPEARANCE_HELPER: &str =
    include_str!("../../../assets/localdesktop-apply-initial-appearance.py");

const INITIAL_APPEARANCE_AUTOSTART: &str =
    include_str!("../../../assets/localdesktop-initial-appearance.desktop");

/// How long the event loop gets to stop a failed provisional session.
const PROVISIONAL_RETIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// Stage the initial-appearance autostart only for a newly accepted install
/// plan. This must not be part of normal session asset synchronization: an
/// already bootable desktop owns its appearance and display configuration.
fn stage_initial_appearance_helper(fs_root: &Path) -> anyhow::Result<()> {
    let completion_marker = fs_root.join(".portal-runtime-complete");
    match fs::symlink_metadata(&completion_marker) {
        Ok(_) => {
            anyhow::bail!("Refusing to stage initial-appearance setup into a completed runtime")
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    stage_initial_appearance_asset(
        fs_root,
        "usr/local/bin/localdesktop-apply-initial-appearance",
        normalize_guest_text(INITIAL_APPEARANCE_HELPER).as_bytes(),
        0o755,
    )?;
    stage_initial_appearance_asset(
        fs_root,
        "etc/xdg/autostart/localdesktop-initial-appearance.desktop",
        normalize_guest_text(INITIAL_APPEARANCE_AUTOSTART).as_bytes(),
        0o644,
    )
}

fn stage_initial_appearance_asset(
    fs_root: &Path,
    relative_path: &str,
    contents: &[u8],
    mode: u32,
) -> anyhow::Result<()> {
    let path = fs_root.join(relative_path);
    let parent = path
        .parent()
        .context("Initial-appearance asset has no parent directory")?;
    fs::create_dir_all(parent).context("Could not create initial-appearance asset directory")?;
    let parent_metadata = fs::symlink_metadata(parent)
        .context("Could not inspect initial-appearance asset directory")?;
    anyhow::ensure!(
        parent_metadata.is_dir() && !parent_metadata.file_type().is_symlink(),
        "Initial-appearance asset directory is not a real directory"
    );

    let temporary = path.with_extension("portal-tmp");
    let write_result = (|| -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temporary)
            .context("Could not create staged initial-appearance asset")?;
        file.write_all(contents)
            .context("Could not write staged initial-appearance asset")?;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))
            .context("Could not set staged initial-appearance asset permissions")?;
        file.sync_all()
            .context("Could not sync staged initial-appearance asset")?;
        drop(file);
        fs::rename(&temporary, &path).context("Could not install initial-appearance asset")?;
        if mode & 0o111 != 0 {
            if let Some(name) = path.file_name() {
                let sidecar =
                    parent.join(format!(".proot-meta-file.{}.meta", name.to_string_lossy()));
                let _ = fs::remove_file(sidecar);
            }
        }
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .context("Could not sync initial-appearance asset directory")?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result?;
    Ok(())
}

fn initial_appearance_proof_path(root: &Path) -> PathBuf {
    let username = get_application_context().local_config.user.username;
    chroot_home_dir(root, &username).join(INITIAL_APPEARANCE_PROOF)
}

/// The selected apps the first session pins to the panel. One setup handed
/// to the app manager, or one without its desktop entry, has no launcher to
/// pin yet and must not hold up the handoff.
fn initial_launcher_apps(root: &Path, plan: &InstallPlan) -> Vec<OptionalApp> {
    let distro = crate::core::config::active_distro();
    let deferred = deferred_optional_app_ids();
    let applications = root.join("usr/share/applications");
    plan.selected_apps()
        .iter()
        .copied()
        .filter(|app| {
            let skipped = if deferred.iter().any(|id| id == app.id()) {
                Some("deferred to the app manager")
            } else if fs::symlink_metadata(applications.join(app.desktop_file_id_for(distro)))
                .is_err()
            {
                Some("desktop entry missing")
            } else {
                None
            };
            if let Some(reason) = skipped {
                log::warn!("First-run panel launchers skip {}: {reason}", app.id());
            }
            skipped.is_none()
        })
        .collect()
}

fn prepare_initial_preferences_handoff(
    root: &Path,
    android_app: &AndroidApp,
    plan: &InstallPlan,
) -> anyhow::Result<(AppliedAppearance, String, Vec<OptionalApp>)> {
    let appearance = resolve_initial_appearance(android_app, plan)?;
    let fingerprint = plan.fingerprint()?;
    let scale = plan.initial_output_scale_string();
    anyhow::ensure!(
        plan.initial_output_scale().is_finite()
            && plan.initial_output_scale() > 0.0
            && plan.initial_output_scale() <= 5.0,
        "Accepted initial output scale is outside KWin's supported range"
    );
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let attempt_id = format!("{}-{nonce}", process::id());
    let proof_path = initial_appearance_proof_path(root);
    remove_guest_file(&proof_path, false)?;
    let launcher_apps = initial_launcher_apps(root, plan);
    let app_ids = launcher_apps
        .iter()
        .map(|app| app.id())
        .collect::<Vec<_>>()
        .join(",");
    let payload = format!(
        "version=2\nfingerprint={fingerprint}\nattempt_id={attempt_id}\nappearance={}\nscale={scale}\napp_ids={app_ids}\n",
        match appearance {
            AppliedAppearance::Dark => "dark",
            AppliedAppearance::Light => "light",
        }
    );
    crate::core::guest_file::replace_if_changed(
        &root.join(INITIAL_APPEARANCE_PLAN),
        payload.as_bytes(),
        0o644,
    )
    .context("Could not write the first-start preferences")?;
    Ok((appearance, attempt_id, launcher_apps))
}

fn read_appearance_proof(path: &Path) -> anyhow::Result<Option<String>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("Could not inspect initial appearance proof"),
    };
    anyhow::ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Initial appearance proof is not a regular file"
    );
    let file = fs::File::open(path).context("Could not read initial appearance proof")?;
    let mut bytes = Vec::new();
    file.take(8 * 1024 + 1)
        .read_to_end(&mut bytes)
        .context("Could not read initial appearance proof")?;
    anyhow::ensure!(
        bytes.len() <= 8 * 1024,
        "Initial appearance proof exceeds the supported size"
    );
    let contents = String::from_utf8(bytes).context("Initial appearance proof is not UTF-8")?;
    Ok(Some(contents))
}

fn is_alternate_desktop_shell(root: &Path) -> bool {
    if crate::core::distro::os_release_is_omarchy(root) {
        return true;
    }
    let choice = fs::read_to_string(root.join("var/lib/localdesktop/desktop-shell"))
        .map_or_default(|s| s.trim().to_owned());
    crate::core::arch_shell::ArchDesktopShell::from_id(&choice).is_some_and(|shell| {
        shell != crate::core::arch_shell::ArchDesktopShell::Plasma && shell.is_installed(root)
    })
}

fn verify_initial_preferences_proof(
    root: &Path,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
) -> anyhow::Result<bool> {
    let Some(contents) = read_appearance_proof(&initial_appearance_proof_path(root))? else {
        return Ok(false);
    };
    validate_initial_setup_proof_for_shell(
        &contents,
        plan,
        launcher_apps,
        appearance,
        attempt_id,
        crate::core::config::active_distro(),
        !is_alternate_desktop_shell(root),
    )?;
    Ok(true)
}

fn wait_for_initial_preferences_proof(
    root: &Path,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
) -> anyhow::Result<()> {
    // The clock runs only while a launched Plasma has a window: while the
    // user is away nothing can be shown, and the handoff simply waits for them
    // to come back.
    let mut starting = Duration::ZERO;
    let mut shown = Duration::ZERO;
    let mut last = Instant::now();
    loop {
        let elapsed = last.elapsed();
        last = Instant::now();
        let handoff = setup_coordinator()
            .lock()
            .map(|coordinator| coordinator.initial_preferences_handoff.clone())
            .map_err(|_| anyhow::anyhow!("Initial-preferences handoff state is unavailable"))?;
        match &handoff {
            InitialPreferencesHandoff::Failed(reason) => {
                anyhow::bail!("The first desktop start failed: {reason}");
            }
            InitialPreferencesHandoff::Pending(active)
            | InitialPreferencesHandoff::Launched(active)
                if active == plan => {}
            InitialPreferencesHandoff::Proven(active) if active == plan => return Ok(()),
            _ => anyhow::bail!("Initial-preferences handoff ended before proof was accepted"),
        }
        if matches!(&handoff, InitialPreferencesHandoff::Launched(_))
            && verify_initial_preferences_proof(root, plan, launcher_apps, appearance, attempt_id)?
        {
            let mut coordinator = setup_coordinator()
                .lock()
                .map_err(|_| anyhow::anyhow!("Initial-preferences handoff state is unavailable"))?;
            match &coordinator.initial_preferences_handoff {
                InitialPreferencesHandoff::Launched(active) if active == plan => {
                    coordinator.initial_preferences_handoff =
                        InitialPreferencesHandoff::Proven(plan.clone());
                    return Ok(());
                }
                InitialPreferencesHandoff::Failed(reason) => {
                    anyhow::bail!("The first desktop start failed: {reason}");
                }
                _ => anyhow::bail!("Initial-preferences proof arrived for an inactive plan"),
            }
        }
        if matches!(&handoff, InitialPreferencesHandoff::Launched(_))
            && !root.join(DISPLAY_PAUSED).exists()
        {
            if root.join(DESKTOP_READY).exists() {
                shown += elapsed;
            } else {
                starting += elapsed;
            }
        }
        if starting >= DESKTOP_START_TIMEOUT {
            anyhow::bail!("Timed out waiting for the first desktop to appear");
        }
        if shown >= INITIAL_APPEARANCE_HANDOFF_TIMEOUT {
            return accept_unproven_desktop(plan);
        }
        thread::sleep(INITIAL_APPEARANCE_POLL_INTERVAL);
    }
}

/// The desktop runs and has been on screen, so setup is done, even though the
/// guest helper could not confirm the appearance, scale or panel launchers.
/// Failing here would keep the user from a working desktop, and blaming the
/// renderer would take the GPU from a device that just used it.
fn accept_unproven_desktop(plan: &InstallPlan) -> anyhow::Result<()> {
    let mut coordinator = setup_coordinator()
        .lock()
        .map_err(|_| anyhow::anyhow!("Initial-preferences handoff state is unavailable"))?;
    match &coordinator.initial_preferences_handoff {
        InitialPreferencesHandoff::Launched(active) if active == plan => {
            coordinator.initial_preferences_handoff =
                InitialPreferencesHandoff::Proven(plan.clone());
        }
        InitialPreferencesHandoff::Failed(reason) => {
            anyhow::bail!("The first desktop start failed: {reason}");
        }
        _ => anyhow::bail!("The first desktop ended before it was accepted"),
    }
    drop(coordinator);
    log::warn!("The first desktop runs, but its appearance and scale were not confirmed");
    diagnostics::host_event("setup-preferences-unproven", "desktop kept as it is");
    Ok(())
}

pub(super) fn apply_initial_preferences_before_commit(
    registration: &SetupRegistration,
    android_app: &AndroidApp,
    plan: &InstallPlan,
) -> Result<(), SetupFailure> {
    let failure = |error: anyhow::Error| setup_failure(12, "initial-preferences", &error);
    let root = &rootfs();
    stage_initial_appearance_helper(root).map_err(failure)?;
    if let Err(error) = run_provisional_handoff(
        registration,
        android_app,
        plan,
        "Applying the selected appearance, display size, and panel shortcuts…",
    ) {
        // The accelerated renderer is the part of the first session that
        // depends on this device's GPU and drivers. When it was in use, the
        // session gets one more try on the QPainter compatibility renderer,
        // which runs on any device, before setup asks the user for help.
        if !prepare_compatibility_renderer_retry(registration, plan, &error) {
            return Err(failure(error));
        }
        if let Err(retry_error) = run_provisional_handoff(
            registration,
            android_app,
            plan,
            "Starting the desktop with compatibility graphics…",
        ) {
            // The renderer was not what stopped setup, so the next try
            // starts accelerated again.
            if retire_provisional_session(&format!("{retry_error:#}")) {
                restore_accelerated_renderer();
            }
            return Err(failure(retry_error));
        }
        diagnostics::host_event(
            "setup-renderer-fallback",
            "first session proven on the QPainter compatibility renderer",
        );
    }
    // The helper remains installed but has nothing to apply after this point.
    // Remove both staged files before the durable runtime marker is written.
    remove_guest_file(&root.join(INITIAL_APPEARANCE_PLAN), true)
        .and_then(|()| remove_guest_file(&initial_appearance_proof_path(root), false))
        .map_err(failure)?;
    Ok(())
}

/// One provisional Plasma session: stage this attempt's plan for the guest
/// helper, hand the window to Plasma and wait for the helper's proof.
fn run_provisional_handoff(
    registration: &SetupRegistration,
    android_app: &AndroidApp,
    plan: &InstallPlan,
    message: &str,
) -> anyhow::Result<()> {
    let root = &rootfs();
    let (appearance, attempt_id, launcher_apps) =
        prepare_initial_preferences_handoff(root, android_app, plan)?;
    {
        let mut coordinator = setup_coordinator()
            .lock()
            .map_err(|_| anyhow::anyhow!("setup coordinator lock is poisoned"))?;
        anyhow::ensure!(
            coordinator.state == InstallOperationState::Running
                && coordinator.install_plan.as_ref() == Some(plan),
            "Accepted install plan changed before provisional Plasma handoff"
        );
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Pending(plan.clone());
        coordinator.pending_initial_preferences_failure = None;
    }
    publish_snapshot(
        registration,
        ProvisioningSnapshot::update(ProvisioningPhase::Finalising, 99, message),
    );
    let android_app = registration
        .android_app()
        .context("Android activity binding is unavailable")?;
    crate::android::utils::webview_handoff::request_initial_preferences_handoff(android_app);
    wait_for_initial_preferences_proof(root, plan, &launcher_apps, appearance, &attempt_id)
}

/// Stop a failed provisional session the way a failed launch is stopped,
/// then wait for the event loop to put the setup screen back. A failed
/// launch has already been reported; a proof that never came has not, and
/// its session is still running.
pub(super) fn retire_provisional_session(reason: &str) -> bool {
    fail_initial_preferences_handoff(reason);
    let deadline = Instant::now() + PROVISIONAL_RETIRE_TIMEOUT;
    loop {
        let consumed = setup_coordinator()
            .lock()
            .is_ok_and(|coordinator| coordinator.pending_initial_preferences_failure.is_none());
        if consumed && !crate::android::guest::launch::is_running() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(INITIAL_APPEARANCE_POLL_INTERVAL);
    }
}

/// Whether the setup worker has finished all guest stages and is waiting for
/// the provisional Plasma session to prove this exact persisted plan.
pub(super) fn can_launch_pending_initial_preferences(root: &Path) -> bool {
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    if crate::core::provisioning::RuntimeArtifact::is_installed(root)
        || artifact.classify_runtime(root)
            != crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
    {
        return false;
    }
    let Ok(Some(record)) = load_persisted_install_plan() else {
        return false;
    };
    if record.state() != InstallPlanState::InProgress {
        return false;
    }
    setup_coordinator().lock().is_ok_and(|coordinator| {
        coordinator.state == InstallOperationState::Running
            && coordinator.install_plan.as_ref() == Some(record.plan())
            && matches!(
                &coordinator.initial_preferences_handoff,
                InitialPreferencesHandoff::Pending(plan)
                    | InitialPreferencesHandoff::Launched(plan)
                    if plan == record.plan()
            )
    })
}

fn remove_guest_file(path: &Path, required: bool) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "Refusing to remove a non-regular initial-preferences file"
            );
            fs::remove_file(path).context("Could not remove initial-preferences file")
        }
        Err(error) if error.kind() == ErrorKind::NotFound && !required => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Err(error).context("Required initial-preferences file is missing")
        }
        Err(error) => Err(error).context("Could not inspect initial-preferences file"),
    }
}
