//! Manage Portal's desktop Linux user account:
//! - Restore the configured login if KDE's Users page renamed it outside Portal.
//! - Freely rename the Linux login, primary group, GECOS display name, and
//!   `/home/<user>` directory from Workspace Settings, then restart the desktop
//!   session cleanly behind the veil.

use crate::android::diagnostics;
use crate::android::runtime::guest::GuestRuntime;
use crate::core::{
    config::rootfs,
    desktop_account::{
        active_desktop_user, check_username_available, desktop_home_guest, find_gid_1000_group,
        find_uid_1000_account, read_current_account, renamed_desktop_login, validate_username,
        DesktopAccount, RenameIntent, ValidatedUsername, DESKTOP_USER_RENAME_INTENT_REL,
    },
    runtime::ProcessSpec,
};
use anyhow::ensure;
use std::{
    fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{Mutex, OnceLock},
    thread,
};

#[derive(Default)]
struct RenameState {
    busy: bool,
    target: Option<String>,
    progress: u16,
    message: String,
    error: Option<String>,
}

static RENAME_STATE: OnceLock<Mutex<RenameState>> = OnceLock::new();

fn rename_state() -> &'static Mutex<RenameState> {
    RENAME_STATE.get_or_init(|| Mutex::new(RenameState::default()))
}

/// Whether a Linux username rename is currently running.
pub fn rename_busy() -> bool {
    rename_state().lock().is_ok_and(|st| st.busy)
}

/// Current snapshot for the Workspace Settings UI state JSON.
pub struct UserAccountSnapshot {
    pub account: DesktopAccount,
    pub busy: bool,
    pub target: Option<String>,
    pub progress: u16,
    pub message: String,
    pub error: Option<String>,
}

pub fn ui_snapshot() -> UserAccountSnapshot {
    let fs_root = rootfs();
    let account = read_current_account(&fs_root);
    let (busy, target, progress, message, error) =
        rename_state()
            .lock()
            .map_or((false, None, 0, String::new(), None), |st| {
                (
                    st.busy,
                    st.target.clone(),
                    st.progress,
                    st.message.clone(),
                    st.error.clone(),
                )
            });
    UserAccountSnapshot {
        account,
        busy,
        target,
        progress,
        message,
        error,
    }
}

fn update_progress(progress: u16, message: impl Into<String>) {
    if let Ok(mut st) = rename_state().lock() {
        st.progress = st.progress.max(progress.min(100));
        st.message = message.into();
    }
    super::arch_aur::publish_workspace_settings_state();
}

/// Rename a login that KDE's Users page renamed back to the Portal-configured
/// desktop user. Does nothing when the account is intact or does not have that
/// exact shape.
pub fn restore_renamed_login(root: &Path) -> anyhow::Result<()> {
    resume_interrupted_rename(root);
    let expected_user = active_desktop_user(root);
    let expected_home = desktop_home_guest(&expected_user);
    let Some(login) = renamed_login(root, &expected_user, &expected_home) else {
        return Ok(());
    };
    log::warn!("The desktop login was renamed outside Portal; renaming it back to {expected_user}");
    // usermod renames the login in passwd, shadow and the group member
    // lists; the uid, primary group and home stay as they are.
    let command = r#"usermod_bin=$(command -v usermod || echo /usr/sbin/usermod); exec "$usermod_bin" --login "$PORTAL_EXPECTED_LOGIN" -- "$PORTAL_RENAMED_LOGIN""#;
    let output = GuestRuntime::new(root).execute(
        ProcessSpec::new(command)
            .with_env("PORTAL_EXPECTED_LOGIN", &expected_user)
            .with_env("PORTAL_RENAMED_LOGIN", &login),
        None,
        None,
    );
    ensure!(
        output.status.success(),
        "Portal couldn’t rename the Linux user back to {expected_user}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    ensure!(
        has_desktop_login(root, &expected_user, &expected_home),
        "The Linux user {expected_user} did not appear in /etc/passwd after renaming it back"
    );
    diagnostics::host_event(
        "desktop-account",
        &format!("renamed the Linux user back to {expected_user}; home and files unchanged"),
    );
    Ok(())
}

