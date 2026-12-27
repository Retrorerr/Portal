//! Portal's updates for an installed runtime: the app itself, the Mesa
//! layer `KWin` renders with, Debian packages (including Firefox and
//! Claude from their vendors' apt repositories) and the `ChatGPT` .deb.
//!
//! Policy and parsing live in `crate::core::system_updates` (Debian) and
//! `crate::core::update_sources` (everything else). This module keeps
//! Portal's apt pin in place, checks every source in the background while
//! Portal runs, and installs what the user accepts on the Return-to-Plasma
//! screen.
//!
//! What may update is decided by the maintainer's update policy (fetched
//! from the repository before every check): it can hold Debian packages,
//! and the graphics driver only moves to builds it lists as vetted. On top
//! of that every change is guarded:
//!
//! * The app installs only a signed release Android accepts as an update.
//! * A new graphics driver is on trial with the old one parked, and comes
//!   back out by itself if Plasma cannot draw a desktop on it.
//! * Debian upgrades never remove anything, never move a protected or held
//!   package (checked on a simulation first), and must leave `KWin`, Xwayland
//!   and Plasma resolving every library they link.
//!
//! An update stops Plasma first, so no running process has its libraries
//! replaced underneath it. The event loop then starts a fresh session
//! whether it succeeded or not: each step leaves a usable system, and
//! `dpkg --configure -a` finishes interrupted Debian work next time. A Portal
//! update runs last, because Android ends the process to replace the app.
//!
//! An Arch workspace takes the same path with pacman in place of apt
//! (`crate::core::pacman_updates`): the check plans a full `pacman -Syu`
//! from private sync databases, an upgrade pacman cannot resolve (one that
//! waits for a `[portal]` rebuild) is held rather than offered, and the run
//! is one full upgrade with the same free-space, library and interruption
//! guards.

use crate::core::signal::{self, Signal};
use crate::{
    android::{
        app_update::{self, InstallOutcome},
        diagnostics,
        guest::mesa_layer,
        runtime::guest::GuestRuntime,
        update_net,
        utils::{application_context::get_application_context, compose_overlay, webview_handoff},
        workspace_switch,
    },
    core::{
        config::{rootfs, APP_FILES_ROOT, VERSION},
        pacman_updates::{
            self, check_plan_command, check_refresh_command, held_summary, is_download_failure,
            is_file_conflict, parse_plan, pending_from_plan, plan_failure, plan_updates_keyring,
            PacmanProgress, PlannedPackage, CHECK_DB_GUEST, DOWNLOAD_ATTEMPTS,
            DOWNLOAD_RETRY_DELAY, LIVE_LOCK_REL, PLAN_FORMAT,
        },
        provisioning::write_atomic,
        runtime::ProcessSpec,
        system_updates::{
            apt_pin_content, changed_protected_packages, check_due, friendly_status,
            installed_versions, missing_libraries, parse_apt_status, parse_upgrade_simulation,
            plan_violations, sort_for_display, still_pending, AptStatus, PendingUpdate,
            UpdateCache, APT_OPTIONS, APT_PIN_REL, CACHE_REL, CRITICAL_BINARIES, INTERRUPTED_REL,
            LOG_GUEST_PATH,
        },
        update_sources::{
            compare_mesa_versions, mesa_update, parse_semver, release_highlights, release_summary,
            AppRelease, CachedUpdateSources, GithubRelease, MesaRelease, UpdatePolicy,
            MESA_RELEASES_API, POLICY_URL, SOURCE_CHECK_INTERVAL_SECS,
        },
    },
};
use anyhow::Context;
use std::{
    cmp::Ordering,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, Once, OnceLock},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use winit::platform::android::activity::AndroidApp;

/// Wait after the first desktop frame before refreshing apt's lists, so
/// startup work (Plasma, Baloo, the first app launch) has the device to
/// itself. The other sources are a few small requests and run at once, while
/// the veil is still up to show what they find.
const APT_REFRESH_DELAY: Duration = Duration::from_secs(90);
/// How often the background loop asks whether a check is due.
const CHECK_TICK: Duration = Duration::from_mins(30);
const PUBLISH_INTERVAL: Duration = Duration::from_millis(150);
/// Host-side record of the last check of the non-Debian sources.
const HOST_CACHE_REL: &str = "updates/state.json";
/// The last update policy fetched from the repository.
const POLICY_CACHE_REL: &str = "updates/policy.json";
/// Free space a Debian upgrade needs before it starts: dpkg fails midway,
/// leaving half-configured packages, when the disk fills up.
const MIN_FREE_BYTES: u64 = 1536 << 20;
/// The apt transcript is cut back to its tail beyond this size.
const LOG_LIMIT_BYTES: u64 = 4 << 20;
/// How long a user-started download waits for a lost connection.
const OFFLINE_BUDGET: Duration = Duration::from_mins(5);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UpdateStatus {
    #[default]
    None,
    Available,
    Running,
    Failed,
    Complete,
}

impl UpdateStatus {
    pub const fn code(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Available => 1,
            Self::Running => 2,
            Self::Failed => 3,
            Self::Complete => 4,
        }
    }
}

/// Completion edge consumed by the event loop, which restarts Plasma.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateResult {
    Installed,
    Failed(String),
}

/// Where one part of an update run stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepState {
    Pending,
    Active,
    Done,
    Failed,
    /// It did not run to the end without failing: the user declined
    /// Android's confirmation for the app.
    Skipped,
}

impl StepState {
    const fn code(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Active => 1,
            Self::Done => 2,
            Self::Failed => 3,
            Self::Skipped => 4,
        }
    }
}

/// One part of the run the user started, for the Return screen's checklist.
#[derive(Clone, Debug)]
pub struct RunStep {
    pub kind: &'static str,
    pub title: String,
    pub state: StepState,
    /// Why it failed or was skipped.
    pub note: String,
}

/// What the Return screen shows.
#[derive(Clone, Debug, Default)]
pub struct UpdateSnapshot {
    pub status: UpdateStatus,
    pub progress: u16,
    pub message: String,
    /// Pending Debian packages.
    pub updates: Vec<PendingUpdate>,
    /// A previous Debian upgrade stopped before it finished.
    pub interrupted: bool,
    pub app: Option<AppRelease>,
    pub driver: Option<MesaRelease>,
    /// The parts of the current or last run, in order.
    pub steps: Vec<RunStep>,
}

impl UpdateSnapshot {
    fn has_work(&self) -> bool {
        self.interrupted || !self.updates.is_empty() || self.app.is_some() || self.driver.is_some()
    }

    /// `kind\ttitle\tdetail\tpage\tchanges` per pending non-Debian update, for
    /// the UI; `changes` are separated by U+001F.
    pub fn component_lines(&self) -> String {
        let clean = |text: &str| text.replace(['\t', '\n', '\u{1f}'], " ");
        let mut lines = Vec::new();
        if let Some(app) = &self.app {
            let summary = release_summary(&app.notes);
            let changes: Vec<_> = release_highlights(&app.notes)
                .iter()
                .map(|change| clean(change))
                .collect();
            lines.push(format!(
                "app\tPortal {}\t{}\t{}\t{}",
                clean(&app.version),
                clean(summary.as_deref().unwrap_or("A new Portal release")),
                clean(&app.page),
                changes.join("\u{1f}")
            ));
        }
        if let Some(driver) = &self.driver {
            lines.push(format!(
                "driver\tGraphics driver\tMesa {}",
                clean(&driver.version)
            ));
        }
        lines.join("\n")
    }

