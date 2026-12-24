//! The Linux system's own computer name, from its `/etc/hostname`. Android
//! calls every device "localhost".

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::guest_file::replace_if_changed;

/// The name while Portal runs, as the kernel would keep it: tawcroot answers
/// `uname` from it and lets root change it, and it is shown at
/// `/proc/sys/kernel/hostname`.
pub const CURRENT: &str = "run/portal/hostname";
const DEFAULT: &str = "portal";

/// The first name in `/etc/hostname` that the kernel and DNS both accept.
fn configured(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .filter(|name| {
            name.len() <= 64
                && !name.starts_with(['-', '.'])
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.'))
        })
        .unwrap_or(DEFAULT)
}

/// `/etc/hosts` with the name in it, or `None` when it already is. `sudo` and
/// others look the name up, and only some systems answer that by themselves.
fn hosts_with(hosts: &str, name: &str) -> Option<String> {
    let listed = hosts.lines().any(|line| {
        let entry = line.split('#').next().unwrap_or_default();
        entry.split_whitespace().skip(1).any(|host| host == name)
    });
    (!listed).then(|| {
        let gap = if hosts.is_empty() || hosts.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        format!("{hosts}{gap}127.0.1.1       {name}\n")
    })
}

/// Chromium and Electron apps note the computer's name in their profile's
/// lock, and refuse to start with one from "another computer". Nothing runs
/// yet, so a lock under another name was left when that name changed.
fn clear_renamed_locks(home: &Path, name: &str) {
    let mut profiles: Vec<PathBuf> = vec![home.join(".config")];
    if let Ok(apps) = fs::read_dir(home.join(".var/app")) {
        profiles.extend(apps.flatten().map(|app| app.path().join("config")));
    }
    // A profile is an app's own folder, or one below its maker's.
    for _ in 0..2 {
        profiles = profiles
            .iter()
            .filter_map(|folder| fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        for profile in &profiles {
            let lock = profile.join("SingletonLock");
            let foreign = fs::read_link(&lock).is_ok_and(|target| {
                target
                    .to_str()
                    .and_then(|target| target.rsplit_once('-'))
                    .is_some_and(|(host, _)| host != name)
            });
            if foreign {
                let _ = fs::remove_file(lock);
            }
        }
    }
}

/// Name the system before a session starts in it.
pub fn sync(rootfs: &Path) -> std::io::Result<()> {
    // Never create a rootfs that setup has not unpacked yet.
    if !rootfs.join("etc").is_dir() {
        return Ok(());
    }
    let text = fs::read_to_string(rootfs.join("etc/hostname")).unwrap_or_default();
    let name = configured(&text);
    replace_if_changed(&rootfs.join(CURRENT), format!("{name}\n").as_bytes(), 0o644)?;
    let hosts = rootfs.join("etc/hosts");
    if let Some(updated) = fs::read_to_string(&hosts)
        .ok()
        .and_then(|text| hosts_with(&text, name))
    {
        replace_if_changed(&hosts, updated.as_bytes(), 0o644)?;
    }
    clear_renamed_locks(
        &rootfs.join(super::desktop_account::active_desktop_home_rel(rootfs)),
        name,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_a_usable_name_is_taken() {
        assert_eq!(configured("# mine\n\n work-pc \nother\n"), "work-pc");
        for bad in [
            "",
            "two words\n",
            "-x\n",
            "naïve\n",
            "a/b\n",
            &"x".repeat(65),
        ] {
            assert_eq!(configured(bad), "portal", "{bad}");
        }
    }

    #[test]
    fn hosts_gains_the_name_once() {
        let hosts = "127.0.0.1 localhost # portal";
        let updated = hosts_with(hosts, "portal").unwrap();
        assert_eq!(
            updated,
            "127.0.0.1 localhost # portal\n127.0.1.1       portal\n"
        );
        assert_eq!(hosts_with(&updated, "portal"), None);
    }

    #[test]
    fn a_renamed_computer_does_not_lock_apps_out() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home/desktop");
        let locks = [
            (".config/chromium", "localhost-12", false),
            (".config/Maker/Browser", "localhost-12", false),
            (".var/app/org.x.Y/config/Y", "old-name-3", false),
            (".config/discord", "work-pc-9", true),
        ];
        for (profile, target, _) in locks {
            fs::create_dir_all(home.join(profile)).unwrap();
            symlink(target, home.join(profile).join("SingletonLock")).unwrap();
        }
        fs::create_dir_all(root.path().join("etc")).unwrap();
        fs::write(root.path().join("etc/hostname"), "work-pc\n").unwrap();
        fs::write(root.path().join("etc/hosts"), "127.0.0.1 localhost\n").unwrap();
        sync(root.path()).unwrap();
        for (profile, _, kept) in locks {
            let lock = home.join(profile).join("SingletonLock");
            assert_eq!(fs::read_link(lock).is_ok(), kept, "{profile}");
        }
        assert_eq!(
            fs::read_to_string(root.path().join(CURRENT)).unwrap(),
            "work-pc\n"
        );
        assert!(fs::read_to_string(root.path().join("etc/hosts"))
            .unwrap()
            .contains("127.0.1.1       work-pc\n"));
    }
}