/// Request renaming the active workspace's Linux user from Workspace Settings.
/// Validates the name, stops the desktop behind the veil, performs the rename
/// (login, primary group, GECOS display name, and `/home/<user>`), persists the
/// choice, and restarts the desktop session cleanly.
pub fn request_rename_user(raw_name: &str) -> bool {
    let fs_root = rootfs();
    if !crate::core::provisioning::RuntimeArtifact::is_installed(&fs_root) {
        return false;
    }
    let validated = match validate_username(raw_name) {
        Ok(v) => v,
        Err(reason) => {
            set_refusal(reason);
            return false;
        }
    };
    let Some(passwd) = read_database(&fs_root.join("etc/passwd")) else {
        set_refusal("Portal couldn't read /etc/passwd for this workspace.");
        return false;
    };
    let Some(group) = read_database(&fs_root.join("etc/group")) else {
        set_refusal("Portal couldn't read /etc/group for this workspace.");
        return false;
    };
    if let Err(reason) = check_username_available(&passwd, &group, &validated.login) {
        set_refusal(reason);
        return false;
    }
    let Some(current) = find_uid_1000_account(&passwd) else {
        set_refusal("Portal couldn't find the UID 1000 desktop account.");
        return false;
    };
    if current.login == validated.login && current.display_name == validated.display_name {
        if let Ok(mut st) = rename_state().lock() {
            st.error = None;
        }
        super::arch_aur::publish_workspace_settings_state();
        return false;
    }
    let blocker: Option<&str> = if crate::android::guest::system_updates::update_in_progress() {
        Some("Wait for the system update to finish first.")
    } else if crate::android::workspace_switch::in_progress() {
        Some("Wait for the workspace switch to finish first.")
    } else if crate::android::guest::anland_repair::anland_repair_running() {
        Some("Wait for the graphics repair to finish first.")
    } else if super::arch_shell_switch::shell_switch_busy() {
        Some("Wait for the desktop shell switch to finish first.")
    } else if super::arch_aur::aur_setup_busy() {
        Some("Wait for AUR setup to finish first.")
    } else if crate::android::guest::optional_apps::is_busy() {
        Some("Wait for optional app installs to finish first.")
    } else if super::snapshots::busy() {
        Some("Wait for the backup or snapshot to finish first.")
    } else {
        None
    };
    {
        let Ok(mut st) = rename_state().lock() else {
            return false;
        };
        if st.busy {
            return false;
        }
        if let Some(reason) = blocker {
            st.error = Some(reason.to_owned());
            drop(st);
            super::arch_aur::publish_workspace_settings_state();
            return false;
        }
        st.busy = true;
        st.target = Some(validated.login.clone());
        st.progress = 8;
        "Stopping desktop session…".clone_into(&mut st.message);
        st.error = None;
    }
    super::arch_aur::publish_workspace_settings_state();
    diagnostics::host_event(
        "desktop-account",
        &format!("rename-start from={} to={}", current.login, validated.login),
    );
    let old_group = find_gid_1000_group(&group).unwrap_or_default();
    let spawned = thread::Builder::new()
        .name("desktop-user-rename".into())
        .spawn(move || run_rename_worker(current, old_group, validated));
    if let Err(error) = spawned {
        log::error!("desktop-account: could not spawn rename worker: {error}");
        if let Ok(mut st) = rename_state().lock() {
            st.busy = false;
            st.target = None;
            st.progress = 0;
            st.message.clear();
            st.error = Some("Portal couldn't start renaming the user.".into());
        }
        super::arch_aur::publish_workspace_settings_state();
        return false;
    }
    true
}

fn set_refusal(reason: &str) {
    if let Ok(mut st) = rename_state().lock() {
        st.error = Some(reason.to_owned());
    }
    super::arch_aur::publish_workspace_settings_state();
}

