//! Rename Portal's desktop login back to `desktop` when it was renamed in
//! the guest (`crate::core::desktop_account`), keeping its home and files.
//! Portal signs in only as `desktop`, so a renamed login is never usable:
//! launch and setup repair it before preparing the session.

use crate::android::diagnostics;
use crate::android::runtime::proot::PRootRuntime;
use crate::core::{
    config::DESKTOP_USER,
    desktop_account::{renamed_desktop_login, DESKTOP_HOME},
    runtime::{LinuxRuntime, ProcessSpec},
};
use anyhow::ensure;
use std::{fs, io::Read, os::unix::fs::OpenOptionsExt, path::Path};

/// Rename a login that KDE's Users page renamed back to `desktop`. Does
/// nothing when the account is intact or does not have that exact shape.
pub fn restore_renamed_login(root: &Path) -> anyhow::Result<()> {
    let Some(login) = renamed_login(root) else {
        return Ok(());
    };
    log::warn!("The desktop login was renamed; renaming it back to {DESKTOP_USER}");
    // usermod renames the login in passwd, shadow and the group member
    // lists; the uid, primary group and home stay as they are.
    let command =
        format!(r#"exec /usr/sbin/usermod --login {DESKTOP_USER} -- "$PORTAL_RENAMED_LOGIN""#);
    let output = PRootRuntime::new(root).execute(
        ProcessSpec::new(command).with_env("PORTAL_RENAMED_LOGIN", login),
        None,
        None,
    );
    ensure!(
        output.status.success(),
        "Portal couldn’t rename the Linux user back to {DESKTOP_USER}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    ensure!(
        has_desktop_login(root),
        "The Linux user {DESKTOP_USER} did not appear in /etc/passwd after renaming it back"
    );
    diagnostics::host_event(
        "desktop-account",
        "renamed the Linux user back to desktop; home and files unchanged",
    );
    Ok(())
}

fn renamed_login(root: &Path) -> Option<String> {
    let etc = root.join("etc");
    if !fs::symlink_metadata(&etc).ok()?.is_dir()
        || !fs::symlink_metadata(root.join(DESKTOP_HOME.trim_start_matches('/')))
            .ok()?
            .is_dir()
    {
        return None;
    }
    let passwd = read_database(&etc.join("passwd"))?;
    let group = read_database(&etc.join("group"))?;
    renamed_desktop_login(&passwd, &group, DESKTOP_USER)
}

fn has_desktop_login(root: &Path) -> bool {
    read_database(&root.join("etc/passwd")).is_some_and(|passwd| {
        passwd.lines().any(|row| {
            let fields: Vec<&str> = row.split(':').collect();
            fields.first() == Some(&DESKTOP_USER) && fields.get(5) == Some(&DESKTOP_HOME)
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
