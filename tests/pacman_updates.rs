//! Arch system update policy: plan parsing, held upgrades and progress.
//! Fixtures are pacman 7.1's output captured in an Arch workspace.

use localdesktop::core::pacman_updates::{
    begin_setup_install, broken_local_entries, entry_package_name, finish_setup_install,
    held_summary, installed_versions, is_download_failure, is_file_conflict, parse_desc,
    parse_plan, pending_from_plan, plan_failure, plan_updates_keyring, plan_violations,
    PacmanProgress, PlannedPackage, PLATFORM_PACKAGES,
};
use std::{collections::HashMap, fs};

fn planned(repo: &str, name: &str, version: &str) -> PlannedPackage {
    PlannedPackage {
        repo: repo.into(),
        name: name.into(),
        version: version.into(),
    }
}

#[test]
fn plan_lines_are_repo_name_version() {
    let stdout = "extra qt6-base 6.12.2-1\nportal kwin 6.8.3-4.1\ncore glibc 2.43+r1-1\n";
    assert_eq!(
        parse_plan(stdout),
        vec![
            planned("extra", "qt6-base", "6.12.2-1"),
            planned("portal", "kwin", "6.8.3-4.1"),
            planned("core", "glibc", "2.43+r1-1"),
        ]
    );
    // Nothing to do prints nothing; chatter is not a package.
    assert!(parse_plan("").is_empty());
    assert!(parse_plan(":: Starting full system upgrade...\n").is_empty());
    assert!(
        parse_plan("warning: kwin: local (6.8.3-3.1) is newer than extra (6.8.3-1)\n").is_empty()
    );
}

#[test]
fn a_pinned_qt_bump_is_held_and_names_kwin() {
    let stderr = "error: failed to prepare transaction (could not satisfy dependencies)\n\
                  :: installing qt6-base (6.99.0-1) breaks dependency 'qt6-base=6.12.1' required by kwin\n";
    let failure = plan_failure(stderr);
    assert_eq!(
        failure,
        vec!["installing qt6-base (6.99.0-1) breaks dependency 'qt6-base=6.12.1' required by kwin"]
    );
    assert_eq!(
        held_summary(&failure),
        "KWin is waiting for Portal's build for qt6-base 6.99.0-1"
    );

    let mesa = plan_failure(
        "error: failed to prepare transaction (could not satisfy dependencies)\n\
         :: installing llvm-libs (24.1.0-1) breaks dependency 'libLLVM.so=23.1-64' required by mesa\n",
    );
    assert!(held_summary(&mesa).starts_with("The graphics driver is waiting"));

    // pacman splits the two over stderr and stdout; either order parses.
    let split = plan_failure(
        "error: failed to prepare transaction (could not satisfy dependencies)\n\n\
         :: installing qt6-base (6.99.0-1) breaks dependency 'qt6-base=6.12.1' required by kwin\n",
    );
    assert!(held_summary(&split).starts_with("KWin is waiting"));

    // A failure that is not Portal's still explains itself.
    let other = plan_failure("error: target not found: nosuchpkg\n");
    assert_eq!(held_summary(&other), "target not found: nosuchpkg");
}

#[test]
fn platform_packages_must_come_from_portal() {
    assert!(plan_violations(&[
        planned("portal", "kwin", "6.8.3-4.1"),
        planned("extra", "qt6-base", "6.12.2-1"),
    ])
    .is_empty());
    for package in PLATFORM_PACKAGES {
        let violations = plan_violations(&[planned("extra", package, "1-1")]);
        assert_eq!(violations.len(), 1, "{package}");
        assert!(violations[0].contains(package));
    }
}

#[test]
fn keyrings_update_first() {
    assert_eq!(
        plan_updates_keyring(&[
            planned("core", "glibc", "2-1"),
            planned("core", "archlinuxarm-keyring", "20261101-1"),
        ]),
        Some("archlinuxarm-keyring")
    );
    assert_eq!(
        plan_updates_keyring(&[planned("core", "glibc", "2-1")]),
        None
    );
}

