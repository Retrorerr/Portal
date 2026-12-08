//! Portal's desktop Linux account: username validation, active-user lookup,
//! and recovery when the login is unexpectedly renamed outside Portal.
//!
//! Each workspace starts with `desktop` (uid 1000, gid 1000, home
//! `/home/desktop`). Users can freely rename that account from Portal's
//! Workspace Settings; the configured login is stored in
//! `/var/lib/localdesktop/desktop-user` inside the workspace rootfs, and
//! `/home/<login>` moves with it.
//!
//! Renaming the user in Plasma's Users page goes through AccountsService,
//! which runs `usermod --login` without updating Portal or moving home. That
//! exact mismatched shape is recognised and restored to Portal's configured
//! login without touching any files.

use std::fs;
use std::path::{Path, PathBuf};

pub const DESKTOP_UID: &str = "1000";
pub const DESKTOP_HOME: &str = "/home/desktop";
pub const DEFAULT_DESKTOP_USER: &str = "desktop";
/// Durable per-workspace file recording the active Linux login for UID 1000.
pub const DESKTOP_USER_FILE_REL: &str = "var/lib/localdesktop/desktop-user";
pub const MAX_USERNAME_LEN: usize = 32;

/// Reserved Linux system logins and groups that must never be taken by the
/// desktop user.
const RESERVED_USERNAMES: &[&str] = &[
    "root",
    "daemon",
    "bin",
    "sys",
    "sync",
    "games",
    "man",
    "lp",
    "mail",
    "news",
    "uucp",
    "proxy",
    "www-data",
    "backup",
    "list",
    "irc",
    "gnats",
    "nobody",
    "nogroup",
    "_apt",
    "messagebus",
    "dbus",
    "polkitd",
    "systemd-network",
    "systemd-resolve",
    "systemd-timesync",
    "systemd-coredump",
    "systemd-oom",
    "systemd-journal-remote",
    "tss",
    "http",
    "ftp",
    "avahi",
    "sshd",
    "rtkit",
    "pipewire",
    "flatpak",
    "wheel",
    "sudo",
    "users",
    "video",
    "audio",
    "input",
    "render",
    "adm",
    "staff",
    "disk",
    "tty",
    "kmem",
    "dialout",
    "cdrom",
    "floppy",
    "tape",
    "plugdev",
    "netdev",
    "bluetooth",
    "scanner",
    "colord",
    "sddm",
    "gdm",
    "lightdm",
    "portal",
    "android",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedUsername {
    /// Lowercase POSIX login name (e.g. `mason`).
    pub login: String,
    /// Display name for the GECOS field in `/etc/passwd` (e.g. `Mason`).
    pub display_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopAccount {
    pub login: String,
    pub display_name: String,
    pub home: String,
}

/// Validate a user-supplied username for Portal's Linux desktop account.
///
/// The user may type uppercase letters (e.g. `Mason` or `Desktop`); the
/// lowercase form becomes the POSIX login and `/home/<login>` directory, while
/// the typed casing is kept as the GECOS display name shown by KDE.
pub fn validate_username(raw: &str) -> Result<ValidatedUsername, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a username.");
    }
    if trimmed.len() > MAX_USERNAME_LEN {
        return Err("Keep the username to 32 characters or fewer.");
    }
    if !trimmed.is_ascii() {
        return Err("Use ASCII letters, numbers, hyphens or underscores.");
    }
    if trimmed.contains([':', ',', '=', '\n', '\r']) {
        return Err("Use letters, numbers, hyphens or underscores.");
    }
    let login = trimmed.to_ascii_lowercase();
    let bytes = login.as_bytes();
    if !bytes[0].is_ascii_lowercase() {
        return Err("Start the username with a letter.");
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err("Use only letters, numbers, hyphens (-) or underscores (_).");
    }
    if RESERVED_USERNAMES.contains(&login.as_str()) {
        return Err("That username is reserved by Linux.");
    }
    Ok(ValidatedUsername {
        login,
        display_name: trimmed.to_owned(),
    })
}

/// Check that `new_login` does not collide with an unrelated account or group
/// in `/etc/passwd` or `/etc/group`.
pub fn check_username_available(
    passwd: &str,
    group: &str,
    new_login: &str,
) -> Result<(), &'static str> {
    for line in passwd.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, uid, ..] = fields.as_slice() else {
            continue;
        };
        if *name == new_login && *uid != DESKTOP_UID {
            return Err("That username is already used by a system account.");
        }
    }
    for line in group.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, gid, ..] = fields.as_slice() else {
            continue;
        };
        if *name == new_login && *gid != DESKTOP_UID {
            return Err("That name is already used by a Linux system group.");
        }
    }
    Ok(())
}

