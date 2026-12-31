//! Host-testable policy for Arch Linux ARM package updates inside the guest.
//!
//! An Arch workspace updates the Arch way: one full `pacman -Syu`, never a
//! partial upgrade. Portal's platform packages (the Anland `KWin`, KGSL Mesa
//! and `XWayland`) come from the `[portal]` repository, which the image's
//! pacman.conf lists before `[core]` and `[extra]`, so they shadow Arch
//! Linux ARM's builds. They depend on the exact Qt and LLVM they were built
//! against, so pacman itself refuses an upgrade that would pair them with an
//! ABI they do not match; that upgrade waits until `[portal]` publishes a
//! rebuild.
//!
//! The background check never touches the live sync databases: refreshing
//! them alone (`pacman -Sy`) would turn the user's next `pacman -S` into a
//! partial upgrade. It refreshes a private copy whose `local` is the live
//! one ([`CHECK_DB_GUEST`]) and asks pacman for the exact transaction with
//! `-Sup`, which takes no lock. A plan pacman cannot resolve is reported as
//! held rather than offered, because installing it would fail the same way.
//!
//! The Android wrapper (`src/android/guest/system_updates.rs`) runs pacman
//! and owns the UI state; this module only parses and decides.

use crate::core::system_updates::PendingUpdate;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::Path,
};

/// Guest directory of the private sync databases the check refreshes.
pub const CHECK_DB_GUEST: &str = "/var/lib/localdesktop/pacman-check";
/// Guest-relative lock pacman holds for the whole of a transaction.
pub const LIVE_LOCK_REL: &str = "var/lib/pacman/db.lck";

/// Whether a running process holds the package database lock at `lock`.
///
/// libalpm keeps the file open for as long as it holds the lock, whatever the
/// program using it is called (pacman, yay, Discover's `PackageKit`). One that is
/// killed leaves the file behind with nobody holding it. Guest processes run
/// as Portal's own user, so Portal can see what each has open.
#[cfg(unix)]
pub fn lock_is_held(lock: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let wanted = match fs::symlink_metadata(lock) {
        Ok(metadata) => (metadata.dev(), metadata.ino()),
        Err(error) => return error.kind() != std::io::ErrorKind::NotFound,
    };
    let Ok(processes) = fs::read_dir("/proc") else {
        return true;
    };
    processes.flatten().any(|process| {
        process
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            && fs::read_dir(process.path().join("fd")).is_ok_and(|files| {
                files.flatten().any(|file| {
                    fs::metadata(file.path()).is_ok_and(|open| (open.dev(), open.ino()) == wanted)
                })
            })
    })
}

/// Guest-relative directory of pacman's installed-package database.
pub const LOCAL_DB_REL: &str = "var/lib/pacman/local";
/// The repository Portal's platform packages come from.
pub const PLATFORM_REPO: &str = "portal";
/// Packages whose installed build must stay `[portal]`'s: Arch Linux ARM's
/// builds have no Anland backend or KGSL driver and leave the desktop black.
pub const PLATFORM_PACKAGES: &[&str] = &[
    "kwin",
    "mesa",
    "vulkan-freedreno",
    "vulkan-mesa-implicit-layers",
    "xorg-xwayland",
];
/// Keyrings that must update in their own transaction first, so packages
/// signed with a newly added key verify.
pub const KEYRING_PACKAGES: &[&str] = &["archlinuxarm-keyring", "archlinux-keyring"];
/// `--print-format` that [`parse_plan`] reads.
pub const PLAN_FORMAT: &str = "%r %n %v";

/// Shell commands that refresh the private sync databases. The live sync
/// databases and their signatures seed missing copies, including repositories
/// installed after the first check. A lock left by a check that was killed is
/// cleared: nothing but Portal's serialised checks uses this directory.
pub fn check_refresh_command() -> String {
    format!(
        "umask 022 && mkdir -p {CHECK_DB_GUEST}/sync && \
         chmod 0755 {CHECK_DB_GUEST} {CHECK_DB_GUEST}/sync && \
         ln -sfn /var/lib/pacman/local {CHECK_DB_GUEST}/local && \
         rm -f {CHECK_DB_GUEST}/db.lck && \
         for db in /var/lib/pacman/sync/*.db; do \
             [ -f \"$db\" ] && [ ! -e \"{CHECK_DB_GUEST}/sync/${{db##*/}}\" ] || continue; \
             cp -p \"$db\" {CHECK_DB_GUEST}/sync/ || exit 1; \
             if [ -f \"$db.sig\" ]; then cp -p \"$db.sig\" {CHECK_DB_GUEST}/sync/ || exit 1; fi; \
         done && \
         pacman -Sy --dbpath {CHECK_DB_GUEST} --logfile /dev/null --noprogressbar"
    )
}

