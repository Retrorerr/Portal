//! Workspaces: separate Debian installs, one of which runs at a time.
//!
//! Each workspace has its own directory holding everything that belongs to
//! one Debian install: `runtime-B` with its A/B promotion siblings, the
//! tawcroot hardlink store (which tawcroot derives as the rootfs's sibling),
//! the first-run install plan, deferred optional apps and the package update
//! state. Everything else in the app files directory (Portal settings, the
//! APK updater, the Mesa layer and library overlays, diagnostics) is shared.
//!
//! The first workspace, `main`, is the app files directory itself, where
//! every install made before workspaces existed already keeps those files.
//! An existing install therefore becomes a workspace without moving a byte,
//! and a Portal that predates workspaces still finds it. Later workspaces
//! live in `<files>/workspaces/<id>/`.
//!
//! The registry is written only once something differs from that implicit
//! single-workspace state, so an install that never makes a second
//! workspace never has one.
//!
//! A new workspace starts as an empty directory: a fresh Debian with its own
//! home, apps and settings, shared with no other workspace. Portal restarts
//! into it once (`open_next`) and the ordinary first-run installer sets it
//! up there. Until that install has committed the workspace needs setup:
//! opening it resumes the installer, and the installer can give it up and
//! go back to a workspace that works.
//!
//! Any workspace can be deleted, Main included: Main's install files leave
//! the app files directory and Portal's own stay. Deleting the open one
//! switches to another, or, when it was the last, empties it and restarts
//! into its installer.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::RwLock,
};

/// The workspace every install starts with: the app files directory itself.
pub const MAIN_ID: &str = "main";
/// What the first workspace is called until the user renames it.
pub const MAIN_NAME: &str = "Main";
/// The rootfs inside a workspace directory.
pub const ROOTFS_DIR: &str = "runtime-B";
/// Where later workspaces live, and the registry beside them.
pub const WORKSPACES_DIR: &str = "workspaces";
/// Snapshots of a workspace, in its directory (see [`crate::core::snapshots`]).
pub const SNAPSHOTS_DIR: &str = "snapshots";
pub const REGISTRY_FILE: &str = "registry.json";
/// Longest name the veil has room for, in characters.
pub const MAX_NAME_CHARS: usize = 40;
const MAX_ID_CHARS: usize = 32;
const REGISTRY_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    /// Guest Linux distribution for this workspace. Registries written before
    /// multi-distro support omit this field and default to Debian 13.
    #[serde(default)]
    pub distro: crate::core::distro::GuestDistro,
    /// Seconds since the Unix epoch; 0 when unknown (the migrated main).
    #[serde(default)]
    pub created_unix: u64,
    #[serde(default)]
    pub last_used_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    pub version: u32,
    /// The workspace Portal runs now, or ran last.
    pub active: String,
    /// The workspace Portal opens at launch; `None` means the last one used.
    #[serde(default)]
    pub open_at_launch: Option<String>,
    /// Opened by the next launch only, ahead of `open_at_launch`: the
    /// workspace Portal restarts into. Older Portals ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_next: Option<String>,
    pub workspaces: Vec<Workspace>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceError {
    EmptyName,
    NameTooLong,
    NameHasControlCharacters,
    NameTaken,
    Unknown(String),
    ActiveCannotBeRemoved,
    LastCannotBeRemoved,
    AlreadyActive,
    FilesMissing,
    /// Its Debian install hasn't committed: opening it resumes the installer.
    NeedsSetup,
    /// Only a workspace still being set up can be given up from its installer.
    AlreadySetUp,
    /// Another workspace opened while the open one was being deleted.
    NotOpen,
    FolderUnavailable,
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "Give the workspace a name."),
            Self::NameTooLong => write!(f, "Keep the name to {MAX_NAME_CHARS} characters."),
            Self::NameHasControlCharacters => {
                write!(f, "The name can't contain control characters.")
            }
            Self::NameTaken => write!(f, "That name is taken."),
            Self::Unknown(id) => write!(f, "There is no workspace {id}."),
            Self::ActiveCannotBeRemoved => {
                write!(f, "Switch to another workspace before deleting this one.")
            }
            Self::LastCannotBeRemoved => write!(f, "Portal needs at least one workspace."),
            Self::AlreadyActive => write!(f, "That workspace is already open."),
            Self::FilesMissing => write!(f, "That workspace's files are missing."),
            Self::NeedsSetup => write!(f, "That workspace isn't set up yet."),
            Self::AlreadySetUp => write!(f, "That workspace is already set up."),
            Self::NotOpen => write!(f, "That workspace isn't open any more."),
            Self::FolderUnavailable => {
                write!(f, "Portal couldn't make the workspace's folder.")
            }
        }
    }
}

impl std::error::Error for WorkspaceError {}

/// The directory holding one workspace's files.
pub fn workspace_dir(app_files: &Path, id: &str) -> PathBuf {
    if id == MAIN_ID {
        app_files.to_path_buf()
    } else {
        app_files.join(WORKSPACES_DIR).join(id)
    }
}

/// The Debian rootfs of one workspace.
pub fn workspace_rootfs(app_files: &Path, id: &str) -> PathBuf {
    workspace_dir(app_files, id).join(ROOTFS_DIR)
}

pub fn registry_path(app_files: &Path) -> PathBuf {
    app_files.join(WORKSPACES_DIR).join(REGISTRY_FILE)
}

/// Tells whether a rootfs holds a committed install. Production passes
/// [`system_ready`]; tests pass their own.
pub type SystemReady<'a> = &'a dyn Fn(&Path) -> bool;

