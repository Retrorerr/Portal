//! What is in a workspace: which files a snapshot or backup takes, and the
//! list of them.

use super::{at, Place, Work};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::HashSet,
    fs, io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Condvar, Mutex, PoisonError,
    },
};

/// App settings past this are the app's data (a game library, a browser's
/// offline copies), which no desktop needs to start.
const LARGE_SETTINGS: u64 = 256 << 20;
/// The same for a service's folder in `/var/lib` (Flatpak apps, databases).
const LARGE_STATE: u64 = 1 << 30;
/// A file changed this shortly before it was read may change again without its
/// times showing it, so it is read again next time.
const SETTLE_NS: i64 = 60_000_000_000;

/// Whose a path is, which decides what going back does to it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Part {
    /// The distribution, its packages and their state.
    System,
    /// Dot files and folders in a home folder.
    Settings,
    /// Everything else in a home folder.
    Documents,
}

/// What a scan takes in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Extent {
    /// The system and settings, without anything large.
    Snapshot,
    /// All of it, documents included.
    Everything,
}

fn components(path: &[u8]) -> Vec<&[u8]> {
    path.split(|byte| *byte == b'/').collect()
}

/// tawcroot records a file's Linux owner beside it, in a file of this name.
fn recorded_name(name: &[u8]) -> &[u8] {
    name.strip_prefix(b".proot-meta-file.")
        .and_then(|name| name.strip_suffix(b".meta"))
        .unwrap_or(name)
}

pub fn part_of(path: &[u8]) -> Part {
    match components(path)[..] {
        [b"home", _] => Part::Documents,
        [b"home", _, name, ..] if recorded_name(name).starts_with(b".") => Part::Settings,
        [b"home", _, _, ..] => Part::Documents,
        _ => Part::System,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Contents {
    All,
    /// Caches: the folders stay, since programs expect them, but not the files.
    FoldersOnly,
    /// Not listed, and left alone by a restore.
    LeftAlone,
}

fn contents_of(path: &[u8], extent: Extent) -> Contents {
    let snapshot = extent == Extent::Snapshot;
    match components(path)[..] {
        [b"tmp"] | [b"var", b"tmp"] | [b"root", b".cache"] | [b"home", _, b".cache"] => {
            Contents::LeftAlone
        }
        // Mount points and what a running system puts there.
        [b"proc" | b"sys" | b"dev" | b"run"] if snapshot => Contents::LeftAlone,
        // Going back must not erase what explains why.
        [b"var", b"log"] | [b"var", b"lib", b"localdesktop", b"session"] if snapshot => {
            Contents::LeftAlone
        }
        [b"run", ..] | [b"var", b"cache", ..] => Contents::FoldersOnly,
        _ => Contents::All,
    }
}

/// The most a snapshot takes of one app's folder, if `path` is such a folder.
fn app_folder_limit(path: &[u8]) -> Option<u64> {
    match components(path)[..] {
        [b"var", b"lib", _] => Some(LARGE_STATE),
        // These hold a folder for each app.
        [b"home", _, b".config" | b".local" | b".var"]
        | [b"home", _, b".local", b"share" | b"state"]
        | [b"home", _, b".var", b"app"] => None,
        [b"home", _, _]
        | [b"home", _, b".config" | b".local" | b".var", _]
        | [b"home", _, b".local", b"share" | b"state", _]
        | [b"home", _, b".var", b"app", _]
            if part_of(path) == Part::Settings =>
        {
            Some(LARGE_SETTINGS)
        }
        _ => None,
    }
}

/// Which file this was, and when it last changed in any way. Equal stamps mean
/// an untouched file.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Stamp {
    pub inode: u64,
    /// The kernel's change time in nanoseconds; 0 when it can't be relied on.
    pub changed: i64,
}

impl Stamp {
    pub const fn same(self, other: Self) -> bool {
        self.changed != 0 && self.changed == other.changed && self.inode == other.inode
    }
}

/// The first 16 bytes of a SHA-256.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Hash(pub [u8; 16]);

impl Hash {
    pub fn of(bytes: &[u8]) -> Self {
        use sha2::Digest;
        Self::from_digest(&sha2::Sha256::digest(bytes))
    }

    fn from_digest(digest: &[u8]) -> Self {
        let mut hash = [0; 16];
        hash.copy_from_slice(&digest[..16]);
        Self(hash)
    }
}

impl Serialize for Hash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{:032x}", u128::from_be_bytes(self.0)))
    }
}

impl<'de> Deserialize<'de> for Hash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'_, str>>::deserialize(deserializer)?;
        u128::from_str_radix(&text, 16)
            .map(|value| Self(value.to_be_bytes()))
            .map_err(serde::de::Error::custom)
    }
}