/// Find the current UID 1000 login and home directory from `/etc/passwd`.
pub fn find_uid_1000_account(passwd: &str) -> Option<DesktopAccount> {
    let mut found = None;
    for line in passwd.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, uid, gid, gecos, home, ..] = fields.as_slice() else {
            continue;
        };
        if *uid != DESKTOP_UID || *gid != DESKTOP_UID || name.is_empty() {
            continue;
        }
        let display_name = gecos
            .split(',')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(*name)
            .to_owned();
        let account = DesktopAccount {
            login: (*name).to_owned(),
            display_name,
            home: (*home).to_owned(),
        };
        if found.replace(account).is_some() {
            return None;
        }
    }
    found
}

/// Find the current GID 1000 primary group name from `/etc/group`.
pub fn find_gid_1000_group(group: &str) -> Option<String> {
    let mut found = None;
    for line in group.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, gid, ..] = fields.as_slice() else {
            continue;
        };
        if *gid != DESKTOP_UID || name.is_empty() {
            continue;
        }
        if found.replace((*name).to_owned()).is_some() {
            return None;
        }
    }
    found
}

/// The configured Linux login for the workspace rooted at `fs_root`.
/// Defaults to `desktop` when no custom user has been saved.
pub fn active_desktop_user(fs_root: &Path) -> String {
    let path = fs_root.join(DESKTOP_USER_FILE_REL);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(valid) = validate_username(&raw) {
            return valid.login;
        }
    }
    DEFAULT_DESKTOP_USER.to_owned()
}

/// Relative path (`home/<login>`) inside a rootfs for the active desktop user.
pub fn active_desktop_home_rel(fs_root: &Path) -> PathBuf {
    PathBuf::from("home").join(active_desktop_user(fs_root))
}

/// Guest path (`/home/<login>`) for `username`.
pub fn desktop_home_guest(username: &str) -> String {
    if username == "root" {
        "/root".to_owned()
    } else {
        format!("/home/{username}")
    }
}

/// Read the active workspace's current desktop account (login, GECOS display
/// name, and home path).
pub fn read_current_account(fs_root: &Path) -> DesktopAccount {
    let configured = active_desktop_user(fs_root);
    if let Ok(passwd) = fs::read_to_string(fs_root.join("etc/passwd")) {
        if let Some(account) = find_uid_1000_account(&passwd) {
            if account.login == configured {
                return account;
            }
        }
    }
    let display_name = if configured == DEFAULT_DESKTOP_USER {
        "Desktop".to_owned()
    } else {
        configured.clone()
    };
    DesktopAccount {
        home: desktop_home_guest(&configured),
        login: configured,
        display_name,
    }
}

/// Journal of a rename in flight, written inside the rootfs before the guest
/// changes anything and removed once the new login is committed. A launch
/// that finds it finishes the rename (the guest script is idempotent), so a
/// killed app never leaves `/etc/passwd`, `/home` and the configured login
/// disagreeing.
pub const DESKTOP_USER_RENAME_INTENT_REL: &str = "var/lib/localdesktop/desktop-user-rename";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenameIntent {
    pub old_login: String,
    /// GECOS display name before the rename, to undo it with.
    pub old_display_name: String,
    pub old_home: String,
    /// GID 1000's group name before the rename (empty when unknown).
    pub old_group: String,
    pub new_login: String,
    pub new_display_name: String,
}

const RENAME_INTENT_HEADER: &str = "portal-desktop-user-rename-v1";

/// A login or group name already present in the guest databases: what the
/// guest tools accept, without Portal's reserved-name policy.
fn is_plain_account_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_USERNAME_LEN
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn is_safe_home(home: &str) -> bool {
    home.strip_prefix("/home/")
        .is_some_and(|name| is_plain_account_name(name) && name != "." && name != "..")
}

impl RenameIntent {
    pub fn to_text(&self) -> String {
        format!(
            "{RENAME_INTENT_HEADER}\nold_login={}\nold_display_name={}\nold_home={}\nold_group={}\nnew_login={}\nnew_display_name={}\n",
            self.old_login,
            self.old_display_name,
            self.old_home,
            self.old_group,
            self.new_login,
            self.new_display_name
        )
    }