    /// `kind\tstate\ttitle\tnote` per step of the current or last run.
    pub fn step_lines(&self) -> String {
        let clean = |text: &str| text.replace(['\t', '\n'], " ");
        self.steps
            .iter()
            .map(|step| {
                format!(
                    "{}\t{}\t{}\t{}",
                    step.kind,
                    step.state.code(),
                    clean(&step.title),
                    clean(&step.note)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// What one update run installs.
#[derive(Clone, Debug)]
struct Plan {
    driver: Option<MesaRelease>,
    debian: bool,
    app: Option<AppRelease>,
}

#[derive(Debug, Default)]
struct RunReport {
    errors: Vec<String>,
    driver_done: bool,
    debian_done: bool,
    app_done: bool,
}

struct Coordinator {
    loaded_root: Option<PathBuf>,
    snapshot: UpdateSnapshot,
    result: Option<UpdateResult>,
    /// Runs started since launch: a check that saw this change found
    /// updates the run may have installed since.
    runs: u64,
}

fn coordinator() -> &'static Mutex<Coordinator> {
    static COORDINATOR: OnceLock<Mutex<Coordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| {
        Mutex::new(Coordinator {
            loaded_root: None,
            snapshot: UpdateSnapshot::default(),
            result: None,
            runs: 0,
        })
    })
}

fn runs_started() -> u64 {
    coordinator()
        .lock()
        .map_or(0, |coordinator| coordinator.runs)
}

static APT: Mutex<()> = Mutex::new(());

pub(super) fn try_package_lock() -> Option<MutexGuard<'static, ()>> {
    match APT.try_lock() {
        Ok(lock) => Some(lock),
        Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// The stop signal of the background check that holds the package lock, if one
/// does. Only a check sets it: everything else that takes the lock changes
/// packages and has to finish.
static CHECK_RUNNING: Mutex<Option<Arc<Signal>>> = Mutex::new(None);

fn check_running() -> MutexGuard<'static, Option<Arc<Signal>>> {
    CHECK_RUNNING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The package lock as a background check holds it: given up as soon as
/// anything the user asked for needs it.
struct CheckLock {
    cancel: Arc<Signal>,
    _packages: MutexGuard<'static, ()>,
}

impl CheckLock {
    fn take() -> Self {
        let packages = APT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cancel = Arc::new(Signal::new());
        *check_running() = Some(cancel.clone());
        Self {
            cancel,
            _packages: packages,
        }
    }

    /// Err once the check has to stop, so it records nothing and runs again.
    fn proceed(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.cancel.is_raised(), "stopped for other package work");
        Ok(())
    }
}

impl Drop for CheckLock {
    fn drop(&mut self) {
        *check_running() = None;
    }
}

/// Stop a background check for updates, which only reads and is done again
/// later. Its commands end within moments; returns whether one was running.
fn stop_background_check() -> bool {
    match check_running().as_ref() {
        Some(cancel) => {
            cancel.raise();
            true
        }
        None => false,
    }
}

/// Whether packages are being installed or removed, by Portal or by the user.
/// Portal's own background check never counts: it is stopped instead.
///
/// Linux apt and dpkg hold POSIX write locks. File existence alone is
/// normal. Query without taking a lock or modifying the package database.
pub(crate) fn package_work_busy() -> bool {
    use std::os::fd::AsRawFd;
    let checking = stop_background_check();
    let _guard = match try_package_lock() {
        None if !checking => return true,
        guard => guard,
    };
    let root = rootfs();
    if crate::core::config::active_distro().uses_pacman() {
        // The check runs pacman too, on databases of its own.
        return pacman_updates::lock_is_held(&root.join(LIVE_LOCK_REL))
            || (!checking && pacman_running());
    }
    [
        "var/lib/dpkg/lock-frontend",
        "var/lib/dpkg/lock",
        "var/cache/apt/archives/lock",
        "var/lib/apt/lists/lock",
    ]
    .iter()
    .filter(|path| !(checking && path.ends_with("lists/lock")))
    .any(|path| {
        let file = match fs::File::open(root.join(path)) {
            Ok(file) => file,
            Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
        };
        // SAFETY: all fields of flock are numeric. The file and the query
        // remain live for the duration of the non-blocking F_GETLK call.
        let mut query: libc::flock = unsafe { std::mem::zeroed() };
        query.l_type = libc::F_WRLCK as _;
        (unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut query) < 0 })
            || i32::from(query.l_type) != libc::F_UNLCK
    })
}

/// Serialises every apt run Portal starts (checks, updates, optional apps):
/// apt's own locks fail rather than wait for some of them. A background check
/// is stopped rather than waited for.
pub fn apt_lock() -> MutexGuard<'static, ()> {
    stop_background_check();
    APT.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn root() -> PathBuf {
    rootfs()
}

fn files() -> &'static Path {
    Path::new(APP_FILES_ROOT)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The update policy in force: the last one fetched, else the APK's copy.
fn current_policy() -> UpdatePolicy {
    fs::read_to_string(files().join(POLICY_CACHE_REL))
        .ok()
        .and_then(|text| UpdatePolicy::parse(&text))
        .unwrap_or_else(UpdatePolicy::builtin)
}

/// Fetch the maintainer's policy. A failed fetch keeps the last good one;
/// a malformed one is ignored rather than loosening anything.
fn refresh_policy() -> UpdatePolicy {
    match update_net::get_text(POLICY_URL, 64 * 1024) {
        Ok(text) => match UpdatePolicy::parse(&text) {
            Some(policy) => {
                if let Err(error) = write_atomic(&files().join(POLICY_CACHE_REL), text.as_bytes()) {
                    log::warn!("updates: could not cache the update policy: {error:#}");
                }
                return policy;
            }
            None => {
                log::warn!("updates: the fetched update policy is malformed; keeping the last one");
            }
        },
        Err(error) => log::warn!("updates: could not fetch the update policy: {error:#}"),
    }
    current_policy()
}

/// Keep Portal's platform packages, and any the update policy holds, pinned
/// away from Debian's archives. Runs on every launch and before every apt
/// run Portal starts, so a user who deletes or edits the file gets it back.
pub fn sync_apt_policy(fs_root: &Path) -> anyhow::Result<()> {
    if !crate::core::config::active_distro().supports_apt_updates() {
        return Ok(());
    }
    let path = fs_root.join(APT_PIN_REL);
    let content = apt_pin_content(&current_policy().debian_hold);
    if fs::read_to_string(&path).ok().as_deref() == Some(content.as_str()) {
        return Ok(());
    }
    write_atomic(&path, content.as_bytes())
        .with_context(|| format!("could not write {}", path.display()))
}

fn read_installed(fs_root: &Path) -> anyhow::Result<HashMap<String, String>> {
    if crate::core::config::active_distro().supports_pacman_updates() {
        return pacman_updates::installed_versions(fs_root)
            .context("could not read pacman's package database");
    }
    let status = fs::read_to_string(fs_root.join("var/lib/dpkg/status"))
        .context("could not read the Debian package status")?;
    Ok(installed_versions(&status))
}

/// Whether Portal checks and installs this workspace's distribution packages.
fn has_system_packages() -> bool {
    let distro = crate::core::config::active_distro();
    distro.supports_apt_updates() || distro.supports_pacman_updates()
}

/// Whether a `pacman` process is running in the guest. Guest processes are
/// Portal's own, so the host can read them. Under `PRoot` the kernel's name is
/// the loader's, so the program name in argv counts too.
fn pacman_running() -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return true;
    };
    let is_pacman = |name: &[u8]| name.rsplit(|&b| b == b'/').next() == Some(b"pacman");
    entries.flatten().any(|entry| {
        if !entry
            .file_name()
            .to_string_lossy()
            .bytes()
            .all(|b| b.is_ascii_digit())
        {
            return false;
        }
        fs::read(entry.path().join("comm")).is_ok_and(|comm| is_pacman(comm.trim_ascii_end()))
            || fs::read(entry.path().join("cmdline"))
                .is_ok_and(|cmdline| cmdline.split(|&b| b == 0).take(2).any(&is_pacman))
    })
}