/// Whether a workspace's Debian install has committed. Main counts while its
/// rootfs is there at all: it is the install Portal had before workspaces
/// (legacy markers included), and its own launch path repairs it rather than
/// offering a fresh install. Once deleted, it needs setup like any other.
pub fn is_set_up(app_files: &Path, id: &str, system_ready: SystemReady<'_>) -> bool {
    let rootfs = workspace_rootfs(app_files, id);
    if id == MAIN_ID {
        fs::symlink_metadata(rootfs).is_ok()
    } else {
        system_ready(&rootfs)
    }
}

/// Files in the app files directory that belong to Main's Debian install
/// rather than to Portal itself: the rootfs with its A/B promotion and
/// quarantine siblings (`runtime-B.*`), the runtime download, tawcroot's
/// hardlink store and tmpfs beside the rootfs, the install plan and the
/// deferred optional apps. An entry matches by its name or `<name>.` prefix.
/// Everything else there (settings, the APK updater, the Mesa layer,
/// diagnostics, `workspaces/`) is shared and is never deleted with Main.
const MAIN_INSTALL_ENTRIES: &[&str] = &[
    ROOTFS_DIR,
    SESSION_FILE,
    ".desktop-session.json.tmp",
    // With its resumable `.part` and `.part.offset`.
    "portal-runtime.tar.xz",
    "portal-arch-runtime.tar.zst",
    "tawcroot",
    ".tawcroot-tmpfs",
    SNAPSHOTS_DIR,
    crate::core::install_plan::INSTALL_PLAN_FILE,
    DEFERRED_OPTIONAL_APPS_FILE,
    ARCH_AUR_SETUP_FILE,
    ARCH_CAELESTIA_SETUP_FILE,
    ARCH_NOCTALIA_SETUP_FILE,
    ARCH_NEXTKDE_SETUP_FILE,
    ARCH_VANILLA_SETUP_FILE,
    ARCH_CONSOLE_SETUP_FILE,
    ARCH_CAELESTIA_HYPR_SETUP_FILE,
    ARCH_APPS_SETUP_FILE,
    ARCH_DMS_SETUP_FILE,
    ARCH_ILLOGICAL_IMPULSE_SETUP_FILE,
    ARCH_AMBXST_SETUP_FILE,
    ARCH_NOCTALIA_HYPR_SETUP_FILE,
    ARCH_OMARCHY_SETUP_FILE,
    SETUP_PAUSED_FILE,
    SETUP_PROGRESS_FILE,
];
/// Deferred jobs may outlive a display and wait behind a foreground
/// installer. They must still belong to this exact installation at every
/// command and completion, even after deletion and reuse of the same ID.
pub struct MaintenanceOwner {
    pub workspace: Workspace,
    pub root: PathBuf,
}

impl MaintenanceOwner {
    pub const DELAY: std::time::Duration = std::time::Duration::from_secs(20);

    pub fn capture(files: &Path, workspace: &Workspace) -> Self {
        Self {
            workspace: workspace.clone(),
            root: workspace_rootfs(files, &workspace.id),
        }
    }

    pub fn ready(
        &self,
        active: &Workspace,
        root: &Path,
        elapsed: std::time::Duration,
        cancelled: bool,
    ) -> bool {
        !cancelled
            && elapsed >= Self::DELAY
            && self.root == root
            && active.id == self.workspace.id
            && active.created_unix == self.workspace.created_unix
            && active.distro == self.workspace.distro
    }
}

const SESSION_FILE: &str = "desktop-session.json";

/// Plasma's shutdown hook acknowledges this launch before `KWin` teardown.
/// A request on its own, even followed by a zero exit, is not approval.
pub fn logout_confirmed(rootfs: &Path, id: &str) -> bool {
    let runtime = rootfs.join("run/user/1000");
    runtime.join("portal-logout-requested").is_file()
        && !runtime.join("portal-logout-declined").exists()
        && fs::read_to_string(rootfs.join("var/lib/localdesktop/session/plasma-logout"))
            .is_ok_and(|marker| marker.trim_end() == id)
}

/// A surface reattachment never starts a new desktop. Only the launch owner
/// writes this record, while the workspace is reserved. No window contents,
/// document names or command lines are persisted.
#[derive(Debug, Serialize, Deserialize)]
pub struct DesktopSession {
    workspace: String,
    created: u64,
    id: String,
    display: i64,
    clean: bool,
}

impl DesktopSession {
    pub fn begin(
        files: &Path,
        owner: &Workspace,
        id: String,
        display: i64,
    ) -> anyhow::Result<(Self, bool)> {
        let path = workspace_dir(files, &owner.id).join(SESSION_FILE);
        let interrupted = fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Self>(&data).ok())
            .is_some_and(|last| {
                !last.clean && last.workspace == owner.id && last.created == owner.created_unix
            });
        let session = Self {
            workspace: owner.id.clone(),
            created: owner.created_unix,
            id,
            display,
            clean: false,
        };
        crate::core::provisioning::write_atomic(&path, &serde_json::to_vec(&session)?)?;
        Ok((session, interrupted))
    }

    pub fn finish(mut self, files: &Path) -> anyhow::Result<()> {
        let path = workspace_dir(files, &self.workspace).join(SESSION_FILE);
        let current: Self = serde_json::from_slice(&fs::read(&path)?)?;
        anyhow::ensure!(
            current.id == self.id
                && current.created == self.created
                && current.workspace == self.workspace,
            "Desktop session changed"
        );
        self.clean = true;
        crate::core::provisioning::write_atomic(&path, &serde_json::to_vec(&self)?)
    }
}