    /// Parse a journal; `None` for anything malformed or unsafe to hand to
    /// the guest script (a torn write reads as no intent at all).
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != RENAME_INTENT_HEADER {
            return None;
        }
        let mut field = |key: &str| -> Option<String> {
            let line = lines.next()?;
            line.strip_prefix(key)?.strip_prefix('=').map(str::to_owned)
        };
        let intent = Self {
            old_login: field("old_login")?,
            old_display_name: field("old_display_name")?,
            old_home: field("old_home")?,
            old_group: field("old_group")?,
            new_login: field("new_login")?,
            new_display_name: field("new_display_name")?,
        };
        let valid_new = validate_username(&intent.new_display_name)
            .is_ok_and(|valid| valid.login == intent.new_login);
        let valid_group = intent.old_group.is_empty() || is_plain_account_name(&intent.old_group);
        let valid_old_display = !intent.old_display_name.is_empty()
            && intent.old_display_name.len() <= 256
            && intent
                .old_display_name
                .chars()
                .all(|c| !c.is_control() && !matches!(c, ':' | ',' | '='));
        (valid_new
            && valid_old_display
            && is_plain_account_name(&intent.old_login)
            && is_safe_home(&intent.old_home)
            && valid_group)
            .then_some(intent)
    }

    /// The same rename backwards, for undoing one that cannot finish.
    pub fn reversed(&self) -> Self {
        Self {
            old_login: self.new_login.clone(),
            old_display_name: self.new_display_name.clone(),
            old_home: desktop_home_guest(&self.new_login),
            old_group: self.new_login.clone(),
            new_login: self.old_login.clone(),
            new_display_name: self.old_display_name.clone(),
        }
    }
}