/// Remove a lock whose owner was killed: pacman refuses to start while the
/// file exists, and so would every install and workspace switch.
pub fn clear_stale_pacman_lock(fs_root: &Path) -> anyhow::Result<()> {
    let lock = fs_root.join(LIVE_LOCK_REL);
    match fs::symlink_metadata(&lock) {
        Ok(metadata) => anyhow::ensure!(metadata.is_file(), "{} is not a file", lock.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    anyhow::ensure!(
        !pacman_updates::lock_is_held(&lock) && !pacman_running(),
        "The package database is locked. Let the running installation finish first."
    );
    fs::remove_file(&lock).with_context(|| format!("could not remove {}", lock.display()))
}

fn read_cache(fs_root: &Path) -> Option<UpdateCache> {
    UpdateCache::parse(&fs::read_to_string(fs_root.join(CACHE_REL)).ok()?)
}

fn host_cache_path(fs_root: &Path) -> PathBuf {
    // The host-side record includes the guest's ChatGPT check and freshness.
    fs_root
        .parent()
        .expect("rootfs is inside the workspace")
        .join(HOST_CACHE_REL)
}

fn read_host_cache(fs_root: &Path) -> CachedUpdateSources {
    CachedUpdateSources::load(&files().join(HOST_CACHE_REL), &host_cache_path(fs_root))
}

fn write_host_cache(fs_root: &Path, cache: &CachedUpdateSources) -> anyhow::Result<()> {
    cache.save(&files().join(HOST_CACHE_REL), &host_cache_path(fs_root))
}

/// Drop cached findings that no longer apply: an app release this build
/// already is (or no longer updates from), a driver Portal already has (or
/// must not take).
fn still_relevant(mut cache: CachedUpdateSources) -> CachedUpdateSources {
    let distro = crate::core::config::active_distro();
    let policy = current_policy();
    if cache.app.as_ref().is_some_and(|app| {
        !app_update::enabled()
            || parse_semver(&app.version) <= parse_semver(VERSION)
            || !policy.allows_app(&app.version)
    }) {
        cache.app = None;
    }
    if !distro.uses_host_mesa_layer() {
        cache.driver = None;
    } else if let Some(driver) = &cache.driver {
        let newer = compare_mesa_versions(&driver.version, &mesa_layer::active_pin().version)
            == Some(Ordering::Greater);
        let denied = mesa_layer::denied_versions().contains(&driver.version);
        if !newer
            || denied
            || !policy.allows_mesa(&driver.version)
            || !crate::android::anland::is_anland_requested()
        {
            cache.driver = None;
        }
    }
    cache
}

fn idle_status(snapshot: &UpdateSnapshot) -> UpdateStatus {
    if snapshot.has_work() {
        UpdateStatus::Available
    } else {
        UpdateStatus::None
    }
}

/// Load the current workspace's results, dropping anything already installed.
fn ensure_loaded(coordinator: &mut Coordinator, fs_root: &Path) {
    if coordinator.loaded_root.as_deref() == Some(fs_root) {
        return;
    }
    coordinator.loaded_root = Some(fs_root.to_path_buf());
    let installed = if has_system_packages() {
        read_installed(fs_root).ok()
    } else {
        None
    };
    let mut updates = match (read_cache(fs_root), installed.as_ref()) {
        (Some(cache), Some(installed)) => still_pending(&cache.updates, installed),
        _ => Vec::new(),
    };
    sort_for_display(&mut updates);
    let host = still_relevant(read_host_cache(fs_root));
    let mut snapshot = UpdateSnapshot {
        interrupted: has_system_packages()
            && (fs_root.join(INTERRUPTED_REL).is_file()
                || (crate::core::config::active_distro().supports_pacman_updates()
                    && !pacman_updates::broken_local_entries(fs_root).is_empty())),
        updates,
        app: host.app,
        driver: host.driver,
        ..UpdateSnapshot::default()
    };
    snapshot.status = idle_status(&snapshot);
    coordinator.snapshot = snapshot;
}

/// The system became an older one of itself, so what was installed since is
/// an update again, and the next check is due.
pub fn system_went_back(fs_root: &Path) {
    let cache = CachedUpdateSources {
        checked_at: 0,
        ..read_host_cache(fs_root)
    };
    if let Err(error) = write_host_cache(fs_root, &cache) {
        log::warn!("updates: could not ask for a new check: {error:#}");
    }
    if let Ok(mut coordinator) = coordinator().lock() {
        coordinator.loaded_root = None;
        coordinator.runs += 1;
    }
}

pub fn ui_snapshot() -> Option<UpdateSnapshot> {
    let mut coordinator = coordinator().lock().ok()?;
    ensure_loaded(&mut coordinator, &root());
    Some(coordinator.snapshot.clone())
}

/// Rehydrate the Return screen after the overlay is created or recreated.
pub fn publish_current(android_app: &AndroidApp) {
    if let Some(snapshot) = ui_snapshot() {
        compose_overlay::publish_system_update_state(android_app, &snapshot);
    }
}

fn publish() {
    publish_current(&get_application_context().android_app);
}

fn update_snapshot(change: impl FnOnce(&mut UpdateSnapshot)) {
    if let Ok(mut coordinator) = coordinator().lock() {
        change(&mut coordinator.snapshot);
    }
    publish();
}

/// Run a guest shell command as root, its output appended to the log.
fn guest(fs_root: &Path, command: &str) -> anyhow::Result<()> {
    guest_until(fs_root, command, None)
}

/// [`guest`], ended early once `cancel` is set.
fn guest_until(fs_root: &Path, command: &str, cancel: Option<Arc<Signal>>) -> anyhow::Result<()> {
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new(format!("{{ {command} ; }} >>{LOG_GUEST_PATH} 2>&1"))
            .with_env("DEBIAN_FRONTEND", "noninteractive")
            .with_env("APT_LISTCHANGES_FRONTEND", "none"),
        None,
        cancel,
    );
    anyhow::ensure!(
        output.status.success(),
        "exited with status {:?}; see {LOG_GUEST_PATH}",
        output.status.code()
    );
    Ok(())
}

/// The plan `apt-get upgrade --with-new-pkgs` would carry out from the
/// current package lists. Simulation needs no lock.
fn simulate_upgrade_output(fs_root: &Path) -> anyhow::Result<String> {
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new("nice -n 10 apt-get -s -o Debug::NoLocking=true upgrade --with-new-pkgs")
            .with_env("DEBIAN_FRONTEND", "noninteractive"),
        None,
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "upgrade simulation failed: {}",
        super::optional_apps::last_lines(&output.stderr, 6)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn simulate_upgrade(fs_root: &Path) -> anyhow::Result<Vec<PendingUpdate>> {
    Ok(parse_upgrade_simulation(&simulate_upgrade_output(fs_root)?))
}

fn write_cache(fs_root: &Path, updates: &[PendingUpdate]) -> anyhow::Result<()> {
    let cache = UpdateCache {
        checked_at: now_secs(),
        updates: updates.to_vec(),
    };
    write_atomic(&fs_root.join(CACHE_REL), cache.to_json().as_bytes())
}

/// `apt-get update`, recovering from the usual damage: a half-downloaded
/// list (hash sum mismatch) is dropped and fetched again, and as a last
/// resort every list is (they are only a cache of the mirror).
fn apt_refresh_command() -> String {
    format!(
        "apt-get -q {APT_OPTIONS} update || \
         {{ rm -rf /var/lib/apt/lists/partial/* && apt-get -q {APT_OPTIONS} update ; }} || \
         {{ find /var/lib/apt/lists -maxdepth 1 -type f ! -name lock -delete && \
            apt-get -q {APT_OPTIONS} update ; }}"
    )
}

/// Refresh apt's lists and record what an upgrade would install.
fn check_debian(fs_root: &Path) -> anyhow::Result<()> {
    let lock = CheckLock::take();
    if root() != fs_root || workspace_switch::in_progress() || update_in_progress() {
        return Ok(());
    }
    sync_apt_policy(fs_root)?;
    guest_until(
        fs_root,
        &format!(
            "nice -n 10 sh -c '{}'",
            apt_refresh_command().replace('\'', "'\\''")
        ),
        Some(lock.cancel.clone()),
    )
    .and_then(|()| lock.proceed())
    .context("apt-get update failed")?;
    let mut updates = simulate_upgrade(fs_root)?;
    lock.proceed()?;
    if root() != fs_root || workspace_switch::in_progress() {
        return Ok(());
    }
    write_cache(fs_root, &updates)?;
    sort_for_display(&mut updates);
    log::info!("updates: {} Debian updates available", updates.len());
    if let Ok(mut coordinator) = coordinator().lock() {
        if root() == fs_root && coordinator.snapshot.status != UpdateStatus::Running {
            ensure_loaded(&mut coordinator, fs_root);
            coordinator.snapshot.updates = updates;
        }
    }
    Ok(())
}

/// What a full upgrade would do, from the private sync databases (`check`)
/// or the live ones. Err carries why pacman could not plan it: the upgrade
/// is held, and installing it would fail the same way.
fn arch_plan(fs_root: &Path, check: bool) -> anyhow::Result<Result<Vec<PlannedPackage>, String>> {
    let command = if check {
        check_plan_command()
    } else {
        format!("pacman -Sup --noprogressbar --print-format '{PLAN_FORMAT}'")
    };
    let output = GuestRuntime::new(fs_root).execute(ProcessSpec::new(command), None, None);
    if output.status.success() {
        return Ok(Ok(parse_plan(&String::from_utf8_lossy(&output.stdout))));
    }
    // pacman prints `error:` on stderr but the `::` detail on stdout.
    let printed = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let failure = plan_failure(&printed);
    anyhow::ensure!(
        !failure.is_empty(),
        "pacman could not plan the upgrade (status {:?})",
        output.status.code()
    );
    Ok(Err(held_summary(&failure)))
}

/// Refresh private copies of pacman's sync databases and record what a full
/// upgrade would install. The live databases stay as they are, so the
/// user's next `pacman -S` is never a partial upgrade.
fn check_arch(fs_root: &Path) -> anyhow::Result<()> {
    let lock = CheckLock::take();
    if root() != fs_root || workspace_switch::in_progress() || update_in_progress() {
        return Ok(());
    }
    guest_until(
        fs_root,
        &format!(
            "nice -n 10 sh -c '{}'",
            check_refresh_command().replace('\'', "'\\''")
        ),
        Some(lock.cancel.clone()),
    )
    .and_then(|()| lock.proceed())
    .context("refreshing pacman's package lists failed")?;
    let installed = read_installed(fs_root)?;
    let broken = pacman_updates::broken_local_entries(fs_root);
    let mut updates = if broken.is_empty() {
        match arch_plan(fs_root, true)? {
            Ok(plan) => pending_from_plan(&plan, &installed),
            Err(held) => {
                // Offer nothing: the run would stop at the same point. Updates
                // show again once `[portal]` publishes the rebuild.
                log::info!("updates: Arch upgrade held: {held}");
                diagnostics::host_event("updates-held", &held);
                Vec::new()
            }
        }
    } else {
        // pacman cannot plan anything until these are repaired, which the
        // offered "Finish the last update" does.
        log::warn!(
            "updates: half-installed Arch packages need repair: {}",
            broken
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        Vec::new()
    };
    lock.proceed()?;
    if root() != fs_root || workspace_switch::in_progress() {
        return Ok(());
    }
    write_cache(fs_root, &updates)?;
    sort_for_display(&mut updates);
    log::info!("updates: {} Arch updates available", updates.len());
    if let Ok(mut coordinator) = coordinator().lock() {
        if root() == fs_root && coordinator.snapshot.status != UpdateStatus::Running {
            ensure_loaded(&mut coordinator, fs_root);
            coordinator.snapshot.updates = updates;
        }
    }
    Ok(())
}

/// Record what a check found and show it, unless the user's update is running.
fn apply_findings(
    cache: CachedUpdateSources,
    fs_root: &Path,
    runs: u64,
) -> anyhow::Result<CachedUpdateSources> {
    let cache = still_relevant(cache);
    if let Ok(mut coordinator) = coordinator().lock() {
        if root() == fs_root
            && coordinator.runs == runs
            && coordinator.snapshot.status != UpdateStatus::Running
        {
            write_host_cache(fs_root, &cache)?;
            ensure_loaded(&mut coordinator, fs_root);
            let snapshot = &mut coordinator.snapshot;
            snapshot.app.clone_from(&cache.app);
            snapshot.driver.clone_from(&cache.driver);
            // A finished run's result gives way to whatever is still due.
            if matches!(
                snapshot.status,
                UpdateStatus::None | UpdateStatus::Available | UpdateStatus::Complete
            ) {
                snapshot.status = idle_status(snapshot);
            }
        }
    }
    publish();
    Ok(cache)
}

/// Check every source once. Each source is independent: one that fails is
/// reported and the others still count. Returns an error listing the
/// failed sources, so the caller retries sooner.
fn run_check(
    android_app: &AndroidApp,
    fs_root: &Path,
    desktop_ready: Instant,
) -> anyhow::Result<()> {
    let runs = runs_started();
    let still_current = || {
        root() == fs_root
            && !workspace_switch::in_progress()
            && runs_started() == runs
            && !update_in_progress()
    };
    let metered = crate::android::utils::ndk::is_active_network_metered(android_app);
    let policy = refresh_policy();
    let mut errors = Vec::new();
    let mut cache = read_host_cache(fs_root);

    let app_checked = if app_update::enabled() {
        match app_update::check(&policy) {
            Ok(app) => {
                cache.app = app;
                true
            }
            Err(error) => {
                errors.push(format!("Portal release: {error:#}"));
                false
            }
        }
    } else {
        false
    };

    let distro = crate::core::config::active_distro();
    let anland = crate::android::anland::is_anland_requested();
    if distro.uses_host_mesa_layer()
        && anland
        && mesa_layer::is_provisioned()
        && !mesa_layer::trial_pending()
    {
        match update_net::get_json::<Vec<GithubRelease>>(MESA_RELEASES_API) {
            Ok(releases) => {
                cache.driver = mesa_update(
                    &releases,
                    &mesa_layer::active_pin().version,
                    &mesa_layer::denied_versions(),
                    &policy,
                );
            }
            Err(error) => errors.push(format!("graphics driver: {error:#}")),
        }
    } else if !anland || !distro.uses_host_mesa_layer() {
        cache.driver = None;
    }

    // Show these now: apt's lists wait for startup to settle and can take
    // minutes. Only a complete check below counts as checked.
    if still_current() {
        cache = apply_findings(cache, fs_root, runs)?;
    }
    log::info!(
        "updates: sources checked {} ms after the desktop appeared",
        desktop_ready.elapsed().as_millis()
    );

    // apt's package lists are tens of megabytes: never on a metered
    // network, and not while an app install owns apt.
    let system_due = || {
        has_system_packages()
            && check_due(read_cache(fs_root).as_ref(), now_secs())
            && !crate::android::guest::optional_apps::is_busy()
    };
    if metered {
        log::info!(
            "updates: skipping {}'s package lists on a metered network",
            distro.short_name()
        );
    } else if system_due() {
        while still_current() && desktop_ready.elapsed() < APT_REFRESH_DELAY {
            let rest = APT_REFRESH_DELAY.saturating_sub(desktop_ready.elapsed());
            signal::wait(&[&CHECK_WANTED], &[], Some(rest));
            // This check already serves the workspace that asked. After a
            // switch the request is the new workspace's, for the next check.
            if still_current() {
                CHECK_WANTED.take();
            }
        }
        if system_due() && still_current() {
            let result = if distro.supports_pacman_updates() {
                check_arch(fs_root)
            } else {
                check_debian(fs_root)
            };
            if let Err(error) = result {
                errors.push(format!("{}: {error:#}", distro.short_name()));
            }
        }
    }

    // Omarchy's own updates never see Portal's graphics driver. Fetch a newer
    // one in the background; the next session starts with it.
    if distro == crate::core::distro::GuestDistro::Omarchy && anland && !metered && still_current()
    {
        if let Err(error) = guest(
            fs_root,
            "nice -n 10 /usr/local/lib/portal/portal-omarchy-gpu --update",
        ) {
            errors.push(format!("graphics driver: {error:#}"));
        }
    }

    // An update the user started meanwhile may have installed what this
    // check found, and owns the downloaded APK until it is done: it records
    // what is still pending itself, and the next check starts fresh.
    if !still_current() {
        log::info!("updates: the workspace or its update state changed during this check");
        return Ok(());
    }

    if errors.is_empty() {
        cache.checked_at = now_secs();
    }
    let cache = apply_findings(cache, fs_root, runs)?;
    if !still_current() {
        return Ok(());
    }
    diagnostics::host_event(
        "updates-check",
        &format!(
            "app={} driver={} errors={}",
            cache.app.as_ref().map_or("-", |app| app.version.as_str()),
            cache
                .driver
                .as_ref()
                .map_or("-", |driver| driver.version.as_str()),
            errors.len()
        ),
    );

    // Fetch a new Portal release ahead of time on Wi-Fi, so installing it
    // later is instant. Partial downloads resume on the next check.
    if app_checked {
        app_update::discard_stale(cache.app.as_ref());
    }
    if let (Some(app), false) = (&cache.app, metered) {
        if !app_update::is_downloaded(app) {
            if let Err(error) = app_update::download(app, Duration::from_secs(60), |_, _| {}) {
                log::warn!(
                    "updates: could not download Portal {}: {error:#}",
                    app.version
                );
            }
        }
    }

    anyhow::ensure!(errors.is_empty(), "{}", errors.join("; "));
    Ok(())
}

fn check_is_due(fs_root: &Path) -> bool {
    let now = now_secs();
    let checked_at = read_host_cache(fs_root).checked_at;
    checked_at == 0 || checked_at > now || now - checked_at >= SOURCE_CHECK_INTERVAL_SECS
}

/// Wait before retrying a failed check: 15 minutes, doubling to 2 hours.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs(15 * 60 * (1u64 << failures.saturating_sub(1).min(3)))
}

/// Raised whenever a desktop appears. A signal rather than unparking the
/// checker: a check under way (its wait for startup to settle, or the HTTP
/// client) can use up an unpark meant for the workspace just switched to,
/// which then went unchecked for [`CHECK_TICK`].
static CHECK_WANTED: LazyLock<Signal> = LazyLock::new(Signal::new);

/// Check for updates while Portal runs: as soon as the desktop appears, then
/// whenever the last complete check is older than
/// [`SOURCE_CHECK_INTERVAL_SECS`] (apt's lists only every six hours),
/// retrying failures with a growing delay. Results show on the
/// Return-to-Plasma screen.
pub fn schedule_background_check(android_app: &AndroidApp) {
    static CHECKER: Once = Once::new();
    CHECK_WANTED.raise();
    CHECKER.call_once(|| {
        let android_app = android_app.clone();
        thread::spawn(move || {
            let mut desktop_ready = Instant::now();
            let mut checked_root = root();
            app_update::discard_installed();
            let mut failures = 0u32;
            loop {
                CHECK_WANTED.take();
                let active = root();
                if active != checked_root {
                    checked_root = active;
                    desktop_ready = Instant::now();
                    failures = 0;
                }
                let ready = crate::core::provisioning::RuntimeArtifact::is_installed(&checked_root)
                    && !workspace_switch::in_progress()
                    && !update_in_progress();
                if ready && (failures > 0 || check_is_due(&checked_root)) {
                    match run_check(&android_app, &checked_root, desktop_ready) {
                        Ok(()) => failures = 0,
                        Err(error) => {
                            log::warn!("updates: check incomplete: {error:#}");
                            diagnostics::host_event("updates-check-failed", &format!("{error:#}"));
                            // The network may still be coming up right after launch.
                            if let Some(rest) =
                                APT_REFRESH_DELAY.checked_sub(desktop_ready.elapsed())
                            {
                                signal::wait(&[&CHECK_WANTED], &[], Some(rest));
                                continue;
                            }
                            failures += 1;
                        }
                    }
                }
                let pause = if failures > 0 {
                    retry_delay(failures)
                } else {
                    CHECK_TICK
                };
                signal::wait(&[&CHECK_WANTED], &[], Some(pause));
            }
        });
    });
}

/// Start the updates the user accepted. Returns false when none can start;
/// while one runs, further calls attach to it. `include_app` is false when
/// the user would not let Portal install apps; everything else still runs.
pub fn begin_update(include_app: bool) -> bool {
    if workspace_switch::in_progress() {
        log::warn!("Ignoring update while a workspace switch runs");
        return false;
    }
    let fs_root = root();
    if !crate::core::provisioning::RuntimeArtifact::is_installed(&fs_root) {
        log::warn!("Ignoring update: the runtime is not a completed Portal install");
        return false;
    }
    let (repair, _) = crate::android::guest::anland_repair::anland_repair_ui_snapshot();
    if repair == crate::android::guest::anland_repair::AnlandRepairAvailability::Running {
        log::warn!("Ignoring update while the Anland graphics repair runs");
        return false;
    }
    if crate::android::guest::optional_apps::is_busy() {
        log::warn!("Ignoring update while an app is being installed or removed");
        return false;
    }
    if super::snapshots::busy() {
        log::warn!("Ignoring update during a backup or snapshot");
        return false;
    }
    let packages_busy = package_work_busy();
    let plan = {
        let Ok(mut coordinator) = coordinator().lock() else {
            return false;
        };
        ensure_loaded(&mut coordinator, &fs_root);
        match coordinator.snapshot.status {
            UpdateStatus::Running => return true,
            UpdateStatus::Available | UpdateStatus::Failed => {}
            UpdateStatus::None | UpdateStatus::Complete => return false,
        }
        if coordinator.result.is_some() {
            return false;
        }
        if packages_busy {
            log::warn!("Ignoring update during package work");
            let snapshot = &mut coordinator.snapshot;
            snapshot.status = UpdateStatus::Failed;
            "Waiting for package installation. Try again after it finishes."
                .clone_into(&mut snapshot.message);
            snapshot.steps.clear();
            drop(coordinator);
            publish();
            return false;
        }
        let snapshot = &coordinator.snapshot;
        let plan = Plan {
            driver: snapshot.driver.clone(),
            debian: snapshot.interrupted || !snapshot.updates.is_empty(),
            app: snapshot.app.clone().filter(|_| include_app),
        };
        if plan.driver.is_none() && !plan.debian && plan.app.is_none() {
            return false;
        }
        coordinator.runs += 1;
        let snapshot = &mut coordinator.snapshot;
        snapshot.status = UpdateStatus::Running;
        snapshot.progress = 1;
        "Closing the desktop…".clone_into(&mut snapshot.message);
        snapshot.steps = plan_items(&plan);
        plan
    };
    publish();
    thread::spawn(move || {
        let report =
            std::panic::catch_unwind(|| run_update(&plan, &fs_root)).unwrap_or_else(|_| {
                RunReport {
                    errors: vec!["the update worker panicked".to_owned()],
                    ..Default::default()
                }
            });
        finish_update(report, &fs_root);
    });
    true
}

/// The run's checklist, in the order `run_update` works through it.
fn plan_items(plan: &Plan) -> Vec<RunStep> {
    let step = |kind, title: String| RunStep {
        kind,
        title,
        state: StepState::Pending,
        note: String::new(),
    };
    let mut steps = Vec::new();
    if plan.driver.is_some() {
        steps.push(step("driver", "Graphics driver".to_owned()));
    }
    if plan.debian {
        // The kind stays `debian` for the UI; the title names the system.
        let distro = crate::core::config::active_distro();
        steps.push(step("debian", format!("{} packages", distro.short_name())));
    }
    if let Some(app) = &plan.app {
        steps.push(step("app", format!("Portal {}", app.version)));
    }
    steps
}

fn set_step(kind: &str, state: StepState, note: String) {
    update_snapshot(|snapshot| {
        if let Some(step) = snapshot.steps.iter_mut().find(|step| step.kind == kind) {
            step.state = state;
            step.note = note;
        }
    });
}

/// Record one step's outcome; failures also go to the run's report.
fn finish_step(
    kind: &str,
    label: &str,
    result: anyhow::Result<bool>,
    report: &mut RunReport,
) -> bool {
    match result {
        Ok(true) => {
            set_step(kind, StepState::Done, String::new());
            true
        }
        Ok(false) => {
            set_step(kind, StepState::Skipped, "Not installed".to_owned());
            false
        }
        Err(error) => {
            set_step(kind, StepState::Failed, format!("{error:#}"));
            report.errors.push(format!("{label}: {error:#}"));
            false
        }
    }
}

/// Maps one step's own 0–100 progress into its share of the whole run.
struct Step {
    from: u16,
    to: u16,
    last: Mutex<Instant>,
}

impl Step {
    fn report(&self, percent: u16, message: String) {
        if let Ok(mut last) = self.last.lock() {
            if last.elapsed() < PUBLISH_INTERVAL && percent < 100 {
                return;
            }
            *last = Instant::now();
        }
        let overall =
            self.from + (u32::from(percent.min(100)) * u32::from(self.to - self.from) / 100) as u16;
        update_snapshot(|snapshot| {
            snapshot.progress = snapshot.progress.max(overall);
            snapshot.message = message;
        });
    }
}

/// Split 3..97 between the planned steps by rough cost.
fn plan_steps(plan: &Plan) -> Vec<Arc<Step>> {
    let weights: Vec<u16> = [
        plan.driver.is_some().then_some(15),
        plan.debian.then_some(60),
        plan.app.is_some().then_some(10),
    ]
    .into_iter()
    .flatten()
    .collect();
    let total: u16 = weights.iter().sum::<u16>().max(1);
    let mut from = 3u16;
    weights
        .into_iter()
        .map(|weight| {
            let to = from + weight * 94 / total;
            let step = Arc::new(Step {
                from,
                to,
                last: Mutex::new(
                    Instant::now()
                        .checked_sub(PUBLISH_INTERVAL)
                        .unwrap_or_else(Instant::now),
                ),
            });
            from = to;
            step
        })
        .collect()
}

fn run_update(plan: &Plan, fs_root: &Path) -> RunReport {
    let mut report = RunReport::default();
    if let Err(error) = stop_plasma() {
        report.errors.push(format!("{error:#}"));
        return report;
    }
    let mut steps = plan_steps(plan).into_iter();

    if let Some(driver) = &plan.driver {
        let step = steps.next().expect("a step per planned update");
        set_step("driver", StepState::Active, String::new());
        let result =
            mesa_layer::apply_refresh(driver, |percent, message| step.report(percent, message));
        report.driver_done = finish_step(
            "driver",
            "Graphics driver",
            result.map(|()| true),
            &mut report,
        );
    }
    if plan.debian {
        let step = steps.next().expect("a step per planned update");
        set_step("debian", StepState::Active, String::new());
        super::snapshots::before_change(&|done| {
            step.report(1, format!("Saving a snapshot… {:.0}%", done * 100.0));
        });
        let distro = crate::core::config::active_distro();
        let result = if distro.supports_pacman_updates() {
            run_arch(&step, fs_root)
        } else {
            run_debian(&step, fs_root)
        };
        report.debian_done = finish_step(
            "debian",
            distro.short_name(),
            result.map(|()| true),
            &mut report,
        );
    }
    if let Some(app) = &plan.app {
        let step = steps.next().expect("a step per planned update");
        set_step("app", StepState::Active, String::new());
        let result = run_app(app, &step);
        report.app_done = finish_step("app", "Portal", result, &mut report);
    }
    report
}

fn stop_plasma() -> anyhow::Result<()> {
    super::launch::logout()
}

fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `stat` is a valid out pointer.
    (unsafe { libc::statvfs(path.as_ptr(), &raw mut stat) } == 0)
        .then(|| stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// Keep the apt transcript bounded: past the limit, keep its last megabyte.
fn trim_log(fs_root: &Path) {
    let path = fs_root.join(LOG_GUEST_PATH.trim_start_matches('/'));
    let Ok(meta) = fs::metadata(&path) else {
        return;
    };
    if meta.len() <= LOG_LIMIT_BYTES {
        return;
    }
    if let Ok(bytes) = fs::read(&path) {
        let tail = &bytes[bytes.len().saturating_sub(1 << 20)..];
        let _ = fs::write(&path, tail);
    }
}

/// `ldd` complaints for the desktop's critical binaries.
fn unresolved_libraries(fs_root: &Path) -> anyhow::Result<Vec<String>> {
    let script = CRITICAL_BINARIES
        .iter()
        .map(|binary| format!("[ -x {binary} ] && ldd {binary}"))
        .collect::<Vec<_>>()
        .join("; ");
    let output = GuestRuntime::new(fs_root).execute(
        // Every resolved library is a line; the missing ones reach the caller.
        ProcessSpec::new(format!("{{ {script} ; }} 2>&1; true")).without_stdout_log(),
        None,
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "could not inspect the desktop's libraries"
    );
    Ok(missing_libraries(&String::from_utf8_lossy(&output.stdout)))
}

fn run_debian(step: &Arc<Step>, fs_root: &Path) -> anyhow::Result<()> {
    let _apt = apt_lock();
    if let Some(free) = free_bytes(fs_root) {
        anyhow::ensure!(
            free >= MIN_FREE_BYTES,
            "only {} MB of storage is free; Debian updates need {} MB",
            free >> 20,
            MIN_FREE_BYTES >> 20
        );
    }
    trim_log(fs_root);
    let policy = current_policy();
    sync_apt_policy(fs_root)?;
    let before = read_installed(fs_root)?;
    // Libraries that already do not resolve outside a session (some are
    // only bound in when Plasma starts) are not this update's doing.
    let baseline = unresolved_libraries(fs_root)?;
    write_atomic(&fs_root.join(INTERRUPTED_REL), b"1\n")?;
    step.report(2, "Refreshing package lists…".to_owned());

    // Finish anything an earlier run left half-done, refresh the lists and
    // repair broken dependencies without removing anything.
    guest(
        fs_root,
        &format!(
            "echo \"== Portal system update $(date -Is) ==\"; \
         (test -x /usr/bin/awk || \
          update-alternatives --quiet --install /usr/bin/awk awk /usr/bin/gawk 10) && \
         dpkg --configure -a && \
         {{ {} ; }} && \
         apt-get -q -y {APT_OPTIONS} --no-remove \
             -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold \
             install --fix-broken",
            apt_refresh_command()
        ),
    )
    .context("preparing apt failed")?;

    // Refuse the plan outright if it would remove anything or touch the
    // platform, before a single package changes.
    let simulated = simulate_upgrade_output(fs_root)?;
    let violations = plan_violations(&simulated, &policy.debian_hold);
    anyhow::ensure!(
        violations.is_empty(),
        "Portal refused this upgrade because it {}; nothing was installed",
        violations.join(", ")
    );
    step.report(8, "Downloading updates…".to_owned());

    // apt's machine-readable progress goes to fd 3, which is the pipe the
    // host reads; everything else goes to the log. confdef/confold keep the
    // user's edited configuration files without prompting.
    let command = format!(
        "exec 3>&1 >>{LOG_GUEST_PATH} 2>&1; \
         apt-get -q -y {APT_OPTIONS} -o APT::Status-Fd=3 \
             -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold \
             upgrade --with-new-pkgs"
    );
    let last_error = Arc::new(Mutex::new(None::<String>));
    let callback_error = last_error.clone();
    let callback_step = step.clone();
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new(command)
            .with_env("DEBIAN_FRONTEND", "noninteractive")
            .with_env("APT_LISTCHANGES_FRONTEND", "none"),
        Some(Arc::new(move |line: String| {
            match parse_apt_status(&line) {
                Some(AptStatus::Error(message)) => {
                    if let Ok(mut error) = callback_error.lock() {
                        *error = Some(message);
                    }
                }
                Some(AptStatus::Download(percent)) => callback_step.report(
                    10 + (percent * 0.35) as u16,
                    "Downloading updates…".to_owned(),
                ),
                Some(AptStatus::Install(percent, message)) => {
                    callback_step.report(45 + (percent * 0.5) as u16, friendly_status(&message));
                }
                None => {}
            }
        })),
        None,
    );
    if !output.status.success() {
        let detail = last_error
            .lock()
            .ok()
            .and_then(|error| error.clone())
            .unwrap_or_else(|| format!("apt exited with status {:?}", output.status.code()));
        anyhow::bail!("{detail}; see {LOG_GUEST_PATH}");
    }

    step.report(96, "Checking Portal's desktop…".to_owned());
    let after = read_installed(fs_root)?;
    let changed = changed_protected_packages(&before, &after);
    anyhow::ensure!(
        changed.is_empty(),
        "Portal's pinned packages changed during the update: {}",
        changed.join(", ")
    );
    anyhow::ensure!(
        fs_root.join("usr/bin/kwin_wayland").is_file(),
        "kwin_wayland is missing after the update"
    );
    let _ = fs::remove_file(fs_root.join(INTERRUPTED_REL));
    let broken: Vec<String> = unresolved_libraries(fs_root)?
        .into_iter()
        .filter(|line| !baseline.contains(line))
        .collect();
    if !broken.is_empty() {
        diagnostics::host_event("system-update-broken-libraries", &broken.join(" | "));
        anyhow::bail!(
            "after the update the desktop cannot load: {}; see {LOG_GUEST_PATH}",
            broken.join("; ")
        );
    }
    // Downloaded packages are no use once installed.
    let _ = guest(fs_root, "apt-get -q clean");
    // Whatever apt kept back stays listed; it is not an error.
    match simulate_upgrade(fs_root) {
        Ok(remaining) => {
            if let Err(error) = write_cache(fs_root, &remaining) {
                log::warn!("system-updates: could not record the remaining updates: {error:#}");
            }
            if let Ok(mut coordinator) = coordinator().lock() {
                let mut remaining = remaining;
                sort_for_display(&mut remaining);
                coordinator.snapshot.updates = remaining;
            }
        }
        Err(error) => log::warn!("system-updates: post-update check failed: {error:#}"),
    }
    step.report(100, "Debian updates installed".to_owned());
    Ok(())
}

/// Packages an interrupted Arch upgrade was installing, recorded in the
/// interruption marker before the transaction starts.
fn interrupted_targets(fs_root: &Path) -> Vec<String> {
    fs::read_to_string(fs_root.join(INTERRUPTED_REL))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"@._+-".contains(&b))
        })
        .map(str::to_owned)
        .collect()
}

