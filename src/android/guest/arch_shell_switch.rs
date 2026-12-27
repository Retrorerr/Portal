//! Changing the Arch desktop from Portal's settings.

use super::{
    arch_aur::{aur_setup_busy, publish_workspace_settings_state},
    arch_modules::{install_arch_modules, run_shell_setup},
    assets::GuestAssets,
    optional_apps::{queue_busy, root, SetupAppsProgress},
};
use crate::{
    android::{diagnostics, utils::compose_overlay},
    core::arch_shell::{active_arch_shell, ArchDesktopShell},
};
use std::{
    sync::{Arc, Mutex, OnceLock},
    thread,
};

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
    arch_shell_state().lock().is_ok_and(|st| st.busy)
}

/// JSON snapshot of Arch desktop shell availability, active/installed shells,
/// and any switch currently in progress for the Veil Shell card.
pub fn arch_shell_state_json() -> String {
    let fs_root = root();
    let distro = crate::core::config::active_distro();
    let available = distro == crate::core::distro::GuestDistro::ArchArm
        && crate::core::provisioning::RuntimeArtifact::is_installed(&fs_root);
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
    let (switching, progress, message, error) =
        arch_shell_state()
            .lock()
            .map_or((None, 0, String::new(), None), |st| {
                (
                    st.target.map(ArchDesktopShell::id),
                    st.progress,
                    st.message.clone(),
                    st.error.clone(),
                )
            });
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
        || !crate::core::provisioning::RuntimeArtifact::is_installed(&fs_root)
    {
        return false;
    }
    let blocker: Option<&str> = if crate::android::guest::system_updates::update_in_progress() {
        Some("Wait for the system update to finish first.")
    } else if crate::android::workspace_switch::in_progress() {
        Some("Wait for the workspace switch to finish first.")
    } else if crate::android::guest::anland_repair::anland_repair_running() {
        Some("Wait for the graphics repair to finish first.")
    } else if crate::android::guest::desktop_account::rename_busy() {
        Some("Wait for the username change to finish first.")
    } else if aur_setup_busy() {
        Some("Wait for AUR setup to finish first.")
    } else if queue_busy() {
        Some("Wait for optional app installs to finish first.")
    } else if super::snapshots::busy() {
        Some("Wait for the backup or snapshot to finish first.")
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
        let apt = crate::android::guest::system_updates::apt_lock();
        let fs_root = root();
        GuestAssets::install(
            &fs_root,
            super::session_files::sync_arch_shell_setup_scripts,
        )?;
        let needs_install = !target.is_installed(&fs_root);
        let had_plasma = crate::core::distro::arch_has_plasma(&fs_root);
        super::snapshots::before_change(&|done| {
            update_arch_shell_progress(4, format!("Saving a snapshot… {:.0}%", done * 100.0));
        });
        if needs_install {
            let progress: SetupAppsProgress = Arc::new(|frac, msg| {
                let pct = (4.0 + frac.clamp(0.0, 1.0) * 84.0).round() as u16;
                update_arch_shell_progress(pct, msg);
            });
            let installed = install_arch_modules(false, Some(target), 0, progress);
            // Plasma may be in place even when the shell on top of it failed.
            if !had_plasma && crate::core::distro::arch_has_plasma(&fs_root) {
                crate::android::guest::user_config::sync_initial_plasma_defaults(&fs_root)?;
            }
            installed?;
        } else {
            update_arch_shell_progress(35, format!("Configuring {}…", target.display_name()));
            run_shell_setup(target, |_, _| {})?;
        }
        drop(apt);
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

/// Tells the setup screen and the shell picker that setup used the fallback.
pub(super) fn note_arch_shell_fallback(wanted: ArchDesktopShell, used: ArchDesktopShell) {
    if let Ok(mut state) = arch_shell_state().lock() {
        state.error = Some(format!(
            "{} couldn't be installed, so Portal set up {}. You can switch in Portal's settings.",
            wanted.display_name(),
            used.display_name()
        ));
    }
    publish_arch_shell_state();
}

/// JNI: current Arch desktop shell state as JSON for the Veil Shell card.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeArchShellState(
    env: jni::JNIEnv<'_>,
    _class: jni::objects::JObject<'_>,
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
    mut env: jni::JNIEnv<'_>,
    _class: jni::objects::JObject<'_>,
    shell_id: jni::objects::JString<'_>,
) -> jni::sys::jboolean {
    let Ok(id) = env.get_string(&shell_id) else {
        let _ = env.exception_clear();
        return 0;
    };
    let id = id.to_string_lossy().into_owned();
    u8::from(request_arch_shell_switch(&id))
}
