//! Snapshots and backups of a workspace.
//!
//! A **snapshot** is a point a workspace can go back to on this device. It
//! holds the system (`/usr`, `/etc`, `/var`, ...) and the user's settings (the
//! dot folders in `/home`), never their documents: going back after a bad
//! update must not take their work along. Each one lists every file, but
//! stores only contents no earlier snapshot has.
//!
//! A **backup** ([`archive`]) is everything in one `.tar.zst` file the user
//! keeps wherever they like. Any computer can open it.
//!
//! Beside a workspace's rootfs, and deleted with it:
//!
//! ```text
//! snapshots/<id>.json    what the UI needs, and the packs it uses; written
//!                        last, so a snapshot without it does not exist
//! snapshots/trees/<id>   every file, folder and link (zstd JSON)
//! snapshots/packs/<name> file contents, about 8 MB at a time (zstd); never
//!                        changed once written
//! snapshots/restoring    a restore under way: repeated until it completes
//! snapshots/staging/     files a restore has unpacked but not yet moved
//! ```
//!
//! Three rules keep this simple, and safe wherever Portal is killed:
//!
//! * No contents are ever edited. A snapshot is new files, then the one that
//!   makes them count. Whatever no snapshot names is swept away.
//! * A restore unpacks and checks everything it needs first. Only then does it
//!   touch the workspace, by moving finished files into place, and doing that
//!   again from any point gives the same result.
//! * A file is unchanged while its inode, size and both times are. The kernel
//!   sets the change time, so no program can fake it.
//!
//! Hard links: Android denies them to apps, so tawcroot keeps a linked file in
//! its store and makes every name a symlink to it (`linkstore.c`). [`tree`]
//! reads those names as what they stand for.

pub mod archive;
pub mod policy;
pub mod restore;
pub mod store;
pub mod tree;

use std::{
    ffi::OsStr,
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
};

/// Where one workspace keeps what snapshots deal with.
#[derive(Clone, Debug)]
pub struct Place {
    pub rootfs: PathBuf,
    /// tawcroot's hard link store, beside the rootfs.
    pub links: PathBuf,
    pub snapshots: PathBuf,
}

const LINK_STORE_DIR: &str = "tawcroot";

impl Place {
    pub fn of(workspace_dir: &Path) -> Self {
        Self {
            rootfs: workspace_dir.join(crate::core::workspaces::ROOTFS_DIR),
            links: workspace_dir.join(LINK_STORE_DIR),
            snapshots: workspace_dir.join(crate::core::workspaces::SNAPSHOTS_DIR),
        }
    }

    /// When package managers last wrote down what is installed. Different once
    /// they did it again.
    pub(crate) fn packages(&self) -> [Option<i64>; 2] {
        ["var/lib/dpkg/status", "var/lib/pacman/local"].map(|record| {
            fs::symlink_metadata(self.rootfs.join(record))
                .ok()
                .map(|metadata| tree::modified(&metadata))
        })
    }

    /// Where tawcroot keeps the hard-linked files.
    pub(crate) fn objects(&self) -> PathBuf {
        self.links.join("link")
    }
}

/// How a long operation runs: how wide, whether it should stop, and who hears
/// how far it is (0 to 1).
#[derive(Clone, Copy)]
pub struct Work<'a> {
    pub threads: usize,
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
    pub progress: &'a (dyn Fn(f32) + Sync),
}

impl Work<'_> {
    /// Err once the caller wants it to stop.
    pub fn proceed(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!(self.cancelled)(), Cancelled);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cancelled")
    }
}

/// Packages were installed or removed meanwhile, so what was read may be half
/// of one state and half of another.
#[derive(Clone, Copy, Debug)]
pub struct PackagesChanged;

impl std::fmt::Display for PackagesChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Packages were being installed")
    }
}

/// Storage ran out, or would.
#[derive(Clone, Copy, Debug)]
pub struct NoRoom {
    pub needed: u64,
    pub free: u64,
}

impl std::fmt::Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Needs {} MB of free storage; {} MB is free",
            self.needed >> 20,
            self.free >> 20
        )
    }
}

/// Err with [`NoRoom`] when fewer than `needed` bytes are free at `path`.
pub fn ensure_room(path: &Path, needed: u64) -> anyhow::Result<()> {
    let free = crate::core::provisioning::available_bytes(path)?;
    anyhow::ensure!(free >= needed, NoRoom { needed, free });
    Ok(())
}

/// `path`, a path inside the guest without its leading slash, under `root`.
pub(crate) fn at(root: &Path, path: &[u8]) -> PathBuf {
    root.join(OsStr::from_bytes(path))
}

/// Runs `work` on every item across `threads` threads. Results keep the order
/// of the items.
pub(crate) fn parallel<T: Sync, R: Send>(
    threads: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|scope| {
        for _ in 0..threads.clamp(1, items.len().max(1)) {
            scope.spawn(|| {
                let mut mine = Vec::new();
                while let Some((index, item)) = {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    items.get(index).map(|item| (index, item))
                } {
                    mine.push((index, work(item)));
                }
                done.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(mine);
            });
        }
    });
    let mut done = done
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Opens a file for reading, also one whose own mode forbids it: Portal owns
/// it, but unlike root has to ask for the permission first. Never follows a
/// link or waits for a pipe that took the file's place.
pub(crate) fn open_any(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let open = || {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    };
    match open() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let mode = fs::symlink_metadata(path)?.mode() & 0o7777;
            fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o400))?;
            let file = open();
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
            file
        }
        other => other,
    }
}

/// Waits until everything written to the storage holding `path` would survive
/// the device losing power.
pub(crate) fn flush_storage(path: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let directory = fs::File::open(path)?;
    // SAFETY: a symbol of this process.
    let syncfs = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"syncfs".as_ptr()) };
    if syncfs.is_null() {
        // Android has it since version 9. This flushes every storage.
        // SAFETY: has no arguments and can't fail.
        unsafe { libc::sync() };
        return Ok(());
    }
    // SAFETY: `int syncfs(int fd)`, with an open descriptor.
    let failed = unsafe {
        let syncfs: extern "C" fn(libc::c_int) -> libc::c_int = std::mem::transmute(syncfs);
        syncfs(directory.as_raw_fd()) != 0
    };
    if failed {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