/// Optional apps the installer left for the desktop's first start.
pub const DEFERRED_OPTIONAL_APPS_FILE: &str = "optional-apps-deferred";
/// One-shot opt-in marker set during Arch setup to install `base-devel`, `git`
/// and `yay` automatically before the desktop opens.
pub const ARCH_AUR_SETUP_FILE: &str = "arch-setup-aur-v1";
/// One-shot opt-in marker set during Arch setup to install and enable
/// Caelestia Shell (`caelestia-kde` + `quickshell`) before the desktop opens.
pub const ARCH_CAELESTIA_SETUP_FILE: &str = "arch-setup-caelestia-v1";
/// One-shot opt-in marker set during Arch setup to install and enable
/// Noctalia Shell (`noctalia`) before the desktop opens.
pub const ARCH_NOCTALIA_SETUP_FILE: &str = "arch-setup-noctalia-v1";
/// One-shot opt-in marker set during Arch setup to build and enable
/// `NextKde` (`KOS` desktop shell + `KWin` glass effects) before the desktop opens.
pub const ARCH_NEXTKDE_SETUP_FILE: &str = "arch-setup-nextkde-v1";
/// Install the minimal Hyprland desktop during Arch setup.
pub const ARCH_VANILLA_SETUP_FILE: &str = "arch-setup-vanilla-v1";
pub const ARCH_CONSOLE_SETUP_FILE: &str = "arch-setup-console-v1";
pub const ARCH_CAELESTIA_HYPR_SETUP_FILE: &str = "arch-setup-caelestia-hypr-v1";
pub const ARCH_APPS_SETUP_FILE: &str = "arch-setup-apps-v1";
/// One-shot opt-in marker set during Arch setup to install and enable
/// Dux / `DankMaterialShell` (`dux-shell` on Hyprland) before the desktop opens.
pub const ARCH_DMS_SETUP_FILE: &str = "arch-setup-dms-v1";
/// One-shot opt-in marker set during Arch setup to install and enable
/// End-4 Illogical Impulse (`ii` Quickshell on Hyprland) before the desktop opens.
pub const ARCH_ILLOGICAL_IMPULSE_SETUP_FILE: &str = "arch-setup-illogical-impulse-v1";
/// One-shot opt-in marker set during Arch setup to install and enable
/// Ambxst (`Axenide/Ambxst` on Hyprland) before the desktop opens.
pub const ARCH_AMBXST_SETUP_FILE: &str = "arch-setup-ambxst-v1";
/// One-shot opt-in marker set during Arch setup to install and enable
/// Noctalia Shell on direct-Anland Hyprland before the desktop opens.
pub const ARCH_NOCTALIA_HYPR_SETUP_FILE: &str = "arch-setup-noctalia-hypr-v1";
pub const ARCH_OMARCHY_SETUP_FILE: &str = "arch-setup-omarchy-v1";
/// Where the user paused the first setup, until they resume or cancel it.
pub const SETUP_PAUSED_FILE: &str = "setup-paused-v1.json";
/// How far the first setup's bar was, for when Portal is closed meanwhile.
pub const SETUP_PROGRESS_FILE: &str = "setup-progress-v1";
/// Where a workspace's files go while they are deleted (`.deleting-<id>`,
/// never a valid id), so an interrupted delete leaves nothing that reads as
/// an install and [`finish_deletes`] can tell what is left of it.
const TRASH_PREFIX: &str = ".deleting-";

fn trash_dir(app_files: &Path, id: &str) -> PathBuf {
    app_files
        .join(WORKSPACES_DIR)
        .join(format!("{TRASH_PREFIX}{id}"))
}

/// Keeps a delete and [`finish_deletes`] out of each other's trash.
static DELETE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn is_main_install_entry(name: &str) -> bool {
    MAIN_INSTALL_ENTRIES.iter().any(|entry| {
        name == *entry
            || name
                .strip_prefix(entry)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// The production test of a committed install: the runtime's completion
/// marker. A system that an update left damaged still counts, so it is never
/// offered a fresh setup, which could only replace or delete it.
pub fn system_ready(rootfs: &Path) -> bool {
    crate::core::provisioning::RuntimeArtifact::is_installed(rootfs)
}

/// Trims a name and folds runs of whitespace into one space, then checks it
/// fits the veil.
pub fn normalise_name(name: &str) -> Result<String, WorkspaceError> {
    if name.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return Err(WorkspaceError::NameHasControlCharacters);
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(WorkspaceError::EmptyName);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(WorkspaceError::NameTooLong);
    }
    Ok(name)
}

/// A directory-safe id: lowercase ASCII letters, digits and single dashes.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
        && !id.contains("--")
}

fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // Leave room for a "-<n>" suffix.
    slug.truncate(MAX_ID_CHARS - 4);
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() {
        "workspace".to_owned()
    } else {
        slug
    }
}

impl Registry {
    /// The implicit registry of an install that has never made a second
    /// workspace: just `main`, active.
    pub fn implicit() -> Self {
        Self {
            version: REGISTRY_VERSION,
            active: MAIN_ID.to_owned(),
            open_at_launch: None,
            open_next: None,
            workspaces: vec![Workspace {
                id: MAIN_ID.to_owned(),
                name: MAIN_NAME.to_owned(),
                distro: crate::core::distro::GuestDistro::Debian13,
                created_unix: 0,
                last_used_unix: 0,
            }],
        }
    }

