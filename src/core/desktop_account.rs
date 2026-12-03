//! Recognise Portal's desktop login after it was renamed in the guest.
//!
//! Portal signs in as `desktop` (uid 1000, group `desktop`, home
//! `/home/desktop`). Renaming the user in Plasma's Users page goes through
//! AccountsService, which runs `usermod --login` and changes only the login
//! name: uid, primary group and home stay. That exact shape can be renamed
//! back without touching any file; anything else is left alone.

pub const DESKTOP_UID: &str = "1000";
pub const DESKTOP_HOME: &str = "/home/desktop";

/// The login that owns Portal's desktop account when it is no longer called
/// `desktop_user`, from the contents of `/etc/passwd` and `/etc/group`.
pub fn renamed_desktop_login(passwd: &str, group: &str, desktop_user: &str) -> Option<String> {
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
        if name.is_empty() || name.starts_with('-') || *gid != DESKTOP_UID || *home != DESKTOP_HOME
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
}