/// The command that prints the transaction a full upgrade would carry out
/// from the private databases, one `repo name version` line per package.
pub fn check_plan_command() -> String {
    format!(
        "pacman -Sup --dbpath {CHECK_DB_GUEST} --logfile /dev/null --noprogressbar \
         --print-format '{PLAN_FORMAT}'"
    )
}

/// One package of a planned transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedPackage {
    pub repo: String,
    pub name: String,
    pub version: String,
}

/// Parse `pacman -Sup --print-format '%r %n %v'` output. Anything that is
/// not exactly three fields (warnings, pacman's own chatter) is skipped.
pub fn parse_plan(stdout: &str) -> Vec<PlannedPackage> {
    stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (repo, name, version) = (fields.next()?, fields.next()?, fields.next()?);
            if fields.next().is_some() || repo.ends_with(':') || line.starts_with(' ') {
                return None;
            }
            Some(PlannedPackage {
                repo: repo.to_owned(),
                name: name.to_owned(),
                version: version.to_owned(),
            })
        })
        .collect()
}

/// Why pacman could not prepare the transaction: its `::` detail lines
/// (`:: installing qt6-base (6.12.2-1) breaks dependency 'qt6-base=6.12.1'
/// required by kwin`), else its `error:` lines.
pub fn plan_failure(stderr: &str) -> Vec<String> {
    let details: Vec<String> = stderr
        .lines()
        .filter_map(|line| line.trim().strip_prefix(":: "))
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    if !details.is_empty() {
        return details;
    }
    stderr
        .lines()
        .filter_map(|line| line.trim().strip_prefix("error: "))
        .map(|line| line.trim().to_owned())
        .collect()
}

/// A short reason for a held upgrade, naming the Portal package that holds
/// it when there is one: `KWin is waiting for Portal's build for qt6-base
/// 6.12.2`.
pub fn held_summary(failure: &[String]) -> String {
    for line in failure {
        // installing <pkg> (<ver>) breaks dependency '<dep>' required by <owner>
        if let Some(rest) = line.strip_prefix("installing ") {
            if let Some((what, owner)) = rest.split_once(" required by ") {
                let owner = owner.trim();
                if PLATFORM_PACKAGES.contains(&owner) {
                    let (package, version) =
                        what.split_once(" (").map_or((what, ""), |(package, rest)| {
                            (package, rest.split_once(')').map_or("", |(v, _)| v))
                        });
                    return format!(
                        "{} is waiting for Portal's build for {package} {version}",
                        platform_label(owner)
                    )
                    .trim_end()
                    .to_owned();
                }
            }
        }
    }
    failure
        .first()
        .cloned()
        .unwrap_or_else(|| "pacman could not plan the upgrade".to_owned())
}

fn platform_label(package: &str) -> &str {
    match package {
        "kwin" => "KWin",
        "xorg-xwayland" => "Xwayland",
        "mesa" | "vulkan-freedreno" | "vulkan-mesa-implicit-layers" => "The graphics driver",
        other => other,
    }
}

/// Reasons to refuse a plan: a platform package that would come from a
/// repository other than `[portal]`. pacman.conf's repository order should
/// make this impossible; this is the second lock on the same door.
pub fn plan_violations(plan: &[PlannedPackage]) -> Vec<String> {
    plan.iter()
        .filter(|package| {
            PLATFORM_PACKAGES.contains(&package.name.as_str()) && package.repo != PLATFORM_REPO
        })
        .map(|package| {
            format!(
                "would replace Portal's {} with the {} build",
                package.name, package.repo
            )
        })
        .collect()
}

/// Whether the plan updates a keyring, which then goes first on its own.
pub fn plan_updates_keyring(plan: &[PlannedPackage]) -> Option<&'static str> {
    KEYRING_PACKAGES
        .iter()
        .copied()
        .find(|keyring| plan.iter().any(|package| package.name == *keyring))
}

/// Pending updates for the UI from a plan and the installed versions.
/// Packages the upgrade newly pulls in have an empty `from`.
pub fn pending_from_plan(
    plan: &[PlannedPackage],
    installed: &HashMap<String, String>,
) -> Vec<PendingUpdate> {
    plan.iter()
        .map(|package| PendingUpdate {
            package: package.name.clone(),
            from: installed.get(&package.name).cloned().unwrap_or_default(),
            to: package.version.clone(),
            security: false,
        })
        .collect()
}