    pub fn get(&self, id: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Workspace, WorkspaceError> {
        self.workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
            .ok_or_else(|| WorkspaceError::Unknown(id.to_owned()))
    }

    /// Records that the running workspace was in use until now, as Portal
    /// restarts out of it. [`Registry::setup_return`] goes back by this.
    fn mark_left(&mut self, now_unix: u64) {
        let active = self.active.clone();
        if let Ok(workspace) = self.get_mut(&active) {
            workspace.last_used_unix = now_unix;
        }
    }

    pub fn active(&self) -> &Workspace {
        self.get(&self.active)
            .expect("a validated registry names an existing active workspace")
    }

    /// The workspace to open when Portal starts.
    pub fn launch_target(&self) -> &Workspace {
        self.open_at_launch
            .as_deref()
            .and_then(|id| self.get(id))
            .unwrap_or_else(|| self.active())
    }

    /// Checks the invariants every other method relies on.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.version >= 1 && self.version <= REGISTRY_VERSION,
            "unsupported workspace registry version {}",
            self.version
        );
        anyhow::ensure!(
            !self.workspaces.is_empty(),
            "the registry lists no workspaces"
        );
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for workspace in &self.workspaces {
            anyhow::ensure!(
                is_valid_id(&workspace.id),
                "invalid workspace id {:?}",
                workspace.id
            );
            anyhow::ensure!(
                ids.insert(workspace.id.as_str()),
                "duplicate workspace id {}",
                workspace.id
            );
            let name = normalise_name(&workspace.name)
                .map_err(|error| anyhow::anyhow!("workspace {}: {error}", workspace.id))?;
            anyhow::ensure!(
                name == workspace.name,
                "workspace {} has an unnormalised name",
                workspace.id
            );
            anyhow::ensure!(
                names.insert(name.to_lowercase()),
                "duplicate workspace name {}",
                workspace.name
            );
        }
        anyhow::ensure!(
            ids.contains(self.active.as_str()),
            "active workspace {} is not listed",
            self.active
        );
        if let Some(launch) = &self.open_at_launch {
            anyhow::ensure!(
                ids.contains(launch.as_str()),
                "launch workspace {launch} is not listed"
            );
        }
        if let Some(next) = &self.open_next {
            anyhow::ensure!(
                ids.contains(next.as_str()),
                "next workspace {next} is not listed"
            );
        }
        Ok(())
    }

    fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        let name = name.to_lowercase();
        self.workspaces.iter().any(|workspace| {
            Some(workspace.id.as_str()) != except && workspace.name.to_lowercase() == name
        })
    }

    /// `name` as it is, or with a number that no other workspace has.
    fn free_name(&self, name: &str, for_id: Option<&String>) -> String {
        let name = normalise_name(name).unwrap_or_else(|_| "Backup".into());
        let except = for_id.map(String::as_str);
        let numbered = |n| {
            let suffix = format!(" {n}");
            let room = MAX_NAME_CHARS - suffix.len();
            let base: String = name.chars().take(room).collect();
            base.trim_end().to_owned() + &suffix
        };
        // One more than there are workspaces, so one of these is free.
        let numbers = 2..=self.workspaces.len() + 2;
        std::iter::once(name.clone())
            .chain(numbers.map(numbered))
            .find(|name| !self.name_taken(name, except))
            .unwrap_or(name)
    }

    fn unique_id(&self, name: &str, also_taken: &dyn Fn(&str) -> bool) -> String {
        let base = slug(name);
        let mut id = base.clone();
        let mut n = 2;
        // `main` is reserved for the app files directory itself.
        while id == MAIN_ID || self.get(&id).is_some() || also_taken(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    /// Registers a new workspace for `distro`. Its files are the caller's to
    /// create, in a folder `also_taken` does not know.
    pub fn add(
        &mut self,
        name: &str,
        distro: crate::core::distro::GuestDistro,
        now_unix: u64,
        also_taken: &dyn Fn(&str) -> bool,
    ) -> Result<Workspace, WorkspaceError> {
        let name = normalise_name(name)?;
        if self.name_taken(&name, None) {
            return Err(WorkspaceError::NameTaken);
        }
        let workspace = Workspace {
            id: self.unique_id(&name, also_taken),
            name,
            distro,
            created_unix: now_unix,
            last_used_unix: 0,
        };
        self.workspaces.push(workspace.clone());
        Ok(workspace)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), WorkspaceError> {
        let name = normalise_name(name)?;
        if self.name_taken(&name, Some(id)) {
            return Err(WorkspaceError::NameTaken);
        }
        self.get_mut(id)?.name = name;
        Ok(())
    }

    /// Changes `id`'s distribution while it is still being set up.
    pub fn set_distro(
        &mut self,
        app_files: &Path,
        id: &str,
        distro: crate::core::distro::GuestDistro,
        system_ready: SystemReady<'_>,
    ) -> Result<Workspace, WorkspaceError> {
        if is_set_up(app_files, id, system_ready) {
            return Err(WorkspaceError::AlreadySetUp);
        }
        let workspace = self.get_mut(id)?;
        workspace.distro = distro;
        Ok(workspace.clone())
    }

    /// Unregisters a workspace that is not running, Main included. Deleting
    /// its files is the caller's job, after the registry without it has been
    /// saved.
    pub fn remove(&mut self, id: &str) -> Result<Workspace, WorkspaceError> {
        let index = self
            .workspaces
            .iter()
            .position(|workspace| workspace.id == id)
            .ok_or_else(|| WorkspaceError::Unknown(id.to_owned()))?;
        if self.active == id {
            return Err(WorkspaceError::ActiveCannotBeRemoved);
        }
        if self.workspaces.len() == 1 {
            return Err(WorkspaceError::LastCannotBeRemoved);
        }
        if self.open_at_launch.as_deref() == Some(id) {
            self.open_at_launch = None;
        }
        if self.open_next.as_deref() == Some(id) {
            self.open_next = None;
        }
        Ok(self.workspaces.remove(index))
    }

    pub fn set_active(&mut self, id: &str, now_unix: u64) -> Result<(), WorkspaceError> {
        self.get_mut(id)?.last_used_unix = now_unix;
        id.clone_into(&mut self.active);
        Ok(())
    }

    /// The workspace a switch to `id` would open, if it can open. One whose
    /// install hasn't committed opens through a restart into its installer
    /// instead ([`Registry::request_setup`]).
    pub fn switch_target(
        &self,
        app_files: &Path,
        id: &str,
        system_ready: SystemReady<'_>,
    ) -> Result<Workspace, WorkspaceError> {
        let target = self
            .get(id)
            .ok_or_else(|| WorkspaceError::Unknown(id.to_owned()))?;
        if self.active == id {
            return Err(WorkspaceError::AlreadyActive);
        }
        if !workspace_dir(app_files, id).is_dir() {
            return Err(WorkspaceError::FilesMissing);
        }
        if !is_set_up(app_files, id, system_ready) {
            return Err(WorkspaceError::NeedsSetup);
        }
        Ok(target.clone())
    }

    /// Registers a new, empty workspace for `distro`, makes its folder and
    /// asks the next launch to open it. A folder left behind by an earlier
    /// workspace is never reused, so a new workspace is always a clean system.
    pub fn create(
        &mut self,
        app_files: &Path,
        name: &str,
        distro: crate::core::distro::GuestDistro,
        now_unix: u64,
    ) -> Result<Workspace, WorkspaceError> {
        let workspace = self.add(name, distro, now_unix, &|id| {
            fs::symlink_metadata(workspace_dir(app_files, id)).is_ok()
        })?;
        if fs::create_dir_all(workspace_dir(app_files, &workspace.id)).is_err() {
            self.workspaces.retain(|listed| listed.id != workspace.id);
            return Err(WorkspaceError::FolderUnavailable);
        }
        self.mark_left(now_unix);
        self.open_next = Some(workspace.id.clone());
        Ok(workspace)
    }

    /// Asks the next launch to open `id`, for an app that is in it.
    pub fn request_open(
        &mut self,
        app_files: &Path,
        id: &str,
        system_ready: SystemReady<'_>,
    ) -> Result<(), WorkspaceError> {
        self.get(id)
            .ok_or_else(|| WorkspaceError::Unknown(id.to_owned()))?;
        if !is_set_up(app_files, id, system_ready) {
            return Err(WorkspaceError::NeedsSetup);
        }
        self.open_next = Some(id.to_owned());
        Ok(())
    }

    /// Asks the next launch to open `id`, whose install hasn't committed, so
    /// its installer starts or resumes there.
    pub fn request_setup(
        &mut self,
        app_files: &Path,
        id: &str,
        now_unix: u64,
        system_ready: SystemReady<'_>,
    ) -> Result<Workspace, WorkspaceError> {
        let target = self
            .get(id)
            .ok_or_else(|| WorkspaceError::Unknown(id.to_owned()))?
            .clone();
        if is_set_up(app_files, id, system_ready) {
            return Err(WorkspaceError::AlreadySetUp);
        }
        // A folder that went missing starts again empty.
        fs::create_dir_all(workspace_dir(app_files, id))
            .map_err(|_| WorkspaceError::FolderUnavailable)?;
        self.mark_left(now_unix);
        self.open_next = Some(id.to_owned());
        Ok(target)
    }

    /// Where the running workspace's installer goes back to if its setup is
    /// given up: the most recently used workspace that is set up. `None`
    /// when the running workspace is set up, or when no other one is (its
    /// installer is then the only way on).
    pub fn setup_return(
        &self,
        app_files: &Path,
        system_ready: SystemReady<'_>,
    ) -> Option<&Workspace> {
        if is_set_up(app_files, &self.active, system_ready) {
            return None;
        }
        self.workspaces
            .iter()
            .filter(|workspace| {
                workspace.id != self.active && is_set_up(app_files, &workspace.id, system_ready)
            })
            .max_by_key(|workspace| workspace.last_used_unix)
    }

    /// Where Portal goes if the running workspace is deleted: the most
    /// recently used other one that is set up, else the most recently used
    /// other one (through its installer). `None` when it is the only one.
    pub fn after_deleting_active(
        &self,
        app_files: &Path,
        system_ready: SystemReady<'_>,
    ) -> Option<&Workspace> {
        let others = || {
            self.workspaces
                .iter()
                .filter(|workspace| workspace.id != self.active)
        };
        others()
            .filter(|workspace| is_set_up(app_files, &workspace.id, system_ready))
            .max_by_key(|workspace| workspace.last_used_unix)
            .or_else(|| others().max_by_key(|workspace| workspace.last_used_unix))
    }

    /// Empties the running workspace for a fresh install, as deleting the
    /// last one does: it stays listed, needing setup, and the next launch
    /// opens its installer. Launch stops preferring it, so Portal doesn't
    /// start into an installer every time. Deleting its files is the
    /// caller's job, after this is saved.
    pub fn reset_active(&mut self, id: &str, now_unix: u64) -> Result<Workspace, WorkspaceError> {
        if self.active != id {
            return Err(WorkspaceError::NotOpen);
        }
        if self.open_at_launch.as_deref() == Some(id) {
            self.open_at_launch = None;
        }
        self.open_next = Some(id.to_owned());
        let workspace = self.get_mut(id)?;
        workspace.last_used_unix = now_unix;
        Ok(workspace.clone())
    }

    /// Gives up the running workspace's unfinished setup: Portal goes back
    /// to [`Registry::setup_return`] and the workspace is unregistered.
    /// Returns (the one given up, the one to open). Deleting its files is the
    /// caller's job, after this registry is saved.
    pub fn abandon_setup(
        &mut self,
        app_files: &Path,
        system_ready: SystemReady<'_>,
    ) -> Result<(Workspace, Workspace), WorkspaceError> {
        let id = self.active.clone();
        let back = self
            .setup_return(app_files, system_ready)
            .ok_or(WorkspaceError::AlreadySetUp)?
            .clone();
        self.active.clone_from(&back.id);
        self.open_next = Some(back.id.clone());
        let removed = self.remove(&id)?;
        Ok((removed, back))
    }

    /// What the veil's Workspaces card and the installer show, in the order
    /// the workspaces were made, so no card moves when another one opens.
    pub fn listing_json(&self, app_files: &Path, system_ready: SystemReady<'_>) -> String {
        let workspaces = &self.workspaces;
        let active_distro = self.active().distro;
        serde_json::json!({
            "active": self.active,
            "activeDistro": active_distro.id(),
            "openAtLaunch": self.open_at_launch,
            "setupReturn": self.setup_return(app_files, system_ready).map(|workspace| {
                serde_json::json!({ "id": workspace.id, "name": workspace.name })
            }),
            "afterDelete": self.after_deleting_active(app_files, system_ready).map(|workspace| {
                serde_json::json!({ "id": workspace.id, "name": workspace.name })
            }),
            "workspaces": workspaces
                .iter()
                .map(|workspace| serde_json::json!({
                    "id": workspace.id,
                    "name": workspace.name,
                    "distro": workspace.distro.id(),
                    "distroLabel": workspace.distro.short_name(),
                    "experimental": workspace.distro.is_experimental(),
                    "created": workspace.created_unix,
                    "lastUsed": workspace.last_used_unix,
                    "needsSetup": !is_set_up(app_files, &workspace.id, system_ready),
                }))
                .collect::<Vec<_>>(),
        })
        .to_string()
    }

    pub fn set_open_at_launch(&mut self, id: Option<&str>) -> Result<(), WorkspaceError> {
        if let Some(id) = id {
            self.get_mut(id)?;
        }
        self.open_at_launch = id.map(str::to_owned);
        Ok(())
    }

    /// Reads the registry. A missing file is the implicit single-workspace
    /// registry; an unreadable or invalid one is an error.
    pub fn read(app_files: &Path) -> anyhow::Result<Self> {
        let path = registry_path(app_files);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::implicit())
            }
            Err(error) => return Err(error.into()),
        };
        Self::parse(&text)
    }

    /// Reads the registry, falling back to `main` when it cannot be used. A
    /// file that was read but is malformed is kept aside for diagnostics;
    /// one that could not be read at all is left alone for the next launch.
    pub fn load(app_files: &Path) -> Self {
        let path = registry_path(app_files);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::implicit(),
            Err(error) => {
                log::warn!(
                    "Workspace registry {} is unreadable ({error}); opening Main",
                    path.display()
                );
                return Self::implicit();
            }
        };
        match Self::parse(&text) {
            Ok(registry) => registry,
            Err(error) => {
                log::warn!(
                    "Workspace registry {} is malformed ({error}); opening Main",
                    path.display()
                );
                let aside = path.with_extension("json.invalid");
                if let Err(error) = fs::rename(&path, &aside) {
                    log::warn!("Could not set the malformed registry aside: {error}");
                }
                Self::implicit()
            }
        }
    }

    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let registry: Self = serde_json::from_str(text)?;
        registry.validate()?;
        Ok(registry)
    }

    pub fn save(&self, app_files: &Path) -> anyhow::Result<()> {
        self.validate()?;
        let json = serde_json::to_vec_pretty(self)?;
        crate::core::provisioning::write_atomic(&registry_path(app_files), &json)
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The workspace directory this process runs; `None` until [`activate`].
static ACTIVE_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);
/// The guest distribution this process runs; Debian 13 until [`activate`].
static ACTIVE_DISTRO: RwLock<crate::core::distro::GuestDistro> =
    RwLock::new(crate::core::distro::GuestDistro::Debian13);