#[test]
fn pending_updates_carry_installed_versions() {
    let installed = HashMap::from([("qt6-base".to_owned(), "6.12.1-1".to_owned())]);
    let pending = pending_from_plan(
        &[
            planned("extra", "qt6-base", "6.12.2-1"),
            planned("extra", "newdep", "1.0-1"),
        ],
        &installed,
    );
    assert_eq!(pending[0].from, "6.12.1-1");
    assert_eq!(pending[0].to, "6.12.2-1");
    assert_eq!(pending[1].from, "");
    assert!(pending.iter().all(|update| !update.security));
}

#[test]
fn local_database_versions() {
    let desc = "%NAME%\nkwin\n\n%VERSION%\n6.8.3-3.1\n\n%BASE%\nkwin\n\n%DESC%\nAn easy to use window manager\n";
    assert_eq!(
        parse_desc(desc),
        Some(("kwin".to_owned(), "6.8.3-3.1".to_owned()))
    );
    assert_eq!(parse_desc("%NAME%\nkwin\n"), None);

    let root = tempfile::tempdir().unwrap();
    let local = root.path().join("var/lib/pacman/local");
    for (dir, name, version) in [
        ("kwin-6.8.3-3.1", "kwin", "6.8.3-3.1"),
        ("qt6-base-6.12.1-1", "qt6-base", "6.12.1-1"),
    ] {
        fs::create_dir_all(local.join(dir)).unwrap();
        fs::write(
            local.join(dir).join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n{version}\n"),
        )
        .unwrap();
    }
    fs::write(local.join("ALPM_DB_VERSION"), "9\n").unwrap();
    let installed = installed_versions(root.path()).unwrap();
    assert_eq!(installed.len(), 2);
    assert_eq!(installed["qt6-base"], "6.12.1-1");
    assert!(broken_local_entries(root.path()).is_empty());

    // An upgrade cut short: the entry exists, its desc does not.
    fs::create_dir_all(local.join("portal-test-pkg-4.0-1")).unwrap();
    fs::write(
        local.join("portal-test-pkg-4.0-1").join("files"),
        "%FILES%\n",
    )
    .unwrap();
    let broken = broken_local_entries(root.path());
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].0, "portal-test-pkg");
    assert!(broken[0].1.ends_with("portal-test-pkg-4.0-1"));
}

#[test]
fn entry_names_drop_version_and_release() {
    assert_eq!(entry_package_name("kwin-6.8.3-3.1"), Some("kwin"));
    assert_eq!(entry_package_name("qt6-base-6.12.1-1"), Some("qt6-base"));
    assert_eq!(entry_package_name("mesa-1:27.0.0-93.1"), Some("mesa"));
    assert_eq!(entry_package_name("noversion"), None);
}

#[test]
fn progress_follows_a_real_transcript() {
    let transcript = ":: Synchronising package databases...\n portal downloading...\n core downloading...\n extra downloading...\n portaltest downloading...\n:: Starting full system upgrade...\nresolving dependencies...\nlooking for conflicting packages...\n\nPackages (2) portaltest-2-1 qt6-svg-6.12.2-1\n\nTotal Download Size:   0.01 MiB\nTotal Installed Size:  0.00 MiB\n\n:: Proceed with installation? [Y/n] \n:: Retrieving packages...\n portaltest-2-1-any downloading...\n qt6-svg-6.12.2-1-aarch64 downloading...\nchecking keyring...\nchecking package integrity...\nloading package files...\nchecking for file conflicts...\n:: Processing package changes...\nupgrading portaltest...\nupgrading qt6-svg...\n:: Running post-transaction hooks...\n(1/2) Arming ConditionNeedsUpdate...\n(2/2) Synchronizing Portal desktop integration...\n";
    let mut progress = PacmanProgress::new(2);
    let mut seen = Vec::new();
    for line in transcript.lines() {
        if let Some(update) = progress.feed(line) {
            seen.push(update);
        }
    }
    let percents: Vec<u16> = seen.iter().map(|(percent, _)| *percent).collect();
    assert!(
        percents.windows(2).all(|pair| pair[0] <= pair[1]),
        "{percents:?}"
    );
    // Database downloads during the sync do not count as packages.
    assert!(seen.contains(&(10, "Downloading updates…".to_owned())));
    assert!(seen.contains(&(27, "Downloading updates…".to_owned())));
    assert!(seen.contains(&(45, "Downloading updates…".to_owned())));
    assert!(seen.contains(&(70, "Upgrading portaltest".to_owned())));
    assert!(seen.contains(&(92, "Upgrading qt6-svg".to_owned())));
    assert_eq!(seen.last().unwrap().0, 95);
    assert_eq!(progress.last_error(), None);

    let mut failing = PacmanProgress::new(1);
    failing.feed("error: failed to commit transaction (conflicting files)");
    assert_eq!(
        failing.last_error(),
        Some("failed to commit transaction (conflicting files)")
    );
    assert!(is_file_conflict(
        "qt6-svg: /usr/lib/libQt6Svg.so.6 exists in filesystem"
    ));
}