/// Every package name the check's sync databases offer.
fn available_packages(fs_root: &Path) -> anyhow::Result<std::collections::HashSet<String>> {
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new(format!("pacman -Slq --dbpath {CHECK_DB_GUEST}")).without_stdout_log(),
        None,
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "could not list the repositories' packages: {}",
        super::optional_apps::last_lines(&output.stderr, 6)
    );
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect())
}

/// Run one pacman transaction, its output both in the log and parsed for
/// progress. Err carries pacman's last error and whether it was about files
/// an earlier, interrupted transaction left behind. The transaction runs
/// again when only a download failed.
fn pacman_transaction(
    fs_root: &Path,
    step: &Arc<Step>,
    total: usize,
    arguments: &str,
) -> Result<(), (String, bool)> {
    let mut attempt = 1;
    loop {
        let retry = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result = pacman_transaction_once(fs_root, step, total, arguments, &retry);
        if result.is_ok()
            || attempt >= DOWNLOAD_ATTEMPTS
            || !retry.load(std::sync::atomic::Ordering::Relaxed)
        {
            return result;
        }
        log::warn!("updates: download failed, running pacman again: {result:?}");
        attempt += 1;
        thread::sleep(DOWNLOAD_RETRY_DELAY);
    }
}

fn pacman_transaction_once(
    fs_root: &Path,
    step: &Arc<Step>,
    total: usize,
    arguments: &str,
    download_failed: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), (String, bool)> {
    let status_file = "/var/lib/localdesktop/pacman-status";
    let command = format!(
        "umask 022; rm -f {status_file}; \
         {{ pacman {arguments} --noconfirm --noprogressbar 2>&1; echo $? >{status_file}; }} \
         | tee -a {LOG_GUEST_PATH}; exit \"$(cat {status_file} 2>/dev/null || echo 1)\""
    );
    let progress = Arc::new(Mutex::new(PacmanProgress::new(total)));
    let conflict = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new(command),
        Some(Arc::new({
            let progress = progress.clone();
            let conflict = conflict.clone();
            let download_failed = download_failed.clone();
            let step = step.clone();
            move |line: String| {
                if is_download_failure(&line) {
                    download_failed.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if is_file_conflict(&line) {
                    conflict.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let update = progress.lock().ok().and_then(|mut p| p.feed(&line));
                if let Some((percent, message)) = update {
                    step.report(percent, message);
                }
            }
        })),
        None,
    );
    if output.status.success() {
        return Ok(());
    }
    let detail = progress
        .lock()
        .ok()
        .and_then(|progress| progress.last_error().map(str::to_owned))
        .unwrap_or_else(|| format!("pacman exited with status {:?}", output.status.code()));
    Err((detail, conflict.load(std::sync::atomic::Ordering::Relaxed)))
}

/// One full `pacman -Syu`. The plan comes from the check's private
/// databases first, so an upgrade that cannot resolve (one waiting for a
/// `[portal]` rebuild) stops before the live databases or any package
/// change. A keyring update goes first in its own transaction.
fn run_arch(step: &Arc<Step>, fs_root: &Path) -> anyhow::Result<()> {
    let _apt = apt_lock();
    if let Some(free) = free_bytes(fs_root) {
        anyhow::ensure!(
            free >= MIN_FREE_BYTES,
            "only {} MB of storage is free; Arch updates need {} MB",
            free >> 20,
            MIN_FREE_BYTES >> 20
        );
    }
    trim_log(fs_root);
    // Plasma is stopped, so no pacman of the user's can still be running.
    clear_stale_pacman_lock(fs_root)?;
    let baseline = unresolved_libraries(fs_root)?;
    let mut resume = interrupted_targets(fs_root);
    // Half-written database entries stop every transaction. Record their
    // packages first, then drop the entries; the upgrade reinstalls them.
    let broken = pacman_updates::broken_local_entries(fs_root);
    if !broken.is_empty() {
        resume.extend(broken.iter().map(|(name, _)| name.clone()));
        resume.sort_unstable();
        resume.dedup();
        write_atomic(
            &fs_root.join(INTERRUPTED_REL),
            (resume.join("\n") + "\n").as_bytes(),
        )?;
        for (name, entry) in &broken {
            log::warn!("updates: repairing half-installed {name}");
            fs::remove_dir_all(entry)
                .with_context(|| format!("could not remove {}", entry.display()))?;
        }
    }
    step.report(2, "Refreshing package lists…".to_owned());
    guest(
        fs_root,
        &format!(
            "echo \"== Portal system update $(date -Is) ==\"; sh -c '{}'",
            check_refresh_command().replace('\'', "'\\''")
        ),
    )
    .context("refreshing pacman's package lists failed")?;
    let plan = arch_plan(fs_root, true)?
        .map_err(|held| anyhow::anyhow!("{held}; nothing was installed"))?;
    // Packages the interrupted run had that the repositories since dropped
    // cannot be reinstalled; asking for them would fail every retry.
    let resume = if resume.is_empty() {
        resume
    } else {
        let available = available_packages(fs_root)?;
        resume
            .into_iter()
            .filter(|name| available.contains(name))
            .collect()
    };
    let violations = pacman_updates::plan_violations(&plan);
    anyhow::ensure!(
        violations.is_empty(),
        "Portal refused this upgrade because it {}; nothing was installed",
        violations.join(", ")
    );

    // Publish the checked databases even when packages are already current.
    // An installer may have used a temporary repository for its first
    // transaction, leaving its configured online repository without a cache.
    guest(
        fs_root,
        &format!(
            "for db in {CHECK_DB_GUEST}/sync/*.db {CHECK_DB_GUEST}/sync/*.db.sig; do \
                 [ -f \"$db\" ] || continue; \
                 cp -p \"$db\" /var/lib/pacman/sync/ || exit 1; \
             done"
        ),
    )
    .context("could not update pacman's package lists")?;
    if plan.is_empty() && resume.is_empty() {
        let _ = fs::remove_file(fs_root.join(INTERRUPTED_REL));
        write_cache(fs_root, &[])?;
        if let Ok(mut coordinator) = coordinator().lock() {
            coordinator.snapshot.updates.clear();
        }
        step.report(100, "Arch is up to date".to_owned());
        return Ok(());
    }

    // Recorded before anything changes: if this run is cut short, the next
    // one reinstalls these over whatever half-written files remain.
    let mut targets: Vec<String> = plan.iter().map(|package| package.name.clone()).collect();
    targets.extend(resume.iter().cloned());
    targets.sort_unstable();
    targets.dedup();
    write_atomic(
        &fs_root.join(INTERRUPTED_REL),
        (targets.join("\n") + "\n").as_bytes(),
    )?;

    if let Some(keyring) = plan_updates_keyring(&plan) {
        step.report(8, "Updating the signing keys…".to_owned());
        pacman_transaction(fs_root, step, 1, &format!("-S --needed {keyring}"))
            .map_err(|(error, _)| anyhow::anyhow!("{error}; see {LOG_GUEST_PATH}"))?;
    }
    let upgrade = if resume.is_empty() {
        "-Su".to_owned()
    } else {
        // Finish the interrupted run by reinstalling its packages: pacman
        // records a package before its files are all unpacked, so one cut
        // short reads as up to date (no `--needed`), and its stray files
        // belong to no package (`--overwrite`). They are still in the cache.
        format!("-Su --overwrite '*' {}", resume.join(" "))
    };
    pacman_transaction(fs_root, step, plan.len().max(resume.len()), &upgrade).map_err(
        |(error, conflict)| {
            if conflict {
                anyhow::anyhow!(
                    "{error}: files in the way belong to no package; see {LOG_GUEST_PATH}"
                )
            } else {
                anyhow::anyhow!("{error}; see {LOG_GUEST_PATH}")
            }
        },
    )?;

    step.report(96, "Checking Portal's desktop…".to_owned());
    crate::core::config::active_distro().validate_layout(fs_root)?;
    if crate::core::distro::arch_console_selected(fs_root) {
        anyhow::ensure!(
            crate::core::distro::arch_has_console(fs_root),
            "Terminal is missing after the update"
        );
    } else if crate::core::arch_shell::arch_hyprland_selected(fs_root) {
        anyhow::ensure!(
            crate::core::distro::arch_has_hyprland(fs_root),
            "Hyprland is missing after the update"
        );
    } else {
        anyhow::ensure!(
            crate::core::distro::arch_has_plasma(fs_root),
            "KWin or Plasma is missing after the update"
        );
    }
    let _ = fs::remove_file(fs_root.join(INTERRUPTED_REL));
    let broken: Vec<String> = unresolved_libraries(fs_root)?
        .into_iter()
        .filter(|line| !baseline.contains(line))
        .collect();
    if !broken.is_empty() {
        diagnostics::host_event("system-update-broken-libraries", &broken.join(" | "));
        anyhow::bail!(
            "after the update the desktop cannot load: {}; see {LOG_GUEST_PATH}",
            broken.join("; ")
        );
    }
    // Downloaded packages are no use once installed (as with apt-get clean).
    let _ = guest(
        fs_root,
        "find /var/cache/pacman/pkg -maxdepth 1 -type f -name '*.pkg.tar*' -delete",
    );
    // The check's databases now trail the live ones; plan from those.
    let installed = read_installed(fs_root).unwrap_or_default();
    let remaining = match arch_plan(fs_root, false) {
        Ok(Ok(plan)) => pending_from_plan(&plan, &installed),
        _ => Vec::new(),
    };
    if let Err(error) = write_cache(fs_root, &remaining) {
        log::warn!("system-updates: could not record the remaining updates: {error:#}");
    }
    if let Ok(mut coordinator) = coordinator().lock() {
        let mut remaining = remaining;
        sort_for_display(&mut remaining);
        coordinator.snapshot.updates = remaining;
    }
    step.report(100, "Arch updates installed".to_owned());
    Ok(())
}

/// Download and install a Portal release. Ok(false) when the user declined
/// Android's confirmation.
fn run_app(app: &AppRelease, step: &Step) -> anyhow::Result<bool> {
    let label = format!("Downloading Portal {}…", app.version);
    step.report(0, label.clone());
    let apk = app_update::download(app, OFFLINE_BUDGET, |done, total| {
        step.report((done * 80 / total.max(1)) as u16, label.clone());
    })?;
    step.report(85, format!("Installing Portal {}…", app.version));
    diagnostics::host_event("app-update-install", &app.version);
    match app_update::install(&apk) {
        InstallOutcome::Installed => Ok(true),
        InstallOutcome::Cancelled => {
            log::info!("app-update: the user cancelled Portal {}", app.version);
            Ok(false)
        }
        InstallOutcome::NeedsPermission => anyhow::bail!(
            "allow Portal to install apps (Settings › Apps › Special app access › Install unknown apps), then try again"
        ),
        InstallOutcome::Failed(message) => anyhow::bail!("{message}"),
    }
}

fn finish_update(report: RunReport, fs_root: &Path) {
    let result = if report.errors.is_empty() {
        diagnostics::host_event("system-update-complete", "");
        UpdateResult::Installed
    } else {
        let detail = report.errors.join("\n");
        log::error!("updates: update did not complete: {detail}");
        diagnostics::host_event("system-update-failed", &detail);
        UpdateResult::Failed(detail)
    };
    if let Ok(mut coordinator) = coordinator().lock() {
        let snapshot = &mut coordinator.snapshot;
        if report.driver_done {
            snapshot.driver = None;
        }
        if report.debian_done {
            snapshot.interrupted = false;
        } else {
            snapshot.interrupted = fs_root.join(INTERRUPTED_REL).is_file();
        }
        if report.app_done {
            snapshot.app = None;
        }
        let cache = CachedUpdateSources {
            checked_at: read_host_cache(fs_root).checked_at,
            app: snapshot.app.clone(),
            driver: snapshot.driver.clone(),
        };
        if let Err(error) = write_host_cache(fs_root, &cache) {
            log::warn!("updates: could not record what is still pending: {error:#}");
        }
        match &result {
            UpdateResult::Installed => {
                snapshot.status = UpdateStatus::Complete;
                snapshot.progress = 100;
                "Restarting the desktop…".clone_into(&mut snapshot.message);
            }
            UpdateResult::Failed(detail) => {
                snapshot.status = UpdateStatus::Failed;
                snapshot.message.clone_from(detail);
            }
        }
        coordinator.result = Some(result);
    }
    publish();
    webview_handoff::wake_event_loop();
}

/// The update owns the guest until the event loop consumes its result.
pub fn update_in_progress() -> bool {
    coordinator().lock().is_ok_and(|coordinator| {
        coordinator.snapshot.status == UpdateStatus::Running || coordinator.result.is_some()
    })
}

/// Consume the completion edge. The event loop restarts Plasma on either
/// outcome, because the worker stopped it.
pub fn take_update_result() -> Option<UpdateResult> {
    coordinator()
        .lock()
        .ok()
        .and_then(|mut coordinator| coordinator.result.take())
}