/// The directory of the workspace this process runs. Before [`activate`],
/// and if it never succeeds, that is `main`: the app files directory, as
/// before workspaces existed.
pub fn active_dir(app_files: &Path) -> PathBuf {
    ACTIVE_DIR
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_else(|| app_files.to_path_buf())
}

/// Points this process at one workspace's directory. Only call it while no
/// guest process runs.
pub fn set_active_dir(dir: PathBuf) {
    *ACTIVE_DIR
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir);
}

/// The distribution of the workspace this process runs.
pub fn active_distro() -> crate::core::distro::GuestDistro {
    *ACTIVE_DISTRO
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Points this process at one workspace's distribution. Only call it while no
/// guest process runs.
pub fn set_active_distro(distro: crate::core::distro::GuestDistro) {
    *ACTIVE_DISTRO
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = distro;
}

/// An empty folder to unpack a workspace into. Portal deletes what it still
/// finds there when it starts, so nothing half-unpacked is ever used or kept.
pub fn make_incoming(app_files: &Path) -> anyhow::Result<PathBuf> {
    let incoming = trash_dir(app_files, "incoming");
    let _guard = DELETE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    remove_tree(&incoming)?;
    fs::create_dir_all(&incoming)?;
    Ok(incoming)
}

/// Makes the system unpacked in `incoming` a workspace called `name`, or that
/// with a number if there is one: a new one, or with `replace_running` the
/// running one, whose unfinished setup is deleted for it. That keeps a name
/// the user gave it, as they did if it is not the first.
pub fn adopt(
    app_files: &Path,
    incoming: &Path,
    name: &str,
    distro: crate::core::distro::GuestDistro,
    now_unix: u64,
    replace_running: bool,
) -> anyhow::Result<Workspace> {
    let active = Registry::read(app_files)?.active;
    if replace_running {
        delete_files(app_files, &active)?;
        let dir = workspace_dir(app_files, &active);
        fs::create_dir_all(&dir)?;
        for entry in fs::read_dir(incoming)? {
            let entry = entry?;
            // The system goes last: with it, the workspace is set up.
            if entry.file_name() != ROOTFS_DIR {
                fs::rename(entry.path(), dir.join(entry.file_name()))?;
            }
        }
    }
    let (_, workspace) = edit(app_files, |registry| {
        let name = registry.free_name(name, replace_running.then_some(&active));
        if replace_running {
            if active == MAIN_ID {
                registry.rename(&active, &name)?;
            }
            return registry.set_distro(app_files, &active, distro, &system_ready);
        }
        let workspace = registry.add(&name, distro, now_unix, &|id| {
            fs::symlink_metadata(workspace_dir(app_files, id)).is_ok()
        })?;
        fs::rename(incoming, workspace_dir(app_files, &workspace.id))
            .map_err(|_| WorkspaceError::FolderUnavailable)?;
        Ok(workspace)
    })?;
    if replace_running {
        fs::rename(
            incoming.join(ROOTFS_DIR),
            workspace_rootfs(app_files, &active),
        )?;
    }
    Ok(workspace)
}

/// Serialises registry edits within this process: the veil and the switch
/// worker both read, change and save it.
static EDIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Reads the registry, applies one change and saves it. A registry that
/// cannot be read is never overwritten.
pub fn edit<T>(
    app_files: &Path,
    change: impl FnOnce(&mut Registry) -> Result<T, WorkspaceError>,
) -> anyhow::Result<(Registry, T)> {
    let _guard = EDIT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut registry = Registry::read(app_files)?;
    let value = change(&mut registry)?;
    registry.save(app_files)?;
    Ok((registry, value))
}

/// Records `id` as the running workspace and points this process at it.
/// The guest must already be stopped.
pub fn switch_to(
    app_files: &Path,
    id: &str,
    now_unix: u64,
    system_ready: SystemReady<'_>,
) -> anyhow::Result<Workspace> {
    let (_, target) = edit(app_files, |registry| {
        let target = registry.switch_target(app_files, id, system_ready)?;
        // "Used 5 minutes ago" means when it was last on screen.
        let left = registry.active.clone();
        registry.get_mut(&left)?.last_used_unix = now_unix;
        registry.set_active(id, now_unix)?;
        Ok(target)
    })?;
    set_active_dir(workspace_dir(app_files, id));
    set_active_distro(target.distro);
    Ok(target)
}

/// Picks the workspace to open at launch and points this process at it.
///
/// A one-shot `open_next` wins once and is cleared. A launch target whose
/// directory has gone (deleted by hand, or a half-made workspace) is skipped
/// for `main` if it is still listed, else for the last one used that still
/// has its directory, so Portal never starts into nothing. With none left,
/// the target's folder is made again and its installer starts there. The
/// registry is written only when something changed.
pub fn activate(app_files: &Path, now_unix: u64) -> Workspace {
    let mut registry = Registry::load(app_files);
    let once = registry.open_next.take();
    let mut target = once
        .as_deref()
        .and_then(|id| registry.get(id))
        .unwrap_or_else(|| registry.launch_target())
        .clone();
    if !workspace_dir(app_files, &target.id).is_dir() {
        let fallback = registry
            .workspaces
            .iter()
            .filter(|workspace| workspace_dir(app_files, &workspace.id).is_dir())
            .max_by_key(|workspace| (workspace.id == MAIN_ID, workspace.last_used_unix));
        match fallback {
            Some(fallback) => {
                log::warn!(
                    "Workspace {} has no directory; opening {}",
                    target.id,
                    fallback.id
                );
                target = fallback.clone();
            }
            None => {
                if let Err(error) = fs::create_dir_all(workspace_dir(app_files, &target.id)) {
                    log::warn!("Could not remake workspace {}'s folder: {error}", target.id);
                }
            }
        }
    }
    if registry.active != target.id || once.is_some() {
        if registry.active != target.id {
            let _ = registry.set_active(&target.id, now_unix);
        }
        if let Err(error) = registry.save(app_files) {
            log::warn!("Could not record the active workspace: {error}");
        }
    }
    set_active_dir(workspace_dir(app_files, &target.id));
    set_active_distro(target.distro);
    target
}

/// Registers a new workspace for `distro` with an empty folder and asks the
/// next launch to open it, where the first-run installer sets it up.
pub fn create(
    app_files: &Path,
    name: &str,
    distro: crate::core::distro::GuestDistro,
    now_unix: u64,
) -> anyhow::Result<Workspace> {
    let (_, workspace) = edit(app_files, |registry| {
        registry.create(app_files, name, distro, now_unix)
    })?;
    Ok(workspace)
}

/// Persists a distribution choice for `id` before its setup has finished.
pub fn set_distro(
    app_files: &Path,
    id: &str,
    distro: crate::core::distro::GuestDistro,
    system_ready: SystemReady<'_>,
) -> anyhow::Result<Workspace> {
    let (_, workspace) = edit(app_files, |registry| {
        registry.set_distro(app_files, id, distro, system_ready)
    })?;
    Ok(workspace)
}

/// Asks the next launch to open `id` so its installer starts or resumes.
pub fn request_setup(
    app_files: &Path,
    id: &str,
    now_unix: u64,
    system_ready: SystemReady<'_>,
) -> anyhow::Result<Workspace> {
    let (_, workspace) = edit(app_files, |registry| {
        registry.request_setup(app_files, id, now_unix, system_ready)
    })?;
    Ok(workspace)
}

/// Gives up the running workspace's unfinished setup and deletes its files.
/// Returns the workspace the next launch opens. The registry is saved
/// before anything is deleted, so an interrupted delete leaves only an
/// unlisted folder, which no new workspace reuses.
pub fn abandon_setup(app_files: &Path, system_ready: SystemReady<'_>) -> anyhow::Result<Workspace> {
    let (_, (removed, back)) = edit(app_files, |registry| {
        registry.abandon_setup(app_files, system_ready)
    })?;
    if let Err(error) = delete_files(app_files, &removed.id) {
        log::warn!(
            "Workspace {} was given up but its files remain: {error:#}",
            removed.id
        );
    }
    Ok(back)
}

/// Deletes a workspace that isn't running, files and all; Main too, whose
/// install files leave the app files directory while Portal's own stay.
/// The registry is saved first, so an interrupted delete leaves only
/// unlisted files.
pub fn delete(app_files: &Path, id: &str) -> anyhow::Result<Workspace> {
    let (_, removed) = edit(app_files, |registry| registry.remove(id))?;
    delete_files(app_files, &removed.id)?;
    Ok(removed)
}

/// Where Portal goes once the running workspace is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterDelete {
    /// Another workspace that is set up, opened in place like any switch.
    /// The caller points this process at it ([`set_active_dir`]) and then
    /// deletes the old one's files, once the switch is under way.
    Switched(Workspace),
    /// Opened by the next launch, which Portal must restart into: another
    /// workspace whose setup never finished, or, when none is left, the
    /// deleted one again, emptied for a fresh install. Its files are gone.
    Restart(Workspace),
}