/// The login that owns Portal's desktop account when it is no longer called
/// `desktop_user`, from the contents of `/etc/passwd` and `/etc/group`.
pub fn renamed_desktop_login(passwd: &str, group: &str, desktop_user: &str) -> Option<String> {
    let expected_home = desktop_home_guest(desktop_user);
    let mut login = None;
    for line in passwd.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, uid, gid, _, home, ..] = fields.as_slice() else {
            continue;
        };
        if *name == desktop_user {
            // The desktop login still exists, whatever its uid: nothing to restore.
            return None;
        }
        if *uid != DESKTOP_UID {
            continue;
        }
        // A leading dash would read as a usermod option.
        if name.is_empty() || name.starts_with('-') || *gid != DESKTOP_UID || *home != expected_home
        {
            return None;
        }
        if login.replace(*name).is_some() {
            return None;
        }
    }
    let login = login?;
    if passwd
        .lines()
        .filter(|row| row.split(':').next() == Some(login))
        .count()
        != 1
    {
        return None;
    }
    // `usermod --login` leaves the primary group's name alone.
    let mut groups = group
        .lines()
        .filter(|row| row.split(':').next() == Some(desktop_user));
    if groups.next()?.split(':').nth(2) != Some(DESKTOP_UID) || groups.next().is_some() {
        return None;
    }
    Some(login.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const GROUP: &str = "root:x:0:\nsudo:x:27:desctop\ndesktop:x:1000:\n";

    fn passwd(desktop_row: &str) -> String {
        format!("root:x:0:0:root:/root:/bin/bash\n{desktop_row}\nnobody:x:65534:65534::/nonexistent:/usr/sbin/nologin\n")
    }

    #[test]
    fn finds_a_login_renamed_by_accountsservice() {
        let passwd = passwd("desctop:x:1000:1000:Desktop:/home/desktop:/bin/bash");
        assert_eq!(
            renamed_desktop_login(&passwd, GROUP, "desktop").as_deref(),
            Some("desctop")
        );
    }

    #[test]
    fn finds_a_custom_login_renamed_by_accountsservice() {
        let p = passwd("wrong:x:1000:1000:Mason:/home/mason:/bin/bash");
        let g = "root:x:0:\nsudo:x:27:wrong\nmason:x:1000:\n";
        assert_eq!(
            renamed_desktop_login(&p, g, "mason").as_deref(),
            Some("wrong")
        );
    }

    #[test]
    fn leaves_an_intact_account_alone() {
        let passwd = passwd("desktop:x:1000:1000:Desktop:/home/desktop:/bin/bash");
        assert_eq!(renamed_desktop_login(&passwd, GROUP, "desktop"), None);
    }

    #[test]
    fn refuses_accounts_that_changed_more_than_the_login() {
        for row in [
            "desctop:x:1000:1000::/home/desctop:/bin/bash",
            "desctop:x:1000:100::/home/desktop:/bin/bash",
            "desctop:x:1001:1000::/home/desktop:/bin/bash",
            ":x:1000:1000::/home/desktop:/bin/bash",
            "-e:x:1000:1000::/home/desktop:/bin/bash",
        ] {
            assert_eq!(
                renamed_desktop_login(&passwd(row), GROUP, "desktop"),
                None,
                "{row}"
            );
        }
    }

    #[test]
    fn refuses_ambiguous_databases() {
        let two = passwd(
            "a:x:1000:1000::/home/desktop:/bin/bash\nb:x:1000:1000::/home/desktop:/bin/bash",
        );
        assert_eq!(renamed_desktop_login(&two, GROUP, "desktop"), None);
        let duplicate_name =
            passwd("a:x:1000:1000::/home/desktop:/bin/bash\na:x:1002:1002::/home/a:/bin/bash");
        assert_eq!(
            renamed_desktop_login(&duplicate_name, GROUP, "desktop"),
            None
        );
        let row = passwd("desctop:x:1000:1000::/home/desktop:/bin/bash");
        assert_eq!(
            renamed_desktop_login(&row, "desctop:x:1000:\n", "desktop"),
            None
        );
        assert_eq!(
            renamed_desktop_login(&row, "desktop:x:1000:\ndesktop:x:1000:\n", "desktop"),
            None
        );
    }

    fn intent() -> RenameIntent {
        RenameIntent {
            old_login: "desktop".into(),
            old_display_name: "Desktop".into(),
            old_home: "/home/desktop".into(),
            old_group: "desktop".into(),
            new_login: "mason".into(),
            new_display_name: "Mason".into(),
        }
    }

    #[test]
    fn rename_intent_round_trips_and_reverses() {
        let intent = intent();
        assert_eq!(RenameIntent::parse(&intent.to_text()), Some(intent.clone()));
        let back = intent.reversed();
        assert_eq!(back.old_login, "mason");
        assert_eq!(back.old_home, "/home/mason");
        assert_eq!(back.new_login, "desktop");
        assert_eq!(back.new_display_name, "Desktop");
        assert_eq!(RenameIntent::parse(&back.to_text()), Some(back));
    }

    #[test]
    fn rename_intent_keeps_a_kde_style_display_name() {
        let mut intent = intent();
        intent.old_display_name = "José García (laptop)".into();
        assert_eq!(RenameIntent::parse(&intent.to_text()), Some(intent));
    }

    #[test]
    fn rename_intent_rejects_torn_or_unsafe_journals() {
        let text = intent().to_text();
        // Torn write: any prefix that drops a line is no intent at all.
        for cut in ["old_home", "new_login", "new_display_name"] {
            let torn = &text[..text.find(cut).unwrap()];
            assert_eq!(RenameIntent::parse(torn), None, "{torn:?}");
        }
        for (from, to) in [
            ("old_home=/home/desktop", "old_home=/etc"),
            ("old_home=/home/desktop", "old_home=/home/../etc"),
            ("old_login=desktop", "old_login=-o"),
            ("new_login=mason", "new_login=root"),
            ("new_display_name=Mason", "new_display_name=Alex"),
            ("old_group=desktop", "old_group=a:b"),
            ("old_display_name=Desktop", "old_display_name=a:b"),
        ] {
            let bad = text.replacen(from, to, 1);
            assert_eq!(RenameIntent::parse(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn validates_usernames_and_preserves_display_casing() {
        let v = validate_username("  Mason  ").unwrap();
        assert_eq!(v.login, "mason");
        assert_eq!(v.display_name, "Mason");

        let v2 = validate_username("alex_99-dev").unwrap();
        assert_eq!(v2.login, "alex_99-dev");
        assert_eq!(v2.display_name, "alex_99-dev");

        for bad in [
            "",
            "   ",
            "123user",
            "-dash",
            "john doe",
            "root",
            "ROOT",
            "wheel",
            "sudo",
            "nobody",
            "user:name",
            "a_very_long_username_exceeding_32_chars",
        ] {
            assert!(
                validate_username(bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn checks_passwd_and_group_collisions() {
        let p = passwd("desktop:x:1000:1000:Desktop:/home/desktop:/bin/bash");
        let g = "root:x:0:\nsudo:x:27:desktop\ndesktop:x:1000:\navahi:x:108:\n";
        assert!(check_username_available(&p, g, "mason").is_ok());
        assert!(check_username_available(&p, g, "desktop").is_ok());
        assert!(check_username_available(&p, g, "nobody").is_err());
        assert!(check_username_available(&p, g, "avahi").is_err());
    }

    #[test]
    fn reads_active_user_from_rootfs_marker_with_default_fallback() {
        let dir = tempdir().unwrap();
        assert_eq!(active_desktop_user(dir.path()), "desktop");

        let marker = dir.path().join(DESKTOP_USER_FILE_REL);
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "mason\n").unwrap();
        assert_eq!(active_desktop_user(dir.path()), "mason");
        assert_eq!(
            active_desktop_home_rel(dir.path()),
            PathBuf::from("home/mason")
        );
    }
}