/// `(name, version)` from one local database `desc` file.
pub fn parse_desc(text: &str) -> Option<(String, String)> {
    let mut name = None;
    let mut version = None;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        match line.trim() {
            "%NAME%" => name = lines.next().map(|value| value.trim().to_owned()),
            "%VERSION%" => version = lines.next().map(|value| value.trim().to_owned()),
            _ => {}
        }
        if name.is_some() && version.is_some() {
            break;
        }
    }
    Some((
        name.filter(|n| !n.is_empty())?,
        version.filter(|v| !v.is_empty())?,
    ))
}

/// Installed package versions from pacman's local database under `root`.
pub fn installed_versions(root: &Path) -> std::io::Result<HashMap<String, String>> {
    let mut installed = HashMap::new();
    for entry in fs::read_dir(root.join(LOCAL_DB_REL))? {
        let Ok(entry) = entry else { continue };
        if let Ok(text) = fs::read_to_string(entry.path().join("desc")) {
            if let Some((name, version)) = parse_desc(&text) {
                installed.insert(name, version);
            }
        }
    }
    Ok(installed)
}

/// The package name of a local database entry (`name-pkgver-pkgrel`; a
/// version and release never contain `-`).
pub fn entry_package_name(entry: &str) -> Option<&str> {
    let mut parts = entry.rsplitn(3, '-');
    let (_release, _version, name) = (parts.next()?, parts.next()?, parts.next()?);
    (!name.is_empty()).then_some(name)
}

/// Local database entries an interrupted transaction left half-written
/// (no `desc`). pacman refuses every transaction while one exists, so they
/// are dropped and their packages reinstalled over whatever files landed.
pub fn broken_local_entries(root: &Path) -> Vec<(String, std::path::PathBuf)> {
    let Ok(entries) = fs::read_dir(root.join(LOCAL_DB_REL)) else {
        return Vec::new();
    };
    let mut broken: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir() && !entry.path().join("desc").is_file())
        .filter_map(|entry| {
            let dir = entry.file_name().to_string_lossy().into_owned();
            Some((entry_package_name(&dir)?.to_owned(), entry.path()))
        })
        .collect();
    broken.sort();
    broken
}

/// The local database entries there were before first setup's package install,
/// one a line. It exists from before the first change until pacman is done.
pub const SETUP_BEFORE_REL: &str = "var/lib/localdesktop/setup-packages-before";

/// Notes what is installed before first setup changes any package. When an
/// earlier run was cut short, returns the packages it had changed instead, to
/// be reinstalled over whatever files landed: pacman records a package before
/// its files are all unpacked, and runs its hooks only at the very end.
pub fn begin_setup_install(root: &Path) -> anyhow::Result<Option<Vec<String>>> {
    let journal = root.join(SETUP_BEFORE_REL);
    let before = match fs::read_to_string(&journal) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let broken = broken_local_entries(root);
    let mut now = BTreeSet::new();
    for entry in fs::read_dir(root.join(LOCAL_DB_REL))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            now.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    let mut changed: BTreeSet<String> = broken.iter().map(|(name, _)| name.clone()).collect();
    if let Some(before) = &before {
        let before: BTreeSet<String> = before.lines().map(str::to_owned).collect();
        changed.extend(
            now.symmetric_difference(&before)
                .filter_map(|entry| entry_package_name(entry))
                .map(str::to_owned),
        );
    } else {
        if let Some(parent) = journal.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut entries: Vec<&str> = now
            .iter()
            .filter(|entry| {
                !broken
                    .iter()
                    .any(|(_, path)| path.file_name().is_some_and(|name| name == entry.as_str()))
            })
            .map(String::as_str)
            .collect();
        entries.push("");
        crate::core::provisioning::write_atomic(&journal, entries.join("\n").as_bytes())?;
    }
    // pacman refuses every transaction while one of these exists.
    for (_, path) in &broken {
        fs::remove_dir_all(path)?;
    }
    Ok((before.is_some() || !broken.is_empty()).then(|| changed.into_iter().collect()))
}