/// Rename UID 1000 from `$PORTAL_OLD_LOGIN` to `$PORTAL_NEW_LOGIN`: home
/// directory, login, GECOS, primary group, compatibility links and the
/// configured-login marker, which is written last. Every step checks where
/// an earlier, interrupted run got to, so running it again finishes the
/// same rename; a failure in a run that changed something puts back what
/// that run changed.
const GUEST_RENAME_SCRIPT: &str = r#"set -eu
old="$PORTAL_OLD_LOGIN"
new="$PORTAL_NEW_LOGIN"
gecos="$PORTAL_NEW_GECOS"
old_group="$PORTAL_OLD_GROUP"
old_home="$PORTAL_OLD_HOME"
new_home="/home/$new"
marker=/var/lib/localdesktop/desktop-user
usermod_bin=$(command -v usermod || echo /usr/sbin/usermod)
groupmod_bin=$(command -v groupmod || echo /usr/sbin/groupmod)

uid1000_login() { awk -F: '$3 == 1000 && $4 == 1000 { print $1; exit }' /etc/passwd; }
gid1000_group() { awk -F: '$3 == 1000 { print $1; exit }' /etc/group; }
name_taken() { awk -F: -v n="$2" '$1 == n { found = 1 } END { exit !found }' "$1"; }

moved=0
renamed=0
undo() {
    status=$?
    [ "$status" -eq 0 ] && return 0
    if [ "$renamed" = 1 ]; then
        "$usermod_bin" --login "$old" --home "$old_home" -- "$new" || true
    fi
    if [ "$moved" = 1 ] && [ -d "$new_home" ] && [ ! -L "$new_home" ]; then
        if [ -L "$old_home" ]; then rm -f "$old_home"; fi
        [ -e "$old_home" ] || mv "$new_home" "$old_home" || true
    fi
    exit "$status"
}
trap undo EXIT

