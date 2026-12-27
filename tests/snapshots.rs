//! Snapshots and backups: what they take, that going back gives exactly that,
//! and that Portal may be killed anywhere on the way.
#![cfg(target_os = "linux")]

use localdesktop::core::{
    desktop_account::DESKTOP_USER_FILE_REL,
    distro::GuestDistro,
    snapshots::{
        archive::{self, Header, Unreadable},
        policy::{expired, fallback, Recovery, Stage, Step},
        restore::{finish_interrupted, is_interrupted, restore, Scope},
        store::{delete, list, storage_used, take, Reason, Request, Snapshot},
        Cancelled, NoRoom, Place, Work,
    },
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{symlink, MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

const WORK: Work<'static> = Work {
    threads: 4,
    cancelled: &|| false,
    progress: &|_| {},
};

const fn because(reason: Reason) -> Request {
    Request {
        reason,
        unless_since: None,
        reserve: 0,
    }
}

struct Guest {
    _dir: tempfile::TempDir,
    place: Place,
}

impl Guest {
    fn empty() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::of(dir.path());
        Self { _dir: dir, place }
    }

    /// A small system with a user, hard links and awkward names.
    fn new() -> Self {
        let guest = Self::empty();
        fs::create_dir_all(guest.place.links.join("link")).unwrap();
        guest.write(
            "etc/passwd",
            "desktop:x:1000:1000:Desktop:/home/desktop:/bin/bash\n",
        );
        guest.write("etc/shadow", "secret");
        guest.mode("etc/shadow", 0o000);
        guest.write(DESKTOP_USER_FILE_REL, "desktop");
        guest.write("usr/bin/kwin", "kwin 1");
        guest.mode("usr/bin/kwin", 0o755);
        guest.write("usr/lib/empty", "");
        guest.write("usr/lib/python3/os.py", "import sys");
        guest.write("usr/lib/big", &"0123456789".repeat(1 << 20));
        guest.write("var/lib/dpkg/status", "kwin 1");
        guest.write("var/cache/apt/archives/kwin.deb", "deb");
        guest.write("var/log/syslog", "boot");
        guest.write("tmp/socket-file", "x");
        guest.link("kwin", "usr/bin/kwin_wayland");
        guest.write(".proot-meta-file.etc.meta", "0 0");
        let odd = guest
            .place
            .rootfs
            .join(OsStr::from_bytes(b"usr/share/caf\xe9"));
        fs::create_dir_all(odd.parent().unwrap()).unwrap();
        fs::write(odd, "latin 1").unwrap();
        guest.share("100", "perl", &["usr/bin/perl", "usr/bin/perl5"]);
        guest.write("home/desktop/.config/kwinrc", "blur=1");
        guest.write("home/desktop/.cache/thumbnail", "png");
        guest.write("home/desktop/Documents/thesis", "chapter 1");
        guest.settle();
        guest
    }

    fn path(&self, path: &str) -> PathBuf {
        self.place.rootfs.join(path)
    }

    /// Replaces a file as a package manager does.
    fn write(&self, path: &str, content: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let new = path.with_extension("dpkg-new");
        fs::write(&new, content).unwrap();
        fs::rename(new, path).unwrap();
    }

    fn mode(&self, path: &str, mode: u32) {
        fs::set_permissions(self.path(path), fs::Permissions::from_mode(mode)).unwrap();
    }

    fn link(&self, target: &str, path: &str) {
        let _ = fs::remove_file(self.path(path));
        symlink(target, self.path(path)).unwrap();
    }

    /// A hard-linked file, as tawcroot keeps one.
    fn share(&self, token: &str, content: &str, names: &[&str]) {
        let objects = self.place.links.join("link");
        fs::write(objects.join(token), content).unwrap();
        fs::write(
            objects.join(format!("{token}.cnt")),
            format!("{:010}\n", names.len()),
        )
        .unwrap();
        for name in names {
            self.link(&format!("tawcroot:link:{token}"), name);
        }
    }

    /// Makes the files old enough to be recognised later by their times alone.
    /// The change time can't be set, so only the content's age is realistic.
    fn settle(&self) {
        let old = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for path in ["usr/bin/kwin", "usr/lib/big", "usr/bin", "usr/lib"] {
            fs::File::open(self.path(path))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap()
    }

    fn take(&self, reason: Reason) -> Snapshot {
        take(&self.place, because(reason), &WORK).unwrap().unwrap()
    }

    /// Everything a guest can see, with hard links as the guest sees them: by
    /// content and by which names belong together.
    fn seen(&self) -> BTreeMap<PathBuf, String> {
        let mut seen = BTreeMap::new();
        let mut clusters: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        let mut pending = vec![self.place.rootfs.clone()];
        while let Some(folder) = pending.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(&self.place.rootfs).unwrap().to_path_buf();
                let metadata = fs::symlink_metadata(&path).unwrap();
                let mode = metadata.mode() & 0o7777;
                let what = if metadata.is_dir() {
                    pending.push(path);
                    format!("folder {mode:o} {}", metadata.mtime())
                } else if metadata.is_symlink() {
                    let target = fs::read_link(&path).unwrap();
                    let target = target.to_string_lossy();
                    if let Some(token) = target.strip_prefix("tawcroot:link:") {
                        clusters
                            .entry(token.to_owned())
                            .or_default()
                            .push(name.clone());
                        let object = self.place.links.join("link").join(token);
                        format!("shared {:?}", fs::read_to_string(object))
                    } else {
                        format!("link {target}")
                    }
                } else {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
                    let content = fs::read(&path).unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
                    format!("file {mode:o} {} {content:?}", metadata.mtime())
                };
                seen.insert(name, what);
            }
        }
        for (token, mut names) in clusters {
            let count = self.place.links.join("link").join(format!("{token}.cnt"));
            let count = fs::read_to_string(count).unwrap();
            assert_eq!(
                count,
                format!("{:010}\n", names.len()),
                "count of {names:?}"
            );
            names.sort();
            for name in &names {
                *seen.get_mut(name).unwrap() += &format!(" names {names:?}");
            }
        }
        seen
    }

    fn seen_under(&self, folders: &[&str]) -> BTreeMap<PathBuf, String> {
        let mut seen = self.seen();
        seen.retain(|path, _| folders.iter().any(|folder| path.starts_with(folder)));
        seen
    }

    /// An update that changes, adds and removes about everything it can.
    fn update(&self) {
        self.write("usr/bin/kwin", "kwin 2, broken");
        self.write("usr/bin/new-tool", "new");
        self.write("usr/share/new/deep/file", "new");
        self.write("var/lib/dpkg/status", "kwin 2");
        fs::remove_file(self.path("usr/lib/empty")).unwrap();
        self.link("somewhere-else", "usr/bin/kwin_wayland");
        // dpkg replaces hard links: the old object loses its names, and an
        // unrelated file can get its inode, and so its token.
        fs::remove_file(self.path("usr/bin/perl")).unwrap();
        fs::remove_file(self.path("usr/bin/perl5")).unwrap();
        self.share("100", "python", &["usr/bin/python", "usr/bin/python3"]);
        self.share(
            "7",
            "perl 2",
            &["usr/bin/perl", "usr/bin/perl5", "usr/bin/perl5.40"],
        );
        // A folder becomes a file, and a file a folder.
        fs::remove_dir_all(self.path("usr/share")).unwrap();
        self.write("usr/share", "now a file");
        fs::remove_file(self.path("usr/lib/big")).unwrap();
        self.write("usr/lib/big/inside", "now a folder");
    }
}

