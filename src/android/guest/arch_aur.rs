//! Setting up the AUR tools, and the state of the Workspace settings page.

use super::{
    arch_modules::install_arch_modules,
    arch_shell_switch::shell_switch_busy,
    optional_apps::{queue_busy, root, SetupAppsProgress},
};
use crate::{
    android::{diagnostics, utils::compose_overlay},
    core::optional_apps::installed_pacman_packages,
};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    thread,
};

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
    arch_aur_state().lock().is_ok_and(|st| st.busy)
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
        || !crate::core::provisioning::RuntimeArtifact::is_installed(&fs_root)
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
    } else if crate::android::guest::anland_repair::anland_repair_running() {
        Some("Wait for the graphics repair to finish first.")
    } else if crate::android::guest::desktop_account::rename_busy() {
        Some("Wait for the username change to finish first.")
    } else if shell_switch_busy() {
        Some("Wait for the desktop shell switch to finish first.")
    } else if queue_busy() {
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
        "Setting up AUR…".clone_into(&mut st.message);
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
    let bootable = crate::core::provisioning::RuntimeArtifact::is_installed(&fs_root);
    let is_arch = distro == crate::core::distro::GuestDistro::ArchArm && bootable;
    let aur_installed = if is_arch {
        is_arch_aur_installed(&fs_root)
    } else {
        false
    };
    let (aur_busy, aur_progress, aur_message, aur_error) = arch_aur_state()
        .lock()
        .map_or((false, 0, String::new(), None), |st| {
            (st.busy, st.progress, st.message.clone(), st.error.clone())
        });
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
    env: jni::JNIEnv<'_>,
    _class: jni::objects::JObject<'_>,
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

/// JNI: install Arch AUR tooling (`base-devel`, `git`, `yay`) on the active
/// Arch workspace while the desktop keeps running.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeSetupArchAur(
    _env: jni::JNIEnv<'_>,
    _class: jni::objects::JObject<'_>,
) -> jni::sys::jboolean {
    u8::from(request_arch_aur_setup())
}