/// Where a piece of a file's content is.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub hash: Hash,
    pub size: u32,
    /// Index into the snapshot's packs.
    pub pack: u32,
    /// Where it starts in the unpacked pack.
    pub offset: u32,
}

/// File names are bytes. Nearly all are text, and are stored as such.
mod name {
    use super::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Name<'a> {
        Text(std::borrow::Cow<'a, str>),
        Bytes(Vec<u8>),
    }

    pub fn serialize<S: Serializer>(name: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        std::str::from_utf8(name)
            .map_or_else(
                |_| Name::Bytes(name.to_vec()),
                |text| Name::Text(text.into()),
            )
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        Ok(match Name::deserialize(deserializer)? {
            Name::Text(text) => text.into_owned().into_bytes(),
            Name::Bytes(bytes) => bytes,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Kind {
    Folder {
        /// What is in it is not listed, and a restore leaves it alone.
        left_alone: bool,
    },
    File {
        size: u64,
        stamp: Stamp,
        chunks: Vec<Chunk>,
    },
    /// A symbolic link.
    Link {
        #[serde(with = "name")]
        target: Vec<u8>,
    },
    /// One name of a hard-linked file, which is `token` in tawcroot's store.
    Shared {
        token: String,
    },
    Pipe,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    /// Without a leading slash. For a hard-linked file, its token.
    #[serde(with = "name")]
    pub path: Vec<u8>,
    pub mode: u32,
    /// Modification time in nanoseconds.
    pub mtime: i64,
    pub kind: Kind,
}

impl Node {
    pub const fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder { .. })
    }

    pub const fn is_left_alone(&self) -> bool {
        matches!(self.kind, Kind::Folder { left_alone: true })
    }

    pub const fn size(&self) -> u64 {
        match self.kind {
            Kind::File { size, .. } => size,
            _ => 0,
        }
    }
}

/// Everything in one snapshot. Both lists are sorted by path.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// The hard-linked files the nodes name, by token.
    pub shared: Vec<Node>,
}

impl Tree {
    pub fn files(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().chain(&self.shared)
    }

    pub fn chunks(&self) -> impl Iterator<Item = &Chunk> {
        self.files().flat_map(|node| match &node.kind {
            Kind::File { chunks, .. } => chunks.as_slice(),
            _ => &[],
        })
    }

    /// The folders whose contents are not listed.
    pub(super) fn left_alone(&self) -> HashSet<&[u8]> {
        self.nodes
            .iter()
            .filter(|node| node.is_left_alone())
            .map(|node| node.path.as_slice())
            .collect()
    }

    pub fn shared(&self, token: &str) -> Option<&Node> {
        find(&self.shared, token.as_bytes())
    }
}

/// The node at `path` in a sorted list.
pub fn find<'a>(nodes: &'a [Node], path: &[u8]) -> Option<&'a Node> {
    nodes
        .binary_search_by(|node| node.path.as_slice().cmp(path))
        .ok()
        .map(|index| &nodes[index])
}

pub const TOKEN_PREFIX: &[u8] = b"tawcroot:link:";

/// The token in a symlink that is really a hard link.
pub fn token_in(target: &[u8]) -> Option<&str> {
    let token = target.strip_prefix(TOKEN_PREFIX)?;
    let is_token = !token.is_empty()
        && token
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'-');
    is_token.then(|| std::str::from_utf8(token).ok()).flatten()
}

/// Whether a file was left alone between two looks at it.
pub(crate) fn same_moment(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    let look = |seen: &fs::Metadata| (seen.len(), seen.ctime(), seen.ctime_nsec());
    look(before) == look(after)
}

pub(crate) fn modified(metadata: &fs::Metadata) -> i64 {
    nanoseconds(metadata.mtime(), metadata.mtime_nsec())
}

const fn nanoseconds(seconds: i64, nanoseconds: i64) -> i64 {
    seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(nanoseconds)
}

pub(crate) fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX)
        })
}