if [ "$old" != "$new" ]; then
    if [ -d "$old_home" ] && [ ! -L "$old_home" ]; then
        if [ -L "$new_home" ]; then
            rm -f "$new_home"
        elif [ -e "$new_home" ]; then
            echo "Home directory $new_home already exists" >&2
            exit 1
        fi
        mv "$old_home" "$new_home"
        moved=1
    elif [ ! -d "$new_home" ] || [ -L "$new_home" ]; then
        echo "Current home directory $old_home is missing" >&2
        exit 1
    fi
    chown 1000:1000 "$new_home"

    current=$(uid1000_login)
    if [ "$current" = "$old" ]; then
        if name_taken /etc/passwd "$new"; then
            echo "The login $new is already used by another account" >&2
            exit 1
        fi
        "$usermod_bin" --login "$new" --home "$new_home" --comment "$gecos" -- "$old"
        renamed=1
    elif [ "$current" = "$new" ]; then
        "$usermod_bin" --home "$new_home" --comment "$gecos" -- "$new"
    else
        echo "UID 1000 is ${current:-missing}, not $old or $new" >&2
        exit 1
    fi

    group=$(gid1000_group)
    if [ -n "$group" ] && [ "$group" != "$new" ] && { [ "$group" = "$old_group" ] || [ "$group" = "$old" ]; } \
        && ! name_taken /etc/group "$new"; then
        "$groupmod_bin" --new-name "$new" -- "$group" || true
    fi

    # Paths saved under the old home keep working through links to the new one.
    for link in /home/*; do
        [ -L "$link" ] || continue
        target=$(readlink "$link" 2>/dev/null || true)
        if [ "$target" = "$old_home" ] || [ "$target" = "$old" ]; then
            ln -sfn "$new_home" "$link"
        fi
    done
    if [ ! -e "$old_home" ] && [ ! -L "$old_home" ]; then
        ln -s "$new_home" "$old_home"
    fi
    if [ "$new" != desktop ] && { [ ! -e /home/desktop ] || [ -L /home/desktop ]; }; then
        ln -sfn "$new_home" /home/desktop
    fi
    for cfg in "$new_home/.config/noctalia/config.toml" "$new_home/.local/share/konsole/Portal.profile"; do
        if [ -f "$cfg" ] && command -v python3 >/dev/null 2>&1; then
            python3 - "$cfg" "$old_home/" "$new_home/" <<'PY' || true
import pathlib, sys
p = pathlib.Path(sys.argv[1])
txt = p.read_text(encoding="utf-8", errors="replace")
updated = txt.replace(sys.argv[2], sys.argv[3])
if updated != txt:
    p.write_text(updated, encoding="utf-8")
PY
            chown 1000:1000 "$cfg" 2>/dev/null || true
        fi
    done
    rm -f /var/lib/localdesktop/desktop-nss-v1
else
    "$usermod_bin" --comment "$gecos" -- "$old"
fi
chmod 0644 /etc/passwd /etc/group 2>/dev/null || true
mkdir -p /var/lib/localdesktop
printf '%s\n' "$new" > "$marker.tmp"
chmod 0644 "$marker.tmp"
mv -f "$marker.tmp" "$marker"
trap - EXIT
"#;

fn run_rename_worker(current: DesktopAccount, old_group: String, validated: ValidatedUsername) {
    let intent = RenameIntent {
        old_login: current.login.clone(),
        old_display_name: current.display_name.clone(),
        old_home: current.home,
        old_group,
        new_login: validated.login.clone(),
        new_display_name: validated.display_name.clone(),
    };
    let outcome = std::panic::catch_unwind(|| -> anyhow::Result<()> {
        let active = crate::android::workspace_switch::begin_in_place_reconfigure(
            "desktop-account",
            &format!("user={}", validated.login),
        )
        .map_err(|reason| anyhow::anyhow!("{reason}"))?;

        let rename_result = (|| -> anyhow::Result<()> {
            let fs_root = rootfs();
            update_progress(38, format!("Renaming user to {}…", validated.display_name));
            write_rename_intent(&fs_root, &intent)?;
            let result = run_guest_rename(&fs_root, &intent);
            if result.is_ok() || !rename_started(&fs_root, &intent) {
                // Done, or the script put everything back: nothing to resume.
                let _ = fs::remove_file(fs_root.join(DESKTOP_USER_RENAME_INTENT_REL));
            }
            result?;
            update_progress(75, "Saving workspace configuration…");
            crate::android::utils::application_context::refresh_active_username();
            // Passwordless sudo and the shadow entry follow the new login.
            let _ = crate::core::guest_sudo::sync_sudo_access(&fs_root);
            update_progress(92, format!("Restarting session as {}…", validated.login));
            Ok(())
        })();

        // Always relaunch the desktop session so the user is never stranded.
        crate::android::workspace_switch::finish_in_place_reconfigure(active);
        rename_result
    })
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the user rename worker panicked")));

    match outcome {
        Ok(()) => {
            diagnostics::host_event(
                "desktop-account",
                &format!("rename-complete user={}", validated.login),
            );
            if let Ok(mut st) = rename_state().lock() {
                st.busy = false;
                st.target = None;
                st.progress = 100;
                st.message.clear();
                st.error = None;
            }
        }
        Err(error) => {
            let detail = format!("{error:#}");
            log::error!("desktop-account: rename failed: {detail}");
            diagnostics::host_event("desktop-account-failed", &detail);
            if let Ok(mut st) = rename_state().lock() {
                st.busy = false;
                st.target = None;
                st.progress = 0;
                st.message.clear();
                st.error = Some(detail);
            }
        }
    }
    super::arch_aur::publish_workspace_settings_state();
}

/// Run [`GUEST_RENAME_SCRIPT`] for `intent` and check the result.
fn run_guest_rename(fs_root: &Path, intent: &RenameIntent) -> anyhow::Result<()> {
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new(GUEST_RENAME_SCRIPT)
            .with_env("HOME", "/root")
            .with_env(
                "PATH",
                "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            )
            .with_env("PORTAL_OLD_LOGIN", &intent.old_login)
            .with_env("PORTAL_OLD_HOME", &intent.old_home)
            .with_env("PORTAL_OLD_GROUP", &intent.old_group)
            .with_env("PORTAL_NEW_LOGIN", &intent.new_login)
            .with_env("PORTAL_NEW_GECOS", &intent.new_display_name),
        None,
        None,
    );
    ensure!(
        output.status.success(),
        "Couldn't rename the Linux user: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let new_home = desktop_home_guest(&intent.new_login);
    ensure!(
        has_desktop_login(fs_root, &intent.new_login, &new_home),
        "The renamed user {} did not appear in /etc/passwd",
        intent.new_login
    );
    ensure!(
        active_desktop_user(fs_root) == intent.new_login,
        "Portal did not record {} as the desktop user",
        intent.new_login
    );
    Ok(())
}

/// Whether the guest already shows any part of `intent` (the home moved or
/// the login changed): an interrupted run that must be finished or undone,
/// as opposed to one that failed before touching anything.
fn rename_started(fs_root: &Path, intent: &RenameIntent) -> bool {
    if intent.old_login == intent.new_login {
        return false;
    }
    let old_home_dir = fs::symlink_metadata(fs_root.join(intent.old_home.trim_start_matches('/')))
        .is_ok_and(|meta| meta.is_dir());
    let login_changed = read_database(&fs_root.join("etc/passwd"))
        .and_then(|passwd| find_uid_1000_account(&passwd))
        .is_some_and(|account| account.login != intent.old_login);
    !old_home_dir || login_changed
}

fn write_rename_intent(fs_root: &Path, intent: &RenameIntent) -> anyhow::Result<()> {
    let path = fs_root.join(DESKTOP_USER_RENAME_INTENT_REL);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("portal-tmp");
    fs::write(&tmp, intent.to_text())?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Finish a rename that Portal was killed in the middle of, or undo it when
/// it cannot finish, before anything reads the account. Runs at launch with
/// no session up.
fn resume_interrupted_rename(root: &Path) {
    let path = root.join(DESKTOP_USER_RENAME_INTENT_REL);
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let Some(intent) = RenameIntent::parse(&text) else {
        log::warn!("desktop-account: ignoring an unreadable rename journal");
        let _ = fs::remove_file(&path);
        return;
    };
    diagnostics::host_event(
        "desktop-account",
        &format!(
            "rename-resume from={} to={}",
            intent.old_login, intent.new_login
        ),
    );
    let outcome = run_guest_rename(root, &intent).or_else(|forward| {
        log::error!("desktop-account: finishing the rename failed: {forward:#}");
        run_guest_rename(root, &intent.reversed())
            .map(|()| log::warn!("desktop-account: undid the interrupted rename"))
    });
    match outcome {
        Ok(()) => {
            let _ = crate::core::guest_sudo::sync_sudo_access(root);
            crate::android::utils::application_context::refresh_active_username();
        }
        Err(error) => {
            log::error!("desktop-account: the interrupted rename could not be finished or undone: {error:#}");
            diagnostics::host_event("desktop-account-failed", &format!("resume {error:#}"));
            // The journal is the only record of both names. While the account
            // is half renamed, the next launch tries again.
            if rename_started(root, &intent) {
                return;
            }
        }
    }
    let _ = fs::remove_file(&path);
}

fn renamed_login(root: &Path, expected_user: &str, expected_home: &str) -> Option<String> {
    let etc = root.join("etc");
    if !fs::symlink_metadata(&etc).ok()?.is_dir()
        || !fs::symlink_metadata(root.join(expected_home.trim_start_matches('/')))
            .ok()?
            .is_dir()
    {
        return None;
    }
    let passwd = read_database(&etc.join("passwd"))?;
    let group = read_database(&etc.join("group"))?;
    renamed_desktop_login(&passwd, &group, expected_user)
}

fn has_desktop_login(root: &Path, expected_user: &str, expected_home: &str) -> bool {
    read_database(&root.join("etc/passwd")).is_some_and(|passwd| {
        passwd.lines().any(|row| {
            let fields: Vec<&str> = row.split(':').collect();
            fields.first() == Some(&expected_user) && fields.get(5) == Some(&expected_home)
        })
    })
}

fn read_database(path: &Path) -> Option<String> {
    const LIMIT: u64 = 128 * 1024;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut contents = String::new();
    file.take(LIMIT + 1).read_to_string(&mut contents).ok()?;
    (contents.len() as u64 <= LIMIT).then_some(contents)
}

/// JNI: rename the active workspace's Linux user (login, display name, home)
/// and restart the desktop session cleanly behind the veil.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_ComposeOverlay_nativeRenameDesktopUser(
    mut env: jni::JNIEnv<'_>,
    _class: jni::objects::JObject<'_>,
    username: jni::objects::JString<'_>,
) -> jni::sys::jboolean {
    let Ok(name) = env.get_string(&username) else {
        let _ = env.exception_clear();
        return 0;
    };
    let name = name.to_string_lossy().into_owned();
    u8::from(request_rename_user(&name))
}