#[test]
fn a_setup_cut_short_reinstalls_what_it_had_changed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let local = root.join("var/lib/pacman/local");
    let install = |entry: &str, whole: bool| {
        fs::create_dir_all(local.join(entry)).unwrap();
        if whole {
            fs::write(local.join(entry).join("desc"), "").unwrap();
        }
    };
    install("bash-5.3-1", true);
    install("glibc-2.42-1", true);
    install("zlib-1.3-1", true);
    assert_eq!(begin_setup_install(root).unwrap(), None);
    // Closed while downloading: nothing had changed.
    assert_eq!(begin_setup_install(root).unwrap(), Some(Vec::new()));
    // Closed while installing: one upgraded, one added, one half recorded,
    // and one gone between its old version and its new.
    fs::remove_dir_all(local.join("glibc-2.42-1")).unwrap();
    install("glibc-2.43-1", true);
    install("qt6-base-6.11-2", true);
    install("kwin-6.8.4-1.5", false);
    fs::remove_dir_all(local.join("zlib-1.3-1")).unwrap();
    let changed = ["glibc", "kwin", "qt6-base", "zlib"].map(str::to_owned);
    assert_eq!(begin_setup_install(root).unwrap(), Some(changed.to_vec()));
    assert!(broken_local_entries(root).is_empty());
    finish_setup_install(root).unwrap();
    finish_setup_install(root).unwrap();
    assert_eq!(begin_setup_install(root).unwrap(), None);
}

#[test]
fn only_failed_downloads_are_worth_another_run() {
    assert!(is_download_failure(
        "error: failed retrieving file 'appstream-1.2.4-1-aarch64.pkg.tar.xz.sig' from \
         mirrors.dotsrc.org : Operation too slow. Less than 1 bytes/sec transferred the last \
         10 seconds | warning: failed to retrieve some files | error: failed to commit \
         transaction (unexpected error) | Errors occurred, no packages were upgraded."
    ));
    assert!(is_download_failure(
        "error: failed to synchronize all databases (unexpected error)"
    ));
    assert!(!is_download_failure(
        "error: failed to synchronize all databases (unable to lock database)"
    ));
    assert!(!is_download_failure(
        "error: failed to commit transaction (conflicting files)"
    ));
    // pacman moved on to the next mirror for this one.
    assert!(!is_download_failure(
        "error: failed retrieving file 'extra.db' from mirrors.dotsrc.org : Operation too slow"
    ));
}

#[cfg(unix)]
#[test]
fn a_lock_is_held_only_while_a_process_has_it_open() {
    use localdesktop::core::pacman_updates::lock_is_held;

    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("db.lck");
    assert!(!lock_is_held(&lock));
    // As libalpm takes it: mode 0, open until the transaction ends.
    let mut holder = std::process::Command::new("sh")
        .arg("-c")
        .arg("umask 777; exec 7> \"$1\"; echo held; read -r _")
        .arg("sh")
        .arg(&lock)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(holder.stdout.as_mut().unwrap()),
        &mut line,
    )
    .unwrap();
    assert!(lock_is_held(&lock));
    // Killed, as Android kills one: the file stays behind.
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert!(lock.exists());
    assert!(!lock_is_held(&lock));
}