/// What is at `file`, listed as `path`. None for what can't be kept: sockets,
/// which only their owner can make again.
pub(crate) fn describe(
    file: &Path,
    path: Vec<u8>,
    metadata: &fs::Metadata,
    now: i64,
) -> io::Result<Option<Node>> {
    use std::os::unix::fs::FileTypeExt;
    let kind = metadata.file_type();
    let kind = if kind.is_dir() {
        Kind::Folder { left_alone: false }
    } else if kind.is_symlink() {
        let target = fs::read_link(file)?.into_os_string().into_vec();
        match token_in(&target) {
            Some(token) => Kind::Shared {
                token: token.to_owned(),
            },
            None => Kind::Link { target },
        }
    } else if kind.is_file() {
        let changed = nanoseconds(metadata.ctime(), metadata.ctime_nsec());
        Kind::File {
            size: metadata.len(),
            stamp: Stamp {
                inode: metadata.ino(),
                changed: if changed > now.saturating_sub(SETTLE_NS) {
                    0
                } else {
                    changed
                },
            },
            chunks: Vec::new(),
        }
    } else if kind.is_fifo() {
        Kind::Pipe
    } else {
        return Ok(None);
    };
    Ok(Some(Node {
        path,
        mode: metadata.mode() & 0o7777,
        mtime: modified(metadata),
        kind,
    }))
}

/// Folders still to be read, shared by the threads reading them.
struct Pending<J> {
    state: Mutex<(Vec<J>, usize)>,
    changed: Condvar,
}

/// Walks a tree on several threads: `read` handles one folder and returns the
/// ones to read next.
pub(crate) fn walk<J: Send>(threads: usize, first: J, read: impl Fn(J) -> Vec<J> + Sync) {
    let pending = Pending {
        state: Mutex::new((vec![first], 0)),
        changed: Condvar::new(),
    };
    let lock = || pending.state.lock().unwrap_or_else(PoisonError::into_inner);
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| loop {
                let folder = {
                    let mut state = lock();
                    loop {
                        if let Some(folder) = state.0.pop() {
                            state.1 += 1;
                            break folder;
                        }
                        if state.1 == 0 {
                            return;
                        }
                        state = pending
                            .changed
                            .wait(state)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                };
                let more = read(folder);
                let mut state = lock();
                state.0.extend(more);
                state.1 -= 1;
                drop(state);
                pending.changed.notify_all();
            });
        }
    });
}

/// One app's folder: how much is in it, and how much a snapshot takes.
struct AppFolder {
    path: Vec<u8>,
    size: AtomicU64,
    limit: u64,
}

impl AppFolder {
    fn is_too_large(&self) -> bool {
        self.size.load(Ordering::Relaxed) > self.limit
    }
}

struct Folder {
    path: Vec<u8>,
    app: Option<Arc<AppFolder>>,
}

const CACHE_TAG: &[u8] = b"CACHEDIR.TAG";
const CACHE_TAG_CONTENT: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Whether `folder` declares itself a cache (bford.info/cachedir).
fn is_tagged_cache(folder: &Path) -> bool {
    use std::io::Read;
    let mut start = [0; CACHE_TAG_CONTENT.len()];
    fs::File::open(folder.join(std::ffi::OsStr::from_bytes(CACHE_TAG)))
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok_and(|()| start == CACHE_TAG_CONTENT)
}

/// Lists a workspace. Files that vanish meanwhile are left out.
pub fn scan(place: &Place, extent: Extent, work: &Work<'_>) -> anyhow::Result<Tree> {
    let now = now_ns();
    let found: Mutex<Vec<(Node, Option<Arc<AppFolder>>)>> = Mutex::new(Vec::new());
    let failure: Mutex<Option<anyhow::Error>> = Mutex::new(None);
    let fail = |error: anyhow::Error| {
        failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(error);
    };
    let first = Folder {
        path: Vec::new(),
        app: None,
    };
    walk(work.threads, first, |folder| {
        if folder.app.as_ref().is_some_and(|app| app.is_too_large()) {
            return Vec::new();
        }
        if let Err(error) = work.proceed() {
            fail(error);
            return Vec::new();
        }
        let here = at(&place.rootfs, &folder.path);
        let entries = match fs::read_dir(&here) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !folder.path.is_empty() => {
                return Vec::new();
            }
            Err(error) => {
                fail(anyhow::Error::from(error).context(format!("reading {}", here.display())));
                return Vec::new();
            }
        };
        let files_too =
            folder.path.is_empty() || contents_of(&folder.path, extent) == Contents::All;
        let mut nodes = Vec::new();
        let mut folders = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let mut path = folder.path.clone();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(name.as_bytes());
            // What tawcroot knows about the programs that run, as files and
            // folders beside the guest's own.
            if path.starts_with(b".tawcroot-") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_dir() && !files_too {
                continue;
            }
            let documents = extent == Extent::Snapshot && part_of(&path) == Part::Documents;
            let is_home = components(&path).len() == 2;
            if documents && !(is_home && metadata.is_dir()) {
                continue;
            }
            let Ok(Some(mut node)) = describe(&entry.path(), path, &metadata, now) else {
                continue;
            };
            let mut app = folder.app.clone();
            if node.is_folder() {
                let closed = contents_of(&node.path, extent) == Contents::LeftAlone
                    || metadata.mode() & 0o500 != 0o500
                    || is_tagged_cache(&entry.path());
                if closed {
                    node.kind = Kind::Folder { left_alone: true };
                } else {
                    let limit = (extent == Extent::Snapshot)
                        .then(|| app_folder_limit(&node.path))
                        .flatten();
                    if let Some(limit) = limit {
                        app = Some(Arc::new(AppFolder {
                            path: node.path.clone(),
                            size: AtomicU64::new(0),
                            limit,
                        }));
                    }
                    folders.push(Folder {
                        path: node.path.clone(),
                        app: app.clone(),
                    });
                }
            } else if let Some(app) = &app {
                app.size.fetch_add(node.size(), Ordering::Relaxed);
            }
            if !documents {
                nodes.push((node, app));
            }
        }
        found
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(nodes);
        folders
    });
    if let Some(error) = failure.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(error);
    }
    let mut nodes: Vec<Node> = found
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .into_iter()
        .filter_map(|(mut node, app)| {
            if let Some(app) = app.filter(|app| app.is_too_large()) {
                if node.path != app.path {
                    return None;
                }
                node.kind = Kind::Folder { left_alone: true };
            }
            Some(node)
        })
        .collect();
    nodes.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let shared = scan_shared(place, &nodes, now);
    Ok(Tree { nodes, shared })
}