/// Deletes the running workspace. With others left, it is unregistered and
/// Portal moves to [`Registry::after_deleting_active`]; as the last one, it
/// is emptied for a fresh install ([`Registry::reset_active`]). The guest
/// must already be stopped. `id` is the workspace the user chose and
/// `expected` where the caller planned to go, so a registry that changed
/// since never deletes the wrong one or lands somewhere unplanned.
pub fn delete_running(
    app_files: &Path,
    id: &str,
    expected: Option<&str>,
    now_unix: u64,
    system_ready: SystemReady<'_>,
) -> anyhow::Result<AfterDelete> {
    let (_, after) = edit(app_files, |registry| {
        if registry.active != id {
            return Err(WorkspaceError::NotOpen);
        }
        let next = registry
            .after_deleting_active(app_files, system_ready)
            .cloned();
        if next.as_ref().map(|next| next.id.as_str()) != expected {
            return Err(WorkspaceError::NotOpen);
        }
        Ok(match next {
            Some(next) if is_set_up(app_files, &next.id, system_ready) => {
                registry.switch_target(app_files, &next.id, system_ready)?;
                registry.set_active(&next.id, now_unix)?;
                registry.remove(id)?;
                AfterDelete::Switched(next)
            }
            Some(next) => {
                registry.active.clone_from(&next.id);
                registry.open_next = Some(next.id.clone());
                registry.remove(id)?;
                AfterDelete::Restart(next)
            }
            None => AfterDelete::Restart(registry.reset_active(id, now_unix)?),
        })
    })?;
    match &after {
        AfterDelete::Switched(_) => {}
        AfterDelete::Restart(next) if next.id == id => {
            delete_files(app_files, id)?;
            // The next launch opens it only if its folder is there.
            fs::create_dir_all(workspace_dir(app_files, id))?;
        }
        AfterDelete::Restart(_) => delete_files(app_files, id)?,
    }
    Ok(after)
}

