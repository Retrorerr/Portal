//! Going back to a snapshot.

use super::{
    at, ensure_room, flush_storage, open_any, parallel,
    store::{self, lock, read_contents, read_tree, Snapshot},
    tree::{
        self, find, is_inside, is_proot_link, part_of, scan, token_in, Extent, Hash, Kind, Node,
        Part, Tree, TOKEN_PREFIX,
    },
    Place, Work,
};
use crate::core::{provisioning::write_atomic, workspaces::remove_tree};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    io::{self, Read},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{symlink, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, UNIX_EPOCH},
};

/// Free storage a restore leaves.
const RESERVE: u64 = 256 << 20;

/// How much goes back. Documents never do.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    System,
    SystemAndSettings,
}

impl Scope {
    fn includes(self, path: &[u8]) -> bool {
        match part_of(path) {
            Part::System => true,
            Part::Settings => self == Self::SystemAndSettings,
            Part::Documents => false,
        }
    }
}

/// Written before the first change to the workspace, removed after the last.
#[derive(Serialize, Deserialize)]
struct Journal {
    snapshot: u64,
    scope: Scope,
}

fn journal_path(place: &Place) -> PathBuf {
    place.snapshots.join("restoring")
}

/// Whether a restore was cut short, which leaves the workspace part old and
/// part new until [`finish_interrupted`].
pub fn is_interrupted(place: &Place) -> bool {
    journal_path(place).exists()
}