#[test]
fn going_back_gives_the_system_exactly_as_it_was() {
    let guest = Guest::new();
    let before = guest.seen_under(&["usr", "etc", "var/lib", "home/desktop/.config"]);
    let snapshot = guest.take(Reason::BeforeUpdate);

    guest.update();
    guest.write("home/desktop/.config/kwinrc", "blur=0");
    guest.write("home/desktop/.config/new-app/settings", "x");
    guest.write("home/desktop/Documents/thesis", "chapter 2");
    guest.write("var/log/syslog", "the update failed");

    restore(&guest.place, snapshot.id, Scope::System, &WORK).unwrap();
    let after = guest.seen_under(&["usr", "etc", "var/lib"]);
    for (path, was) in &before {
        if !path.starts_with("home") {
            assert_eq!(after.get(path), Some(was), "{}", path.display());
        }
    }
    assert!(
        after.keys().all(|path| before.contains_key(path)),
        "{after:?}"
    );
    // Settings only on request, documents and logs never.
    assert_eq!(guest.read("home/desktop/.config/kwinrc"), "blur=0");
    assert_eq!(guest.read("home/desktop/Documents/thesis"), "chapter 2");
    assert_eq!(guest.read("var/log/syslog"), "the update failed");
    assert_eq!(guest.read("home/desktop/.cache/thumbnail"), "png");
    // The files of the update left nothing behind.
    let objects = fs::read_dir(guest.place.links.join("link"))
        .unwrap()
        .count();
    assert_eq!(objects, 2);
    assert!(!is_interrupted(&guest.place));
    assert!(!guest.place.snapshots.join("staging").exists());

    restore(&guest.place, snapshot.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(
        guest.seen_under(&["usr", "etc", "var/lib", "home/desktop/.config"]),
        before
    );
    assert_eq!(guest.read("home/desktop/Documents/thesis"), "chapter 2");
}

#[test]
fn going_back_can_be_undone() {
    let guest = Guest::new();
    let good = guest.take(Reason::Working);
    guest.update();
    let updated = guest.seen();
    let safety = guest.take(Reason::BeforeRestore);
    restore(&guest.place, good.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(guest.read("usr/bin/kwin"), "kwin 1");
    restore(&guest.place, safety.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(guest.seen(), updated);
}

/// Stops a restore at every step in turn, by making the step fail, and lets the
/// next start finish it.
#[test]
fn a_restore_cut_short_anywhere_is_finished_by_the_next_start() {
    let folders = &["usr", "etc", "var/lib", "home"];
    for stop in 0..12 {
        let guest = Guest::new();
        let before = guest.seen_under(folders);
        let snapshot = guest.take(Reason::Working);
        guest.update();
        restore(&guest.place, snapshot.id, Scope::SystemAndSettings, &WORK).unwrap();
        // What a kill leaves: the journal, and any mix of old and new files.
        let journal = format!(
            r#"{{"snapshot":{},"scope":"system-and-settings"}}"#,
            snapshot.id
        );
        fs::write(guest.place.snapshots.join("restoring"), journal).unwrap();
        fs::create_dir_all(guest.place.snapshots.join("staging")).unwrap();
        fs::write(guest.place.snapshots.join("staging/0"), "half a fi").unwrap();
        let link = guest.place.links.join("link");
        match stop {
            0 => {}
            1 => fs::remove_file(guest.path("usr/bin/kwin")).unwrap(),
            2 => fs::remove_dir_all(guest.path("usr/share")).unwrap(),
            3 => guest.write("usr/bin/left-over", "x"),
            4 => fs::remove_file(guest.path("usr/bin/perl")).unwrap(),
            5 => fs::remove_dir_all(&link).unwrap(),
            6 => fs::write(link.join("99"), "nobody's").unwrap(),
            7 => guest.link("tawcroot:link:12345", "usr/bin/perl5"),
            8 => guest.mode("usr/lib", 0o500),
            9 => fs::remove_file(guest.path("etc/shadow")).unwrap(),
            10 => guest.write("usr/bin/kwin", "kwin 1"),
            _ => guest.update(),
        }
        assert!(delete(&guest.place, &[snapshot.id]).is_err());
        assert!(is_interrupted(&guest.place));
        finish_interrupted(&guest.place, &WORK).unwrap();
        assert!(!is_interrupted(&guest.place));
        assert_eq!(guest.seen_under(folders), before, "stopped at {stop}");
        finish_interrupted(&guest.place, &WORK).unwrap();
    }
}

#[test]
fn a_restore_that_cannot_work_changes_nothing() {
    let guest = Guest::new();
    let snapshot = guest.take(Reason::Working);
    guest.update();
    let updated = guest.seen();

    let packs = guest.place.snapshots.join("packs");
    let mut spoilt = Vec::new();
    for pack in fs::read_dir(&packs).unwrap() {
        let pack = pack.unwrap().path();
        let mut content = fs::read(&pack).unwrap();
        spoilt.push((pack.clone(), content.clone()));
        let middle = content.len() / 2;
        content[middle] ^= 0x55;
        fs::write(&pack, content).unwrap();
    }
    assert!(restore(&guest.place, snapshot.id, Scope::System, &WORK).is_err());
    assert!(!is_interrupted(&guest.place));
    assert_eq!(guest.seen(), updated);
    for (pack, content) in spoilt {
        fs::write(pack, content).unwrap();
    }

    let cancelled = Work {
        cancelled: &|| true,
        ..WORK
    };
    let error = restore(&guest.place, snapshot.id, Scope::System, &cancelled).unwrap_err();
    assert!(error.is::<Cancelled>());
    assert_eq!(guest.seen(), updated);
    assert!(restore(&guest.place, 1, Scope::System, &WORK).is_err());
    assert_eq!(guest.seen(), updated);
    restore(&guest.place, snapshot.id, Scope::System, &WORK).unwrap();
    assert_eq!(guest.read("usr/bin/kwin"), "kwin 1");
}

/// Contents that don't compress.
fn noise(length: usize, mut state: u32) -> String {
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            char::from(b'!' + (state >> 16) as u8 % 90)
        })
        .collect()
}

#[test]
fn an_update_that_was_undone_is_not_stored_twice() {
    let guest = Guest::new();
    let mesa = [noise(20 << 20, 1), noise(20 << 20, 2)];
    for version in &mesa {
        guest.write("usr/lib/libgallium.so", version);
        guest.take(Reason::BeforeUpdate);
    }
    let used = storage_used(&guest.place);
    let mut snapshots = Vec::new();
    for version in &mesa {
        guest.write("usr/lib/libgallium.so", version);
        snapshots.push(guest.take(Reason::BeforeRestore));
    }
    assert!(storage_used(&guest.place) < used + 100_000);
    let earlier: Vec<u64> = list(&guest.place).unwrap()[..2]
        .iter()
        .map(|snapshot| snapshot.id)
        .collect();
    delete(&guest.place, &earlier).unwrap();
    restore(&guest.place, snapshots[0].id, Scope::System, &WORK).unwrap();
    // Not in the message, being 20 MB.
    let is_back = guest.read("usr/lib/libgallium.so") == mesa[0];
    assert!(is_back);
}

#[test]
fn a_snapshot_stores_only_what_no_earlier_one_has() {
    let guest = Guest::new();
    let noise = noise(2_000_000, 1);
    guest.write("usr/lib/noise", &noise);
    let first = guest.take(Reason::Working);
    let used = storage_used(&guest.place);
    assert!(used > 500_000);
    // Rewritten with the same content, and one real change.
    guest.write("usr/lib/noise", &noise);
    guest.write("usr/bin/kwin", "kwin 2");
    let second = guest.take(Reason::Working);
    assert!(storage_used(&guest.place) < used + 20_000);
    assert_ne!(first.system, second.system);
    // The first can go without the second losing anything.
    delete(&guest.place, &[first.id]).unwrap();
    fs::remove_dir_all(guest.path("usr/lib")).unwrap();
    restore(&guest.place, second.id, Scope::System, &WORK).unwrap();
    assert_eq!(guest.read("usr/lib/noise"), noise);
    delete(&guest.place, &[second.id]).unwrap();
    assert_eq!(storage_used(&guest.place), 0);
}

#[test]
fn contents_that_are_mostly_gone_are_not_kept_for_what_is_left() {
    let guest = Guest::new();
    for n in 0..20 {
        guest.write(&format!("usr/games/{n}"), &format!("{n}").repeat(200_000));
    }
    let old = guest.take(Reason::Working);
    for n in 1..20 {
        fs::remove_file(guest.path(&format!("usr/games/{n}"))).unwrap();
    }
    fs::remove_file(guest.path("usr/lib/big")).unwrap();
    let new = guest.take(Reason::Working);
    let stored = |snapshot: &Snapshot| -> u64 {
        let info = guest.place.snapshots.join(format!("{}.json", snapshot.id));
        let info: serde_json::Value = serde_json::from_slice(&fs::read(info).unwrap()).unwrap();
        let packs = info["packs"].as_array().unwrap().iter();
        packs.map(|pack| pack["size"].as_u64().unwrap()).sum()
    };
    assert!(stored(&old) > 10_000_000);
    assert!(stored(&new) < 1_000_000);
    delete(&guest.place, &[old.id]).unwrap();
    fs::remove_file(guest.path("usr/games/0")).unwrap();
    restore(&guest.place, new.id, Scope::System, &WORK).unwrap();
    assert_eq!(guest.read("usr/games/0").len(), 200_000);
}

#[test]
fn nothing_is_taken_while_the_system_stays_the_same() {
    let guest = Guest::new();
    let since = |created| Request {
        reason: Reason::Working,
        unless_since: Some(created),
        reserve: 0,
    };
    let first = take(&guest.place, since(0), &WORK).unwrap().unwrap();
    // What Portal and running programs write anyway.
    guest.write("etc/resolv.conf", "nameserver 1.1.1.1");
    guest.write("var/lib/dpkg/lock", "x");
    guest.write("var/lib/new/state", "x");
    guest.write("usr/lib/python3/__pycache__/os.pyc", "x");
    guest.write("usr/bin/kwin", "kwin 1");
    guest.mode("usr/bin/kwin", 0o755);
    assert!(take(&guest.place, since(first.created), &WORK)
        .unwrap()
        .is_none());
    assert_eq!(list(&guest.place).unwrap().len(), 1);
    // Too old to count.
    let second = take(&guest.place, since(first.created + 1), &WORK)
        .unwrap()
        .unwrap();
    assert_eq!(second.system, first.system);
    guest.write("etc/fstab", "x");
    assert!(take(&guest.place, since(0), &WORK).unwrap().is_some());
}

#[test]
fn a_snapshot_knows_whether_its_system_ever_worked() {
    let guest = Guest::new();
    assert!(!guest.take(Reason::Manual).works);
    // Found out later, without another snapshot.
    let request = Request {
        unless_since: Some(0),
        ..because(Reason::Working)
    };
    assert!(take(&guest.place, request, &WORK).unwrap().is_none());
    assert!(list(&guest.place).unwrap()[0].works);
    assert!(guest.take(Reason::BeforeUpdate).works);
    guest.write("usr/bin/kwin", "kwin 2");
    assert!(!guest.take(Reason::BeforeRestore).works);
}

#[test]
fn large_app_data_and_caches_are_left_out_and_left_alone() {
    let guest = Guest::new();
    let large = |path: &str, size: u64| {
        guest.write(path, "");
        fs::File::create(guest.path(path))
            .unwrap()
            .set_len(size)
            .unwrap();
    };
    large("home/desktop/.local/share/Steam/game", 300 << 20);
    guest.write("home/desktop/.local/share/Steam/save", "level 1");
    guest.write("home/desktop/.local/share/konsole/profile", "dark");
    guest.write(
        "home/desktop/.config/browser/Cache/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    );
    guest.write("home/desktop/.config/browser/Cache/page", "old");
    // What tawcroot knows about the programs that run.
    guest.write(".tawcroot-shm-v1", "1 segment");
    let snapshot = guest.take(Reason::Working);
    assert!(storage_used(&guest.place) < 5 << 20);
    guest.write(".tawcroot-shm-v1", "2 segments");
    assert_eq!(guest.take(Reason::Working).system, snapshot.system);

    guest.write("home/desktop/.local/share/Steam/save", "level 2");
    guest.write("home/desktop/.local/share/konsole/profile", "light");
    guest.write("home/desktop/.config/browser/Cache/page", "new");
    large("home/desktop/.local/share/later/game", 300 << 20);
    guest.write("home/desktop/.local/share/small/file", "x");
    restore(&guest.place, snapshot.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(
        guest.read("home/desktop/.local/share/Steam/save"),
        "level 2"
    );
    assert_eq!(
        guest.read("home/desktop/.local/share/konsole/profile"),
        "dark"
    );
    assert_eq!(guest.read("home/desktop/.config/browser/Cache/page"), "new");
    assert_eq!(guest.read(".tawcroot-shm-v1"), "2 segments");
    assert!(guest.path("home/desktop/.local/share/later/game").exists());
    assert!(!guest.path("home/desktop/.local/share/small").exists());
}

#[test]
fn documents_follow_an_account_that_was_renamed_since() {
    let guest = Guest::new();
    let snapshot = guest.take(Reason::Working);
    guest.write("etc/passwd", "ada:x:1000:1000:Ada:/home/ada:/bin/bash\n");
    guest.write(DESKTOP_USER_FILE_REL, "ada");
    fs::rename(guest.path("home/desktop"), guest.path("home/ada")).unwrap();
    guest.write("home/ada/Documents/thesis", "chapter 3");
    guest.write("home/ada/.config/kwinrc", "blur=0");
    guest.write("home/ada/.config/added", "x");
    let renamed = guest.seen();
    let safety = guest.take(Reason::BeforeRestore);

    restore(&guest.place, snapshot.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(guest.read("home/desktop/Documents/thesis"), "chapter 3");
    assert_eq!(guest.read("home/desktop/.config/kwinrc"), "blur=1");
    assert!(!guest.path("home/desktop/.config/added").exists());
    assert!(!guest.path("home/ada").exists());

    restore(&guest.place, safety.id, Scope::System, &WORK).unwrap();
    assert_eq!(guest.read("home/ada/Documents/thesis"), "chapter 3");
    assert_eq!(guest.read("home/ada/.config/kwinrc"), "blur=1");
    restore(&guest.place, safety.id, Scope::SystemAndSettings, &WORK).unwrap();
    let mut seen = guest.seen();
    seen.retain(|path, _| path != Path::new("home/ada") && path != Path::new("home"));
    for (path, was) in seen {
        assert_eq!(renamed.get(&path), Some(&was), "{}", path.display());
    }
}

#[test]
fn a_full_storage_is_noticed_before_anything_is_written() {
    let guest = Guest::new();
    let request = Request {
        reserve: u64::MAX / 2,
        ..because(Reason::Working)
    };
    let error = take(&guest.place, request, &WORK).unwrap_err();
    assert!(error.is::<NoRoom>());
    assert!(list(&guest.place).unwrap().is_empty());
}

#[test]
fn leftovers_of_a_killed_snapshot_are_swept_away() {
    let guest = Guest::new();
    fs::create_dir_all(guest.place.snapshots.join("packs")).unwrap();
    fs::create_dir_all(guest.place.snapshots.join("trees")).unwrap();
    fs::write(guest.place.snapshots.join("packs/5-0"), "x").unwrap();
    fs::write(guest.place.snapshots.join("trees/5"), "x").unwrap();
    guest.take(Reason::Working);
    assert!(!guest.place.snapshots.join("packs/5-0").exists());
    assert!(!guest.place.snapshots.join("trees/5").exists());
    // One a newer Portal took may use any of them.
    fs::write(guest.place.snapshots.join("6.json"), r#"{"format":99}"#).unwrap();
    fs::write(guest.place.snapshots.join("packs/6-0"), "x").unwrap();
    guest.take(Reason::Working);
    assert!(guest.place.snapshots.join("packs/6-0").exists());
}

const DAY: u64 = 24 * 60 * 60;

/// A snapshot with made-up facts.
fn made_up(template: &Snapshot, id: u64, created: u64, reason: Reason, system: u128) -> Snapshot {
    let mut snapshot = template.clone();
    snapshot.id = id;
    snapshot.created = created;
    snapshot.reason = reason;
    snapshot.works = reason == Reason::Working;
    snapshot.system.0 = system.to_be_bytes();
    snapshot
}

#[test]
fn a_year_of_daily_updates_keeps_a_few_snapshots_of_useful_ages() {
    let template = Guest::new().take(Reason::Working);
    let mut kept: Vec<Snapshot> = Vec::new();
    let mut with_an_old_one = 0;
    for day in 0..365u64 {
        let now = 1_000 * DAY + day * DAY;
        for (step, reason) in [Reason::BeforeUpdate, Reason::Working]
            .into_iter()
            .enumerate()
        {
            let system = u128::from(day + step as u64);
            let now = now + step as u64;
            kept.push(made_up(
                &template,
                day * 2 + step as u64,
                now,
                reason,
                system,
            ));
            let gone = expired(&kept, now, false);
            kept.retain(|snapshot| !gone.contains(&snapshot.id));
        }
        assert!(kept.len() <= 5, "day {day}: {}", kept.len());
        let age = |snapshot: &Snapshot| (now - snapshot.created.min(now)) / DAY;
        // Before today's update, and after it.
        assert!(kept.iter().filter(|snapshot| age(snapshot) == 0).count() >= 2);
        assert!(day == 0 || kept.iter().any(|snapshot| (1..7).contains(&age(snapshot))));
        with_an_old_one += usize::from(kept.iter().any(|snapshot| age(snapshot) >= 7));
    }
    assert!(with_an_old_one > 250, "{with_an_old_one}");
}

#[test]
fn snapshots_of_the_user_and_the_last_that_worked_are_never_deleted() {
    let template = Guest::new().take(Reason::Working);
    let now = 1_000 * DAY;
    let snapshots = [
        made_up(&template, 1, now - 400 * DAY, Reason::Manual, 1),
        made_up(&template, 2, now - 300 * DAY, Reason::Working, 2),
        made_up(&template, 3, now - 9 * DAY, Reason::BeforeRestore, 2),
        made_up(&template, 4, now - 8 * DAY, Reason::BeforeUpdate, 3),
        made_up(&template, 5, now - DAY / 2, Reason::BeforeRestore, 3),
        made_up(&template, 6, now, Reason::BeforeUpdate, 4),
    ];
    assert_eq!(expired(&snapshots, now, false), [3]);
    assert_eq!(expired(&snapshots, now, true), [3, 4, 5, 6]);
    assert!(expired(&[], now, true).is_empty());
}

#[test]
fn a_broken_desktop_first_loses_the_last_change_only() {
    let template = Guest::new().take(Reason::Working);
    let system = |n: u128| made_up(&template, 0, 0, Reason::Manual, n).system;
    let snapshots = [
        made_up(&template, 1, 10, Reason::Working, 1),
        made_up(&template, 2, 20, Reason::BeforeUpdate, 2),
        made_up(&template, 3, 30, Reason::BeforeRestore, 3),
    ];
    let first = fallback(&snapshots, system(9), 0).unwrap();
    assert_eq!((first.snapshot, first.scope), (2, Scope::System));
    let second = fallback(&snapshots, system(9), 1).unwrap();
    assert_eq!(
        (second.snapshot, second.scope),
        (1, Scope::SystemAndSettings)
    );
    assert_eq!(fallback(&snapshots, system(9), 2), None);
    // It worked with this system, so that is not to blame.
    let settings = fallback(&snapshots, system(1), 0).unwrap();
    assert_eq!(
        (settings.snapshot, settings.scope),
        (1, Scope::SystemAndSettings)
    );
    assert_eq!(fallback(&snapshots, system(1), 1), None);
    assert_eq!(fallback(&[], system(1), 0), None);
}

#[test]
fn portal_starts_a_desktop_again_before_it_goes_back() {
    let now = 1_800_000_000;
    let mut recovery = Recovery::after(None, "kwin-crash", now);
    let mut steps = Vec::new();
    // Each start fails.
    for _ in 0..4 {
        let step = recovery.next();
        steps.push(step);
        recovery.stage = match step {
            Step::StartAgain => {
                recovery.started_again_at = now;
                Stage::StartedAgain
            }
            Step::GoBack(times) if times < 2 => Stage::WentBack(times + 1),
            _ => Stage::LeftToUser,
        };
        recovery = Recovery::after(Some(recovery), "startup-timeout", now + 60);
    }
    assert_eq!(
        steps,
        [
            Step::StartAgain,
            Step::GoBack(0),
            Step::GoBack(1),
            Step::GoBack(2)
        ]
    );
    assert_eq!(recovery.next(), Step::AskUser);
    assert_eq!(recovery.reason, "kwin-crash");
    // Until the desktop runs again: then the next failure is a new one.
    assert_eq!(recovery.clone().over(), None);
    let back = Recovery {
        stage: Stage::WentBack(1),
        ..recovery
    };
    let told = back.over().unwrap();
    assert_eq!(told.stage, Stage::Recovered);
    assert_eq!(
        Recovery::after(Some(told), "another", now).next(),
        Step::StartAgain
    );
    // One the user left before it had run for long, and a failure much later.
    let started = Recovery {
        stage: Stage::StartedAgain,
        started_again_at: now,
        ..Recovery::default()
    };
    let next = |later| Recovery::after(Some(started.clone()), "kwin-crash", now + later).next();
    assert_eq!(next(60), Step::GoBack(0));
    assert_eq!(next(86_400), Step::StartAgain);
}

/// Nothing could bring back what a restore overwrote in such a folder.
#[test]
fn an_app_folder_that_became_too_large_is_left_alone() {
    let guest = Guest::new();
    let profile = "home/desktop/.config/browser";
    guest.write(&format!("{profile}/bookmarks"), "old");
    guest.write(&format!("{profile}/gone"), "old");
    let snapshot = guest.take(Reason::Manual);
    guest.write(&format!("{profile}/bookmarks"), "new");
    fs::remove_file(guest.path(&format!("{profile}/gone"))).unwrap();
    let large = fs::File::create(guest.path(&format!("{profile}/history"))).unwrap();
    large.set_len(300 << 20).unwrap();
    guest.write("home/desktop/.config/kwinrc", "blur=0");
    guest.take(Reason::BeforeRestore);
    restore(&guest.place, snapshot.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(guest.read(&format!("{profile}/bookmarks")), "new");
    assert!(!guest.path(&format!("{profile}/gone")).exists());
    assert!(guest.path(&format!("{profile}/history")).exists());
    assert_eq!(guest.read("home/desktop/.config/kwinrc"), "blur=1");
}

/// Under `PRoot` a hard-linked document was a symlink to a file in the system.
#[test]
fn documents_that_proot_kept_among_the_system_stay_as_they_are() {
    let guest = Guest::new();
    let names = [
        ".proot.l2s/thesis0001",
        ".proot.l2s/old0001",
        ".proot.l2s/new0001",
    ];
    guest.write(names[0], "chapter 1");
    guest.write(names[1], "deleted since");
    let snapshot = guest.take(Reason::Manual);
    guest.write(names[0], "chapter 2");
    fs::remove_file(guest.path(names[1])).unwrap();
    guest.write(names[2], "made since");
    restore(&guest.place, snapshot.id, Scope::SystemAndSettings, &WORK).unwrap();
    assert_eq!(
        names.map(|name| guest.read(name)),
        ["chapter 2", "deleted since", "made since"]
    );
}

#[test]
fn a_cancelled_snapshot_leaves_nothing_stored() {
    let guest = Guest::new();
    guest.write("usr/lib/large", &noise(48 << 20, 7));
    let steps = std::sync::atomic::AtomicU32::new(0);
    let work = Work {
        threads: 1,
        cancelled: &|| steps.load(std::sync::atomic::Ordering::Relaxed) > 3,
        progress: &|_| {
            steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        },
    };
    let error = take(&guest.place, because(Reason::Manual), &work).unwrap_err();
    assert!(error.is::<Cancelled>(), "{error:?}");
    assert_eq!(storage_used(&guest.place), 0);
}

fn header() -> Header {
    Header::new("Uni work".into(), GuestDistro::ArchArm, 1_800_000_000)
}

fn backup_of(guest: &Guest) -> Vec<u8> {
    let mut backup = Vec::new();
    archive::write(&guest.place, header(), &mut backup, &WORK).unwrap();
    backup
}

#[test]
fn a_backup_brings_everything_back_elsewhere() {
    let guest = Guest::new();
    guest.write(
        &format!("home/desktop/{}/{}", "a".repeat(200), "b".repeat(200)),
        "long",
    );
    let backup = backup_of(&guest);
    let other = Guest::empty();
    let size = Some(backup.len() as u64);
    let read = archive::read(backup.as_slice(), size, &other.place, &WORK, |_| Ok(())).unwrap();
    assert_eq!(
        (read.name.as_str(), read.distro),
        ("Uni work", GuestDistro::ArchArm)
    );
    let mut expected = guest.seen();
    // Caches are not worth their size.
    for path in [
        "tmp/socket-file",
        "var/cache/apt/archives/kwin.deb",
        "home/desktop/.cache/thumbnail",
    ] {
        expected.remove(Path::new(path)).unwrap();
    }
    assert_eq!(other.seen(), expected);
    // It is a workspace like any other.
    let snapshot = other.take(Reason::Working);
    other.update();
    restore(&other.place, snapshot.id, Scope::System, &WORK).unwrap();
    assert_eq!(other.read("usr/bin/kwin"), "kwin 1");
}

#[test]
fn any_tar_unpacks_a_backup() {
    let guest = Guest::new();
    let backup = backup_of(&guest);
    let dir = tempfile::tempdir().unwrap();
    let unpacked = zstd::decode_all(backup.as_slice()).unwrap();
    fs::write(dir.path().join("backup.tar"), unpacked).unwrap();
    let status = std::process::Command::new("tar")
        .args(["-xf", "backup.tar"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let file = |path: &str| fs::metadata(dir.path().join("workspace").join(path)).unwrap();
    assert_eq!(file("usr/bin/perl").ino(), file("usr/bin/perl5").ino());
    assert_eq!(file("home/desktop/Documents/thesis").len(), 9);
}

#[test]
fn an_incomplete_or_foreign_file_is_refused() {
    let backup = backup_of(&Guest::new());
    let refused = |content: &[u8]| {
        let other = Guest::empty();
        let error = archive::read(content, None, &other.place, &WORK, |_| Ok(())).unwrap_err();
        *error
            .downcast_ref::<Unreadable>()
            .unwrap_or_else(|| panic!("{error:?}"))
    };
    for cut in [backup.len() - 1, backup.len() - 5, backup.len() / 2] {
        assert!(
            matches!(refused(&backup[..cut]), Unreadable::Damaged),
            "{cut}"
        );
    }
    assert!(matches!(refused(b""), Unreadable::NotABackup));
    assert!(matches!(
        refused(b"PK\x03\x04 a zip file"),
        Unreadable::NotABackup
    ));
    let pack = |name: &str, content: &str| {
        let mut archive = tar::Builder::new(Vec::new());
        let mut entry = tar::Header::new_gnu();
        entry.set_size(content.len() as u64);
        archive
            .append_data(&mut entry, name, content.as_bytes())
            .unwrap();
        zstd::encode_all(archive.into_inner().unwrap().as_slice(), 1).unwrap()
    };
    assert!(matches!(
        refused(&pack("photo.jpg", "x")),
        Unreadable::NotABackup
    ));
    let newer = r#"{"format":2,"future":true}"#;
    assert!(matches!(
        refused(&pack("portal-backup.json", newer)),
        Unreadable::NewerPortal
    ));
}

/// Runs `change` at the first sign of progress, in the middle of a backup.
fn backup_while(guest: &Guest, change: impl Fn() + Sync) -> Vec<u8> {
    let once = std::sync::Once::new();
    let mut backup = Vec::new();
    let work = Work {
        threads: 1,
        cancelled: &|| false,
        progress: &|_| once.call_once(&change),
    };
    archive::write(&guest.place, header(), &mut backup, &work).unwrap();
    backup
}

#[test]
fn a_backup_of_a_desktop_in_use_is_what_there_was_at_its_end() {
    let guest = Guest::new();
    let home = "home/desktop";
    guest.write(&format!("{home}/data-journal"), "undo this");
    guest.write(&format!("{home}/folder/inside"), "x");
    guest.write(&format!("{home}/file"), "x");
    guest.write(&format!("{home}/moved"), "x");
    let backup = backup_while(&guest, || {
        fs::remove_file(guest.path(&format!("{home}/data-journal"))).unwrap();
        fs::remove_dir_all(guest.path(&format!("{home}/folder"))).unwrap();
        guest.link("moved", &format!("{home}/folder"));
        fs::remove_file(guest.path(&format!("{home}/file"))).unwrap();
        guest.write(&format!("{home}/file/inside"), "y");
        guest.write(&format!("{home}/new"), "y");
    });
    let other = Guest::empty();
    archive::read(backup.as_slice(), None, &other.place, &WORK, |_| Ok(())).unwrap();
    let home = Path::new(home);
    let mut expected = guest.seen();
    expected.retain(|path, _| path.starts_with(home));
    let mut seen = other.seen();
    seen.retain(|path, _| path.starts_with(home));
    // When a folder last changed is not the same after files were replaced.
    let without_times = |seen: BTreeMap<PathBuf, String>| -> BTreeMap<PathBuf, String> {
        seen.into_iter()
            .map(|(path, what)| match what.strip_prefix("folder ") {
                Some(_) => (path, "folder".into()),
                None => (path, what),
            })
            .collect()
    };
    let (seen, mut expected) = (without_times(seen), without_times(expected));
    expected.remove(&home.join(".cache/thumbnail"));
    assert_eq!(seen, expected);
}

/// A backup may come from anyone.
#[test]
fn a_backup_cannot_write_outside_its_workspace() {
    let outside = tempfile::tempdir().unwrap();
    use tar::EntryType::{Directory, Link, Regular, Symlink};
    let unpack = |entries: &[(tar::EntryType, &str, &str)]| {
        let mut archive = tar::Builder::new(Vec::new());
        let add = |archive: &mut tar::Builder<Vec<u8>>, kind, name: &str, content: &str| {
            let mut entry = tar::Header::new_gnu();
            entry.set_entry_type(kind);
            entry.set_mode(0o755);
            let bytes = name.as_bytes();
            entry.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
            if kind == Regular {
                entry.set_size(content.len() as u64);
            } else {
                entry.set_size(0);
                let target = content.as_bytes();
                entry.as_old_mut().linkname[..target.len()].copy_from_slice(target);
            }
            entry.set_cksum();
            let content = if kind == Regular { content } else { "" };
            archive.append(&entry, content.as_bytes()).unwrap();
        };
        let description = serde_json::to_string(&header()).unwrap();
        add(&mut archive, Regular, "portal-backup.json", &description);
        for (kind, name, content) in entries {
            add(&mut archive, *kind, name, content);
        }
        let packed = zstd::encode_all(archive.into_inner().unwrap().as_slice(), 1).unwrap();
        let other = Guest::empty();
        archive::read(packed.as_slice(), None, &other.place, &WORK, |_| Ok(()))
    };
    let escape = |entries: &[(tar::EntryType, &str, &str)]| {
        assert!(unpack(entries).is_err(), "{entries:?}");
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    };
    let target = outside.path().to_str().unwrap();
    escape(&[(Regular, "workspace/../../evil", "x")]);
    escape(&[(Regular, "/evil", "x")]);
    escape(&[(Regular, "workspace//evil", "x")]);
    escape(&[
        (Symlink, "workspace/out", target),
        (Regular, "workspace/out/evil", "x"),
    ]);
    escape(&[
        (Directory, "workspace/out", ""),
        (Symlink, "workspace/out", target),
        (Regular, "workspace/out/evil", "x"),
    ]);
    escape(&[(Link, "workspace/passwd", "/etc/passwd")]);
    escape(&[
        (Symlink, "workspace/out", target),
        (Link, "workspace/file", "workspace/out"),
    ]);
    // The target of a hard link may be a file of Portal's own.
    let secret = outside.path().join("secret");
    fs::write(&secret, "x").unwrap();
    let other = unpack(&[
        (Symlink, "workspace/out", target),
        (Link, "workspace/file", "workspace/out/secret"),
    ]);
    assert!(other.is_err());
    assert_eq!(fs::read_to_string(&secret).unwrap(), "x");
    // Neither may the list of what to delete lead out.
    let _ = unpack(&[
        (Symlink, "workspace/out", target),
        (
            Regular,
            "portal-removed",
            "workspace/out/secret\0workspace/../secret\0",
        ),
    ]);
    assert_eq!(fs::read_to_string(&secret).unwrap(), "x");
}