/// The hard-linked files `nodes` name.
fn scan_shared(place: &Place, nodes: &[Node], now: i64) -> Vec<Node> {
    let mut tokens: Vec<&str> = nodes
        .iter()
        .filter_map(|node| match &node.kind {
            Kind::Shared { token } => Some(token.as_str()),
            _ => None,
        })
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    tokens.sort_unstable_by_key(|token| token.as_bytes());
    let objects = place.objects();
    tokens
        .into_iter()
        .filter_map(|token| {
            let file = objects.join(token);
            let metadata = fs::symlink_metadata(&file).ok()?;
            describe(&file, token.as_bytes().to_vec(), &metadata, now).ok()?
        })
        .collect()
}

/// Set by Portal from Android as they change there, so they say nothing about
/// whether the system did.
const FOLLOWS_ANDROID: &[&[u8]] = &[
    b"etc/resolv.conf",
    b"etc/hosts",
    b"etc/hostname",
    b"etc/localtime",
    b"etc/timezone",
];

/// Where `PRoot`, which Portal used until December 2026, kept files with several
/// names. Those names are symlinks to here, in the user's documents, too.
/// Package managers never change such a file, only its names.
pub fn is_proot_link(path: &[u8]) -> bool {
    path.starts_with(b".proot.l2s/")
}

/// Programs and their configuration: what an update changes and a desktop can
/// fail over. State, logs and what programs cache beside themselves change all
/// the time.
pub fn is_program(path: &[u8]) -> bool {
    part_of(path) == Part::System
        && !path.starts_with(b"var/")
        && !path.starts_with(b"root/")
        && !path.starts_with(b".cache/")
        && !is_proot_link(path)
        && !components(path).contains(&b"__pycache__".as_slice())
        && !FOLLOWS_ANDROID.contains(&path)
}

impl Tree {
    /// Equal for two snapshots with the same programs and configuration.
    /// Times don't count: writing the same content again changes nothing.
    pub fn fingerprint(&self) -> Hash {
        use sha2::Digest;
        let mut digest = sha2::Sha256::new();
        for node in self.nodes.iter().filter(|node| is_program(&node.path)) {
            digest.update(&node.path);
            let file = match &node.kind {
                Kind::Shared { token } => self.shared(token).unwrap_or(node),
                _ => node,
            };
            digest.update([0]);
            digest.update(file.mode.to_le_bytes());
            match &file.kind {
                Kind::File { chunks, .. } => {
                    digest.update(b"file");
                    for chunk in chunks {
                        digest.update(chunk.hash.0);
                    }
                }
                Kind::Link { target } => digest.update(target),
                Kind::Folder { .. } => digest.update(b"folder"),
                Kind::Shared { .. } | Kind::Pipe => digest.update(b"other"),
            }
            digest.update([0]);
        }
        Hash::from_digest(&digest.finalize())
    }
}

/// Whether `path` is inside `folder`.
pub(crate) fn is_below(path: &[u8], folder: &[u8]) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.first() == Some(&b'/'))
}

/// Whether `path` is inside one of `folders`.
pub(crate) fn is_inside(path: &[u8], folders: &HashSet<&[u8]>) -> bool {
    !folders.is_empty()
        && path
            .iter()
            .enumerate()
            .any(|(end, byte)| *byte == b'/' && folders.contains(&path[..end]))
}