/// Deletes one workspace's files: its folder, or for Main (the app files
/// directory itself) only [`MAIN_INSTALL_ENTRIES`]. Directories the guest
/// left without write permission are opened up first, since a rootfs may
/// hold read-only trees.
pub fn delete_files(app_files: &Path, id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(is_valid_id(id), "refusing to delete workspace {id:?}");
    let _guard = DELETE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if id == MAIN_ID {
        return delete_main_files(app_files);
    }
    let dir = workspace_dir(app_files, id);
    if fs::symlink_metadata(&dir).is_err() {
        return Ok(());
    }
    let trash = trash_dir(app_files, id);
    remove_tree(&trash)?;
    fs::rename(&dir, &trash)?;
    remove_tree(&trash)
}

/// Finishes deletes that Portal was closed in the middle of. Only trash is
/// touched: an unlisted workspace folder may belong to a registry that was
/// lost, so it is never deleted here. Blocking; returns how many it finished.
pub fn finish_deletes(app_files: &Path) -> usize {
    let _guard = DELETE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Ok(entries) = fs::read_dir(app_files.join(WORKSPACES_DIR)) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TRASH_PREFIX))
        })
        .filter(|entry| match remove_tree(&entry.path()) {
            Ok(()) => true,
            Err(error) => {
                log::warn!(
                    "Could not finish deleting {}: {error}",
                    entry.path().display()
                );
                false
            }
        })
        .count()
}

/// Moves Main's install files into one trash folder, each in a single
/// rename, then deletes that. An interrupted delete leaves only the trash,
/// never a partial rootfs that could read as an install; [`finish_deletes`]
/// or the next delete finishes it.
fn delete_main_files(app_files: &Path) -> anyhow::Result<()> {
    let trash = trash_dir(app_files, MAIN_ID);
    remove_tree(&trash)?;
    fs::create_dir_all(&trash)?;
    for entry in fs::read_dir(app_files)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(is_main_install_entry) {
            fs::rename(entry.path(), trash.join(&name))?;
        }
    }
    remove_tree(&trash)
}

/// Deletes a folder with everything in it, if it is there.
pub(crate) fn remove_tree(dir: &Path) -> anyhow::Result<()> {
    if fs::symlink_metadata(dir).is_err() || fs::remove_dir_all(dir).is_ok() {
        return Ok(());
    }
    open_up_directories(dir);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(unix)]
fn open_up_directories(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        // symlink_metadata: a link is removed, never followed.
        let Ok(metadata) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        let mode = metadata.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(mode | 0o700));
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            pending.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
}

#[cfg(not(unix))]
fn open_up_directories(_dir: &Path) {}
