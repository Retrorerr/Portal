//! Passwordless `sudo` for the guest's `desktop` account.
//!
//! The guest is a stock Debian userland whose only login has no password, so
//! `sudo apt install <anything>` has to work without one. Four separate
//! things must hold for that; each was measured on the device (the check
//! fails with a different message when any one of them is missing):
//!
//! * `sudo` needs its setuid bit. PRoot's `fake_id0` emulates setuid on
//!   `execve` (from the file's real mode, or from the mode PRoot's metadata
//!   records when dpkg installed it), but Portal's image extraction strips
//!   the bit, and without it sudo stays uid 1000 and refuses to run.
//! * PAM's account check needs `/etc/shadow` entries for `root` and
//!   `desktop`; the image ships none, so sudo reports
//!   "account validation failure, is your account locked?".
//! * `desktop` must belong to the `sudo` group, which `/etc/sudoers`
//!   already grants (with a password).
//! * `/etc/sudoers.d/portal-desktop` drops that password: the account has none
//!   to type, and the guest is not a security boundary (every guest process
//!   runs as the same Android uid).
//!
//! The sync is idempotent and never overwrites what a user changed: existing
//! account entries are kept, and a sudoers drop-in that already exists is left
//! as it is. It only edits Portal's own image defaults, never packages, and
//! installs nothing. The image builder (`scripts/build_debian_rootfs.py`)
//! ships the group and drop-in too, so a new install starts with them; this
//! runs on every launch so existing installs converge (and to restore the
//! setuid bit and shadow entries no image can carry).

use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const DESKTOP_USER: &str = "desktop";
pub const SUDO_GROUP: &str = "sudo";
/// Debian's `base-passwd` reserves gid 27 for `sudo`.
pub const SUDO_GID: u32 = 27;
pub const SUDOERS_DROPIN_RELATIVE: &str = "etc/sudoers.d/portal-desktop";
/// Must stay byte-identical to `SUDOERS_DROPIN` in
/// `scripts/build_debian_rootfs.py` (tests/guest_access.rs checks it).
pub const SUDOERS_DROPIN: &str =
    "# Managed by Portal: the desktop account has no password, so sudo asks for none.\n\
%sudo ALL=(ALL:ALL) NOPASSWD: ALL\n";

/// What one pass changed and what it could not do.
#[derive(Debug, Default)]
pub struct SudoAccessReport {
    pub changed: Vec<&'static str>,
    pub failed: Vec<(&'static str, io::Error)>,
}

/// Bring `fs_root`'s account databases, `sudo` binary and sudoers drop-in to
/// the state described in the module docs. Each step is independent: one
/// failing (a missing file, a read-only tree) does not skip the others.
pub fn sync_sudo_access(fs_root: &Path) -> SudoAccessReport {
    let mut report = SudoAccessReport::default();
    let mut record = |step: &'static str, result: io::Result<bool>| match result {
        Ok(true) => report.changed.push(step),
        Ok(false) => {}
        Err(error) => report.failed.push((step, error)),
    };

    let desktop_user = super::desktop_account::active_desktop_user(fs_root);
    let passwd = fs::read_to_string(fs_root.join("etc/passwd")).unwrap_or_default();
    record(
        "group",
        edit_file(&fs_root.join("etc/group"), |text| {
            ensure_group_member_for(text, &desktop_user)
        }),
    );
    record(
        "gshadow",
        edit_file(&fs_root.join("etc/gshadow"), |text| {
            ensure_gshadow_member_for(text, &desktop_user)
        }),
    );
    // The image ships no /etc/shadow. Installs used to get one from the apt
    // run first setup did for xdg-desktop-portal; with those packages baked
    // into the image nothing creates it, so it is created here.
    record(
        "shadow",
        create_missing(&fs_root.join("etc/shadow"), 0o640).and_then(|created| {
            let edited = edit_file(&fs_root.join("etc/shadow"), |text| {
                ensure_shadow_entries_for(text, &passwd, &desktop_user, days_since_epoch())
            })?;
            Ok(created || edited)
        }),
    );
    record("setuid", ensure_setuid(&fs_root.join("usr/bin/sudo")));
    record("sudoers", ensure_sudoers_dropin(fs_root));
    report
}