/// Completes a restore that was cut short.
pub fn finish_interrupted(place: &Place, work: &Work<'_>) -> anyhow::Result<()> {
    let _lock = lock();
    let journal = match fs::read(journal_path(place)) {
        Ok(journal) => serde_json::from_slice::<Journal>(&journal)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    restore_locked(place, journal.snapshot, journal.scope, work)
}

/// Makes the workspace what it was at a snapshot. No guest may be running.
/// When this fails before it changed anything, [`is_interrupted`] is false.
pub fn restore(place: &Place, id: u64, scope: Scope, work: &Work<'_>) -> anyhow::Result<()> {
    let _lock = lock();
    restore_locked(place, id, scope, work)
}

fn restore_locked(place: &Place, id: u64, scope: Scope, work: &Work<'_>) -> anyhow::Result<()> {
    let snapshot = store::list(place)?
        .into_iter()
        .find(|snapshot| snapshot.id == id)
        .context("The snapshot no longer exists")?;
    let staging = place.snapshots.join("staging");
    remove_tree(&staging)?;
    fs::create_dir_all(&staging)?;
    let wanted = read_tree(place, id).context("The snapshot is damaged")?;
    let home = HomeMove::needed(place, &snapshot);
    let mut live = scan(place, Extent::Snapshot, work)?;
    if let Some(home) = &home {
        home.list_as_moved(&mut live);
    }
    let plan = Plan::new(place, &snapshot, scope, &wanted, &live, home.as_ref(), work)?;
    let prepared = plan.stage(place, &snapshot, &staging, work);
    if let Err(error) = prepared.and_then(|()| Ok(flush_storage(&staging)?)) {
        let _ = remove_tree(&staging);
        return Err(error);
    }
    // From here on there is no stopping halfway.
    write_atomic(
        &journal_path(place),
        &serde_json::to_vec(&Journal {
            snapshot: id,
            scope,
        })?,
    )?;
    if let Some(home) = &home {
        home.carry_out(place)?;
    }
    plan.apply(place, &staging, work)?;
    recount_links(place, work.threads)?;
    flush_storage(&place.rootfs)?;
    fs::remove_file(journal_path(place))?;
    remove_tree(&staging)
}

/// The desktop account was renamed since the snapshot, and its home folder with
/// it: the documents in there go back to where the account will look for them.
struct HomeMove {
    from: PathBuf,
    to: PathBuf,
}

impl HomeMove {
    fn needed(place: &Place, snapshot: &Snapshot) -> Option<Self> {
        let from = crate::core::desktop_account::active_desktop_home_rel(&place.rootfs);
        let to = snapshot.home.clone();
        (from != to
            && place.rootfs.join(&from).is_dir()
            && fs::symlink_metadata(place.rootfs.join(&to)).is_err())
        .then_some(Self { from, to })
    }

    fn list_as_moved(&self, live: &mut Tree) {
        let mut from = self.from.clone().into_os_string().into_vec();
        from.push(b'/');
        for node in &mut live.nodes {
            if let Some(rest) = node.path.strip_prefix(from.as_slice()) {
                node.path = self
                    .to
                    .join(OsStr::from_bytes(rest))
                    .into_os_string()
                    .into_vec();
            }
        }
        live.nodes.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    }

    /// Where a file listed as moved is until it has been.
    fn current(&self, path: &[u8]) -> Option<PathBuf> {
        let path = Path::new(OsStr::from_bytes(path));
        Some(self.from.join(path.strip_prefix(&self.to).ok()?))
    }

    fn carry_out(&self, place: &Place) -> io::Result<()> {
        // tawcroot's record of who owns the folder is beside it.
        let record = |home: &Path| {
            let name = home.file_name().unwrap_or_default().to_string_lossy();
            place
                .rootfs
                .join(home.with_file_name(format!(".proot-meta-file.{name}.meta")))
        };
        let _ = fs::rename(record(&self.from), record(&self.to));
        fs::rename(place.rootfs.join(&self.from), place.rootfs.join(&self.to))
    }
}

/// What has to change to turn the workspace into the snapshot.
struct Plan<'a> {
    /// Not in the snapshot; what is in a folder comes before it.
    remove: Vec<&'a Node>,
    /// Every folder of the snapshot; a folder comes before what is in it.
    folders: Vec<&'a Node>,
    /// Files to move into place once unpacked, by position in the staging
    /// folder.
    files: Vec<(Destination, &'a Node)>,
    links: Vec<(&'a [u8], Vec<u8>)>,
    pipes: Vec<&'a Node>,
    /// Files with the right contents but another mode or time.
    touch: Vec<(Destination, &'a Node)>,
}

#[derive(Clone)]
enum Destination {
    Path(Vec<u8>),
    /// A hard-linked file in tawcroot's store.
    Object(String),
}

impl Destination {
    fn path(&self, place: &Place) -> PathBuf {
        match self {
            Self::Path(path) => at(&place.rootfs, path),
            Self::Object(token) => place.objects().join(token),
        }
    }
}

impl<'a> Plan<'a> {
    fn new(
        place: &Place,
        snapshot: &Snapshot,
        scope: Scope,
        wanted: &'a Tree,
        live: &'a Tree,
        home: Option<&HomeMove>,
        work: &Work<'_>,
    ) -> anyhow::Result<Self> {
        // An app's folder that became too large since is not in the snapshot of
        // now either: nothing could bring back what was overwritten in there.
        let left_alone = live.left_alone();
        let stays = |node: &Node| {
            is_inside(&node.path, &left_alone)
                || is_proot_link(&node.path) && find(&live.nodes, &node.path).is_some()
        };
        let nodes: Vec<&Node> = wanted
            .nodes
            .iter()
            .filter(|node| scope.includes(&node.path) && !stays(node))
            .collect();
        let mut plan = Self {
            remove: Self::extra(scope, wanted, live),
            folders: Vec::new(),
            files: Vec::new(),
            links: Vec::new(),
            pipes: Vec::new(),
            touch: Vec::new(),
        };
        // Files whose contents have to be compared.
        let mut unsure: Vec<(Destination, &Node, PathBuf)> = Vec::new();
        for &node in &nodes {
            let here = find(&live.nodes, &node.path);
            let destination = || Destination::Path(node.path.clone());
            match (&node.kind, here.map(|here| &here.kind)) {
                (Kind::Folder { .. }, _) => plan.folders.push(node),
                (Kind::File { .. }, Some(here @ Kind::File { .. }))
                    if may_equal(&node.kind, here) =>
                {
                    if !same_stamp(&node.kind, here) {
                        let path = home
                            .and_then(|home| home.current(&node.path))
                            .unwrap_or_else(|| PathBuf::from(OsStr::from_bytes(&node.path)));
                        unsure.push((destination(), node, place.rootfs.join(path)));
                    }
                }
                (Kind::File { .. }, _) => plan.files.push((destination(), node)),
                (Kind::Link { target }, Some(Kind::Link { target: here })) if here == target => {}
                (Kind::Link { target }, _) => plan.links.push((&node.path, target.clone())),
                (Kind::Pipe, Some(Kind::Pipe)) | (Kind::Shared { .. }, _) => {}
                (Kind::Pipe, _) => plan.pipes.push(node),
            }
        }
        let mut fresh = FreshTokens::new(place, snapshot);
        let tokens = Self::choose_tokens(&mut fresh, &nodes, wanted, live);
        for (token, chosen) in &tokens {
            let Some(node) = wanted.shared(token) else {
                continue;
            };
            let destination = Destination::Object(chosen.clone());
            match live.shared(chosen).map(|here| &here.kind) {
                Some(here) if may_equal(&node.kind, here) => {
                    if !same_stamp(&node.kind, here) {
                        let path = place.objects().join(chosen);
                        unsure.push((destination, node, path));
                    }
                }
                _ => plan.files.push((destination, node)),
            }
        }
        let equal = parallel(work.threads, &unsure, |(_, node, path)| {
            work.proceed()?;
            anyhow::Ok(has_contents(path, node))
        });
        // An object of other contents may have names this restore leaves alone,
        // so the names it does put back get an object of their own.
        let mut renamed: HashMap<String, String> = HashMap::new();
        for ((destination, node, _), equal) in unsure.into_iter().zip(equal) {
            if equal? {
                plan.touch.push((destination, node));
                continue;
            }
            let destination = match destination {
                Destination::Object(chosen) => {
                    let token = fresh.next();
                    renamed.insert(chosen, token.clone());
                    Destination::Object(token)
                }
                path @ Destination::Path(_) => path,
            };
            plan.files.push((destination, node));
        }
        for node in nodes {
            let Kind::Shared { token } = &node.kind else {
                continue;
            };
            let Some(chosen) = tokens.get(token.as_str()) else {
                continue;
            };
            let chosen = renamed.get(chosen).unwrap_or(chosen);
            let here = find(&live.nodes, &node.path).map(|here| &here.kind);
            if !matches!(here, Some(Kind::Shared { token: here }) if here == chosen) {
                plan.links
                    .push((&node.path, [TOKEN_PREFIX, chosen.as_bytes()].concat()));
            }
        }
        Ok(plan)
    }

    /// What the workspace has and the snapshot does not, except for folders
    /// that either of them leaves alone.
    fn extra(scope: Scope, wanted: &'a Tree, live: &'a Tree) -> Vec<&'a Node> {
        let left_alone = wanted.left_alone();
        let extra: Vec<&Node> = live
            .nodes
            .iter()
            .filter(|node| {
                scope.includes(&node.path)
                    && find(&wanted.nodes, &node.path).is_none()
                    && !is_inside(&node.path, &left_alone)
                    && !is_proot_link(&node.path)
            })
            .collect();
        // A folder stays while one that is left alone is in it.
        let mut needed: HashSet<&[u8]> = HashSet::new();
        for node in extra.iter().filter(|node| node.is_left_alone()) {
            needed.insert(&node.path);
            for (end, _) in node
                .path
                .iter()
                .enumerate()
                .filter(|(_, byte)| **byte == b'/')
            {
                needed.insert(&node.path[..end]);
            }
        }
        extra
            .into_iter()
            .rev()
            .filter(|node| !needed.contains(node.path.as_slice()))
            .collect()
    }

    /// The object in the store for each hard-linked file of the snapshot: the
    /// one its names lead to now, else a new one. tawcroot names objects after
    /// inodes, so the same name may be another file by now.
    fn choose_tokens(
        fresh: &mut FreshTokens,
        nodes: &[&'a Node],
        wanted: &Tree,
        live: &Tree,
    ) -> HashMap<&'a str, String> {
        let mut chosen: HashMap<&str, String> = HashMap::new();
        let mut claimed: HashSet<&str> = HashSet::new();
        for node in nodes {
            let Kind::Shared { token } = &node.kind else {
                continue;
            };
            let Some(Kind::Shared { token: here }) =
                find(&live.nodes, &node.path).map(|here| &here.kind)
            else {
                continue;
            };
            if chosen.contains_key(token.as_str()) || claimed.contains(here.as_str()) {
                continue;
            }
            let equal = wanted
                .shared(token)
                .zip(live.shared(here))
                .is_some_and(|(wanted, here)| may_equal(&wanted.kind, &here.kind));
            if equal {
                claimed.insert(here);
                chosen.insert(token, here.clone());
            }
        }
        for node in nodes {
            if let Kind::Shared { token } = &node.kind {
                chosen.entry(token).or_insert_with(|| fresh.next());
            }
        }
        chosen
    }

    /// Unpacks every file the plan needs. The workspace does not change.
    fn stage(
        &self,
        place: &Place,
        snapshot: &Snapshot,
        staging: &Path,
        work: &Work<'_>,
    ) -> anyhow::Result<()> {
        let files: Vec<&Node> = self.files.iter().map(|(_, node)| *node).collect();
        ensure_room(
            staging,
            files.iter().map(|node| node.size()).sum::<u64>() + RESERVE,
        )?;
        let open = |file: usize| {
            fs::OpenOptions::new()
                .create(true)
                .append(false)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(staging.join(file.to_string()))
        };
        read_contents(place, snapshot, &files, work, |file, at, content| {
            Ok(open(file)?.write_all_at(content, at)?)
        })?;
        let indexes: Vec<usize> = (0..files.len()).collect();
        parallel(work.threads, &indexes, |index| {
            // Also makes the empty ones.
            let file = open(*index)?;
            anyhow::ensure!(
                file.metadata()?.len() == files[*index].size(),
                "The snapshot is damaged"
            );
            Ok(set_metadata(&file, files[*index])?)
        })
        .into_iter()
        .collect()
    }

    /// Every step does nothing when it was already done.
    fn apply(&self, place: &Place, staging: &Path, work: &Work<'_>) -> anyhow::Result<()> {
        let root = &place.rootfs;
        for node in &self.remove {
            let path = at(root, &node.path);
            let result = changing(&path, || {
                if node.is_folder() {
                    fs::remove_dir(&path)
                } else {
                    fs::remove_file(&path)
                }
            });
            match result {
                // It holds something no snapshot lists, such as a socket.
                Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                other => other.with_context(|| path.display().to_string())?,
            }
        }
        for node in &self.folders {
            let path = at(root, &node.path);
            if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
                clear(&path)?;
                // All of them: a home folder itself is not listed.
                changing(&path, || fs::create_dir_all(&path))
                    .with_context(|| path.display().to_string())?;
            }
        }
        fs::create_dir_all(place.objects())?;
        let staged: Vec<(PathBuf, PathBuf)> = self
            .files
            .iter()
            .enumerate()
            .map(|(index, (destination, _))| {
                (staging.join(index.to_string()), destination.path(place))
            })
            .collect();
        parallel(work.threads, &staged, |(from, to)| {
            move_into_place(from, to)
        })
        .into_iter()
        .collect::<anyhow::Result<()>>()?;
        let temporary = staging.join("link");
        for (path, target) in &self.links {
            symlink(OsStr::from_bytes(target), &temporary)?;
            move_into_place(&temporary, &at(root, path))?;
        }
        for node in &self.pipes {
            make_pipe(&temporary, node.mode)?;
            move_into_place(&temporary, &at(root, &node.path))?;
        }
        for (destination, node) in &self.touch {
            let path = destination.path(place);
            set_metadata(&open_any(&path)?, node).with_context(|| path.display().to_string())?;
        }
        // Last, as every change in a folder changes its time. The innermost
        // first: the mode of an outer one may lock Portal out.
        for node in self.folders.iter().rev() {
            let path = at(root, &node.path);
            let metadata = fs::symlink_metadata(&path)?;
            let same_time = tree::modified(&metadata) == node.mtime || node.is_left_alone();
            if metadata.mode() & 0o7777 != node.mode || !same_time {
                fs::set_permissions(&path, fs::Permissions::from_mode(node.mode | 0o500))?;
                set_metadata(&fs::File::open(&path)?, node)
                    .with_context(|| path.display().to_string())?;
            }
        }
        Ok(())
    }
}

/// Names for new objects in tawcroot's store.
struct FreshTokens {
    objects: PathBuf,
    prefix: u64,
    next: u32,
}

impl FreshTokens {
    fn new(place: &Place, snapshot: &Snapshot) -> Self {
        Self {
            objects: place.objects(),
            prefix: snapshot.id,
            next: 0,
        }
    }

    fn next(&mut self) -> String {
        loop {
            self.next += 1;
            let token = format!("{}-{}", self.prefix, self.next);
            if fs::symlink_metadata(self.objects.join(&token)).is_err() {
                return token;
            }
        }
    }
}

fn may_equal(a: &Kind, b: &Kind) -> bool {
    matches!((a, b), (Kind::File { size: a, .. }, Kind::File { size: b, .. }) if a == b)
}

fn same_stamp(a: &Kind, b: &Kind) -> bool {
    matches!((a, b), (Kind::File { stamp: a, .. }, Kind::File { stamp: b, .. }) if a.same(*b))
}

/// Whether a file has the contents of a snapshot's file.
fn has_contents(path: &Path, node: &Node) -> bool {
    let Kind::File { chunks, .. } = &node.kind else {
        return false;
    };
    let Ok(mut file) = open_any(path) else {
        return false;
    };
    let mut content = Vec::new();
    chunks.iter().all(|chunk| {
        content.clear();
        (&mut file)
            .take(u64::from(chunk.size))
            .read_to_end(&mut content)
            .is_ok()
            && Hash::of(&content) == chunk.hash
    })
}

fn set_metadata(file: &fs::File, node: &Node) -> io::Result<()> {
    set_modified(file, node.mtime)?;
    file.set_permissions(fs::Permissions::from_mode(node.mode))
}

pub(super) fn set_modified(file: &fs::File, mtime: i64) -> io::Result<()> {
    let distance = Duration::from_nanos(mtime.unsigned_abs());
    let time = if mtime < 0 {
        UNIX_EPOCH.checked_sub(distance)
    } else {
        UNIX_EPOCH.checked_add(distance)
    };
    file.set_times(fs::FileTimes::new().set_modified(time.unwrap_or(UNIX_EPOCH)))
}

pub(super) fn make_pipe(path: &Path, mode: u32) -> anyhow::Result<()> {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: a NUL-terminated path.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(fs::set_permissions(path, fs::Permissions::from_mode(mode))?)
}

/// Runs a change to an entry, first allowing Portal to change its folder if
/// that is what stops it. The folder gets its own mode back in the end.
fn changing(path: &Path, change: impl Fn() -> io::Result<()>) -> io::Result<()> {
    match change() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            if let Some(folder) = path.parent() {
                let mode = fs::symlink_metadata(folder)?.mode();
                fs::set_permissions(folder, fs::Permissions::from_mode(mode | 0o700))?;
            }
            change()
        }
        other => other,
    }
}