/// pacman finished; the next install starts from what is there now.
pub fn finish_setup_install(root: &Path) -> std::io::Result<()> {
    match fs::remove_file(root.join(SETUP_BEFORE_REL)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Turns pacman's line output during `-Syu --noconfirm --noprogressbar`
/// into progress for one update step (0–95; the rest is verification).
///
/// With its output redirected pacman prints one line per event:
/// ` core downloading...` while syncing, `:: Retrieving packages...`, then
/// ` foo-1.0-1-aarch64 downloading...` per package, `checking ...` phases,
/// `upgrading foo...` / `installing foo...` per package and `(1/4) ...` per
/// post-transaction hook.
#[derive(Debug, Default)]
pub struct PacmanProgress {
    total: usize,
    downloaded: usize,
    changed: usize,
    retrieving: bool,
    last_error: Option<String>,
}

impl PacmanProgress {
    /// `total` is the planned package count, from `-Sup`.
    pub fn new(total: usize) -> Self {
        Self {
            total: total.max(1),
            ..Self::default()
        }
    }

    /// The last `error:` line pacman printed.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Progress and message for one output line, when it moves either.
    pub fn feed(&mut self, line: &str) -> Option<(u16, String)> {
        let line = line.trim_end();
        let trimmed = line.trim();
        if let Some(error) = trimmed.strip_prefix("error: ") {
            self.last_error = Some(error.to_owned());
            return None;
        }
        if trimmed.starts_with(":: Synchronising package databases")
            || trimmed.starts_with(":: Synchronizing package databases")
        {
            return Some((2, "Refreshing package lists…".to_owned()));
        }
        if trimmed.starts_with(":: Starting full system upgrade") {
            return Some((8, "Planning the upgrade…".to_owned()));
        }
        if trimmed.starts_with(":: Retrieving packages") {
            self.retrieving = true;
            return Some((10, "Downloading updates…".to_owned()));
        }
        if trimmed.ends_with(" downloading...") {
            if !self.retrieving {
                return None;
            }
            self.downloaded = (self.downloaded + 1).min(self.total);
            let percent = 10 + 35 * self.downloaded / self.total;
            return Some((percent as u16, "Downloading updates…".to_owned()));
        }
        if trimmed.starts_with("checking ") || trimmed.starts_with("loading package files") {
            self.retrieving = false;
            return Some((46, "Checking packages…".to_owned()));
        }
        for verb in [
            "upgrading ",
            "installing ",
            "reinstalling ",
            "downgrading ",
            "removing ",
        ] {
            if let Some(rest) = trimmed.strip_prefix(verb) {
                if let Some(name) = rest.strip_suffix("...") {
                    self.retrieving = false;
                    if verb != "removing " {
                        self.changed = (self.changed + 1).min(self.total);
                    }
                    let percent = 48 + 44 * self.changed / self.total;
                    let action = match verb {
                        "upgrading " => "Upgrading",
                        "installing " => "Installing",
                        "reinstalling " => "Reinstalling",
                        "downgrading " => "Downgrading",
                        _ => "Removing",
                    };
                    return Some((percent as u16, format!("{action} {}", name.trim())));
                }
            }
        }
        if trimmed.starts_with(":: Running post-transaction hooks") {
            return Some((92, "Finishing up…".to_owned()));
        }
        if let Some(rest) = trimmed.strip_prefix('(') {
            if let Some((counter, _)) = rest.split_once(')') {
                if let Some((done, total)) = counter.split_once('/') {
                    if let (Ok(done), Ok(total)) = (done.parse::<u32>(), total.parse::<u32>()) {
                        if total > 0 && done <= total && self.changed > 0 {
                            return Some((
                                (92 + 3 * done / total) as u16,
                                "Finishing up…".to_owned(),
                            ));
                        }
                    }
                }
            }
        }
        None
    }
}

/// pacman's complaint about files an interrupted transaction left behind
/// (`foo: /usr/lib/libfoo.so exists in filesystem`).
pub fn is_file_conflict(output: &str) -> bool {
    output.contains("exists in filesystem")
}

/// How often Portal runs a pacman command whose downloads keep failing.
pub const DOWNLOAD_ATTEMPTS: u32 = 3;
/// Pause before the next of those runs.
pub const DOWNLOAD_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether pacman stopped because a download failed, before it changed any
/// package. pacman doesn't try its other mirrors for a package's signature,
/// so one stalled request ends the whole transaction. The finished downloads
/// stay in its cache: running the same command again fetches only the rest.
pub fn is_download_failure(output: &str) -> bool {
    output.contains("failed to retrieve some files")
        || (output.contains("failed to synchronize") && !output.contains("unable to lock"))
}