/// Read `path`, and when `edit` yields new text write it back atomically with
/// the file's own permissions. A missing file is not an error: the account
/// databases only exist once the image has been configured.
fn edit_file(path: &Path, edit: impl FnOnce(&str) -> Option<String>) -> io::Result<bool> {
    let text = match read_guest_private(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let Some(updated) = edit(&text) else {
        return Ok(false);
    };
    let permissions = fs::metadata(path)?.permissions();
    let temporary = sibling_temporary(path);
    fs::write(&temporary, updated)?;
    fs::set_permissions(&temporary, permissions)?;
    // PRoot keys its ownership/mode metadata by path, so a rename keeps
    // reporting the file as root-owned with its original mode.
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;
    Ok(true)
}

/// Read a file the app owns but Debian installs without owner read, such as
/// `/etc/gshadow` (mode 000, which only root could read), restoring its mode.
fn read_guest_private(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        // Unix modes only: a Windows host running the tests has none to lift.
        #[cfg(unix)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let original = fs::metadata(path)?.permissions();
            let mut readable = original.clone();
            readable.set_mode(original.mode() | 0o400);
            fs::set_permissions(path, readable)?;
            let text = fs::read_to_string(path);
            fs::set_permissions(path, original)?;
            text
        }
        result => result,
    }
}

/// Create `path` empty with `mode` when it does not exist, so `edit_file`
/// can fill it. Only when its directory exists: a tree without `/etc` is not
/// a configured image.
fn create_missing(path: &Path, mode: u32) -> io::Result<bool> {
    if fs::symlink_metadata(path).is_ok() || !path.parent().is_some_and(Path::is_dir) {
        return Ok(false);
    }
    let temporary = sibling_temporary(path);
    fs::write(&temporary, "")?;
    set_mode(&temporary, mode)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;
    Ok(true)
}

fn sibling_temporary(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.portal-tmp"))
}

/// `/etc/group`: make `desktop` a member of `sudo`, creating the group when
/// it is missing. `None` when nothing needs to change.
pub fn ensure_group_member(text: &str) -> Option<String> {
    ensure_group_member_for(text, DESKTOP_USER)
}

/// `/etc/group`: make `user` a member of `sudo`, creating the group when it is
/// missing. `None` when nothing needs to change.
pub fn ensure_group_member_for(text: &str, user: &str) -> Option<String> {
    ensure_member(text, user, || {
        let gid = free_gid(text);
        format!("{SUDO_GROUP}:x:{gid}:{user}")
    })
}

/// `/etc/gshadow` mirrors the member list. It is only updated when it
/// already has a `sudo` entry: a missing gshadow line is harmless to sudo,
/// and creating one would be guessing at the file's state.
pub fn ensure_gshadow_member(text: &str) -> Option<String> {
    ensure_gshadow_member_for(text, DESKTOP_USER)
}

pub fn ensure_gshadow_member_for(text: &str, user: &str) -> Option<String> {
    text.lines()
        .any(|line| line.split(':').next() == Some(SUDO_GROUP))
        .then(|| ensure_member(text, user, String::new))
        .flatten()
}

/// Add `user` to the member list (the fourth field, in both `/etc/group` and
/// `/etc/gshadow`) of the `sudo` line, or append `new_line()` when there is no
/// such line.
fn ensure_member(text: &str, user: &str, new_line: impl FnOnce() -> String) -> Option<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    match lines
        .iter()
        .position(|line| line.split(':').next() == Some(SUDO_GROUP))
    {
        Some(index) => {
            let mut fields: Vec<&str> = lines[index].split(':').collect();
            if fields.len() != 4 {
                // Not a well-formed record: leave the user's file alone.
                return None;
            }
            let mut members: Vec<&str> = fields[3]
                .split(',')
                .filter(|member| !member.is_empty())
                .collect();
            if members.contains(&user) {
                return None;
            }
            members.push(user);
            let joined = members.join(",");
            fields[3] = &joined;
            lines[index] = fields.join(":");
        }
        None => lines.push(new_line()),
    }
    Some(lines.join("\n") + "\n")
}