/// Removes whatever is at `path`.
fn clear(path: &Path) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => remove_tree(path),
        Ok(_) => Ok(changing(path, || fs::remove_file(path))?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn move_into_place(from: &Path, to: &Path) -> anyhow::Result<()> {
    match changing(to, || fs::rename(from, to)) {
        Err(error) if error.kind() == io::ErrorKind::IsADirectory => {
            clear(to)?;
            fs::rename(from, to).with_context(|| to.display().to_string())
        }
        other => other.with_context(|| to.display().to_string()),
    }
}

/// Makes tawcroot's hard link counts match the names there are, and deletes
/// hard-linked files that have none left. No guest may be running.
pub(super) fn recount_links(place: &Place, threads: usize) -> anyhow::Result<()> {
    let objects = place.objects();
    if !objects.is_dir() {
        return Ok(());
    }
    let names: Mutex<HashMap<String, u64>> = Mutex::new(HashMap::new());
    let unread: Mutex<Option<io::Error>> = Mutex::new(None);
    // Folders opened to look inside, and the modes to give back.
    let opened: Mutex<Vec<(PathBuf, u32)>> = Mutex::new(Vec::new());
    let open_up = |folder: &Path| -> io::Result<()> {
        let mode = fs::symlink_metadata(folder)?.mode() & 0o7777;
        if mode & 0o500 != 0o500 {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode | 0o500))?;
            opened
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((folder.to_path_buf(), mode));
        }
        Ok(())
    };
    tree::walk(threads, place.rootfs.clone(), |folder| {
        let mut folders = Vec::new();
        let mut tokens = Vec::new();
        let entries =
            open_up(&folder).and_then(|()| fs::read_dir(&folder)?.collect::<io::Result<Vec<_>>>());
        match entries {
            Ok(entries) => {
                for entry in entries {
                    match entry.file_type() {
                        Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                        Ok(kind) if kind.is_symlink() => {
                            let target = fs::read_link(entry.path()).unwrap_or_default();
                            tokens
                                .extend(token_in(target.as_os_str().as_bytes()).map(str::to_owned));
                        }
                        _ => {}
                    }
                }
            }
            Err(error) => {
                *unread.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            }
        }
        if !tokens.is_empty() {
            let mut names = names.lock().unwrap_or_else(PoisonError::into_inner);
            for token in tokens {
                *names.entry(token).or_default() += 1;
            }
        }
        folders
    });
    for (folder, mode) in opened.into_inner().unwrap_or_else(PoisonError::into_inner) {
        fs::set_permissions(folder, fs::Permissions::from_mode(mode))?;
    }
    // Without having seen every name, a file could be deleted that has one.
    if let Some(error) = unread.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(error).context("counting hard links");
    }
    let names = names.into_inner().unwrap_or_else(PoisonError::into_inner);
    for entry in fs::read_dir(&objects)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let token = name.strip_suffix(".cnt").unwrap_or(&name);
        if token_in(&[TOKEN_PREFIX, token.as_bytes()].concat()).is_some()
            && !names.contains_key(token)
        {
            fs::remove_file(entry.path())?;
        }
    }
    for (token, count) in names {
        if fs::symlink_metadata(objects.join(&token)).is_err() {
            continue;
        }
        // The fixed-width record `linkstore.c` reads.
        let record = format!("{count:010}\n");
        let path = objects.join(format!("{token}.cnt"));
        if fs::read(&path).ok().as_deref() != Some(record.as_bytes()) {
            fs::write(path, record)?;
        }
    }
    // An operation a killed guest left half done is settled by the count.
    match fs::remove_file(place.links.join("intent")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}