/// The gid for a `sudo` group that has to be created: Debian's fixed 27,
/// unless another group already uses it, then the highest free system gid.
fn free_gid(group_text: &str) -> u32 {
    let used: Vec<u32> = group_text
        .lines()
        .filter_map(|line| line.split(':').nth(2)?.parse().ok())
        .collect();
    if !used.contains(&SUDO_GID) {
        return SUDO_GID;
    }
    (100..=999)
        .rev()
        .find(|gid| !used.contains(gid))
        .unwrap_or(SUDO_GID)
}

/// `/etc/shadow`: a locked (`*`) entry for `root` and a passwordless one for
/// the desktop user when the passwd database has the account but shadow has no
/// line for it. The images and `useradd` leave the desktop user without a
/// hash, which PAM never accepts, so any screen locker locked the user out of
/// the session for good. An empty field is the "no password" that lockers
/// unlock with Enter. A password, or one disabled with `passwd -l`, is kept.
/// `None` when nothing needs to change.
pub fn ensure_shadow_entries(text: &str, passwd: &str, last_change_days: u64) -> Option<String> {
    ensure_shadow_entries_for(text, passwd, DESKTOP_USER, last_change_days)
}

pub fn ensure_shadow_entries_for(
    text: &str,
    passwd: &str,
    desktop_user: &str,
    last_change_days: u64,
) -> Option<String> {
    let in_passwd = |user: &str| {
        passwd
            .lines()
            .any(|line| line.split(':').next() == Some(user))
    };
    let mut updated = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let mut fields = line.splitn(3, ':');
        match (fields.next(), fields.next(), fields.next()) {
            (Some(user), Some("!" | "!!" | "*" | "!*"), Some(rest))
                if user == desktop_user && in_passwd(user) =>
            {
                updated.push_str(&format!("{user}::{rest}"));
            }
            _ => updated.push_str(line),
        }
    }
    for (user, password) in [("root", "*"), (desktop_user, "")] {
        let in_shadow = text
            .lines()
            .any(|line| line.split(':').next() == Some(user));
        if in_passwd(user) && !in_shadow {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&format!(
                "{user}:{password}:{last_change_days}:0:99999:7:::\n"
            ));
        }
    }
    (updated != text).then_some(updated)
}

fn days_since_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() / 86_400)
        .unwrap_or(0)
}

/// Give `/usr/bin/sudo` the setuid bit PRoot's `fake_id0` looks for. Absent
/// file (sudo not installed) is fine. A binary dpkg installed under PRoot
/// carries the bit in PRoot's metadata instead and keeps working with this
/// one added on top.
#[cfg(unix)]
fn ensure_setuid(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    let mode = match fs::metadata(path) {
        Ok(metadata) => metadata.permissions().mode(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if mode & 0o4000 != 0 {
        return Ok(false);
    }
    fs::set_permissions(path, fs::Permissions::from_mode((mode & 0o7777) | 0o4000))?;
    Ok(true)
}

#[cfg(not(unix))]
fn ensure_setuid(_: &Path) -> io::Result<bool> {
    Ok(false)
}

/// Install the passwordless drop-in unless a file already stands there
/// (whatever its content, so a user's edit is never overwritten) or sudo is
/// not installed.
fn ensure_sudoers_dropin(fs_root: &Path) -> io::Result<bool> {
    let dropin = fs_root.join(SUDOERS_DROPIN_RELATIVE);
    if fs::symlink_metadata(&dropin).is_ok() {
        return Ok(false);
    }
    let directory = dropin.parent().expect("drop-in path has a parent");
    if !directory.is_dir() {
        return Ok(false);
    }
    // sudo skips include-dir files whose names contain a dot, so a
    // half-written temporary can never be read as policy.
    let temporary = sibling_temporary(&dropin);
    fs::write(&temporary, SUDOERS_DROPIN)?;
    set_read_only_mode(&temporary)?;
    fs::rename(&temporary, &dropin).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;
    Ok(true)
}

/// sudo insists on mode 0440 (no write for group/other).
fn set_read_only_mode(path: &Path) -> io::Result<()> {
    set_mode(path, 0o440)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> io::Result<()> {
    Ok(())
}
