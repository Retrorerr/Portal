//! A backup: a whole workspace in one `.tar.zst` file, documents included.
//!
//! It starts with [`HEADER`], so what it is can be told without reading all of
//! it. Everything else is under [`CONTENT`] as in any other archive: a program
//! that knows nothing of Portal unpacks it, hard links and all.
//!
//! The desktop may stay open during a backup. Files that change meanwhile are
//! added again at the end, and unpacking takes the last one. [`REMOVED`] ends
//! it with what was deleted meanwhile: a database that finds a journal it had
//! already deleted would undo its last changes.

use super::{
    at, ensure_room, flush_storage, open_any,
    restore::{make_pipe, recount_links, set_modified},
    store::is_gone,
    tree::{find, is_below, scan, Extent, Kind, Node, Tree, TOKEN_PREFIX},
    PackagesChanged, Place, Work,
};
use crate::core::{distro::GuestDistro, workspaces::remove_tree};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{symlink, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};

const HEADER: &str = "portal-backup.json";
const CONTENT: &[u8] = b"workspace/";
/// Paths that are in the archive but no longer in the workspace, each followed
/// by a zero byte.
const REMOVED: &str = "portal-removed";
const FORMAT: u32 = 1;
const COMPRESSION: i32 = 3;
/// Free storage that unpacking leaves.
const RESERVE: u64 = 1 << 30;
/// How much is unpacked before looking at the free storage again. What a backup
/// says about its size may be wrong.
const UNCHECKED: u64 = 256 << 20;
/// How often files that keep changing are added again.
const CATCH_UPS: usize = 2;

/// What a backup says about itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Header {
    format: u32,
    /// The workspace's name.
    pub name: String,
    pub distro: GuestDistro,
    /// Seconds since 1970.
    pub created: u64,
    /// Unpacked.
    size: u64,
}

impl Header {
    pub const fn new(name: String, distro: GuestDistro, created: u64) -> Self {
        Self {
            format: FORMAT,
            name,
            distro,
            created,
            size: 0,
        }
    }
}

/// The file is no backup, or not one this Portal can read.
#[derive(Clone, Copy, Debug)]
pub enum Unreadable {
    NotABackup,
    NewerPortal,
    Damaged,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotABackup => "This file is not a Portal backup",
            Self::NewerPortal => "This backup was made by a newer Portal",
            Self::Damaged => "This backup is damaged or incomplete",
        })
    }
}

/// Writes a backup of the workspace to `out`. Its desktop may be running: what
/// changes meanwhile is added again.
pub fn write(
    place: &Place,
    mut header: Header,
    out: impl Write,
    work: &Work<'_>,
) -> anyhow::Result<()> {
    let packages = place.packages();
    let mut tree = scan(place, Extent::Everything, work)?;
    header.size = tree.files().map(Node::size).sum();
    let mut compressed = zstd::Encoder::new(out, COMPRESSION)?;
    compressed.include_checksum(true)?;
    compressed.multithread(work.threads as u32)?;
    let mut archive = tar::Builder::new(compressed);
    let description = serde_json::to_vec_pretty(&header)?;
    let mut entry = entry(tar::EntryType::Regular, 0o644, header.created);
    entry.set_size(description.len() as u64);
    archive.append_data(&mut entry, HEADER, description.as_slice())?;

    let mut written = Tree::default();
    let mut removed: BTreeSet<Vec<u8>> = BTreeSet::new();
    for round in 0..=CATCH_UPS {
        if round > 0 {
            tree = scan(place, Extent::Everything, work)?;
            removed.extend(written.nodes.iter().map(|node| node.path.clone()));
            for node in &tree.nodes {
                removed.remove(&node.path);
            }
        }
        let changed: Vec<&Node> = tree
            .nodes
            .iter()
            .filter(|node| !is_unchanged(node, &tree, &written))
            .collect();
        let total: u64 = changed.iter().map(|node| content_size(node, &tree)).sum();
        let mut done = 0;
        // The first name of each hard-linked file; the others link to it.
        let mut first: HashMap<&str, &[u8]> = HashMap::new();
        for node in changed {
            work.proceed()?;
            append(&mut archive, place, node, &tree, &mut first)
                .with_context(|| String::from_utf8_lossy(&node.path).into_owned())?;
            done += content_size(node, &tree);
            if round == 0 {
                (work.progress)(done as f32 / total.max(1) as f32);
            }
        }
        written = std::mem::take(&mut tree);
    }
    anyhow::ensure!(packages == place.packages(), PackagesChanged);
    if !removed.is_empty() {
        let list: Vec<u8> = removed
            .iter()
            .flat_map(|path| [CONTENT, path, b"\0"].concat())
            .collect();
        let mut entry = self::entry(tar::EntryType::Regular, 0o644, header.created);
        entry.set_size(list.len() as u64);
        archive.append_data(&mut entry, REMOVED, list.as_slice())?;
    }
    archive.into_inner()?.finish()?.flush()?;
    Ok(())
}

/// Whether the archive has the current `node` already.
fn is_unchanged(node: &Node, tree: &Tree, written: &Tree) -> bool {
    let same = |now: &Node, then: &Node| match (&now.kind, &then.kind) {
        (Kind::File { stamp: now, .. }, Kind::File { stamp: then, .. }) => now.same(*then),
        (Kind::Link { target: now }, Kind::Link { target: then }) => now == then,
        (Kind::Folder { .. }, Kind::Folder { .. }) | (Kind::Pipe, Kind::Pipe) => true,
        _ => false,
    };
    let Some(then) = find(&written.nodes, &node.path) else {
        return false;
    };
    match (&node.kind, &then.kind) {
        (Kind::Shared { token }, Kind::Shared { token: known }) => {
            token == known
                && tree
                    .shared(token)
                    .zip(written.shared(token))
                    .is_some_and(|(now, then)| same(now, then))
        }
        _ => same(node, then),
    }
}

fn content_size(node: &Node, tree: &Tree) -> u64 {
    match &node.kind {
        Kind::Shared { token } => tree.shared(token).map_or(0, Node::size),
        _ => node.size(),
    }
}

fn entry(kind: tar::EntryType, mode: u32, mtime: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_mtime(mtime);
    header.set_size(0);
    header
}

fn append<'a>(
    archive: &mut tar::Builder<impl Write>,
    place: &Place,
    node: &'a Node,
    tree: &'a Tree,
    first: &mut HashMap<&'a str, &'a [u8]>,
) -> anyhow::Result<()> {
    let name = |path: &[u8]| [CONTENT, path].concat();
    let path = name(&node.path);
    let path = OsStr::from_bytes(&path);
    let header = |kind, node: &Node| {
        let seconds = u64::try_from(node.mtime / 1_000_000_000).unwrap_or(0);
        entry(kind, node.mode, seconds)
    };
    let mut append_file = |file: &Path, node: &Node| -> anyhow::Result<bool> {
        // It may have gone, or become something else, after it was listed.
        let file = match open_any(file) {
            Ok(file) => file,
            Err(error) if is_gone(&error) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Ok(false);
        }
        let size = metadata.len();
        let mut header = header(tar::EntryType::Regular, node);
        header.set_size(size);
        // The archive has to get the length it was promised, whatever happens
        // to the file; it changed then, and is added again later.
        let content = file.chain(io::repeat(0)).take(size);
        archive.append_data(&mut header, path, content)?;
        Ok(true)
    };
    match &node.kind {
        Kind::File { .. } => {
            append_file(&at(&place.rootfs, &node.path), node)?;
        }
        Kind::Shared { token } => {
            if let Some(target) = first.get(token.as_str()) {
                let target = name(target);
                archive.append_link(
                    &mut header(tar::EntryType::Link, node),
                    path,
                    OsStr::from_bytes(&target),
                )?;
            } else if let Some(shared) = tree.shared(token) {
                if append_file(&place.objects().join(token), shared)? {
                    first.insert(token, &node.path);
                }
            }
        }
        Kind::Link { target } => archive.append_link(
            &mut header(tar::EntryType::Symlink, node),
            path,
            OsStr::from_bytes(target),
        )?,
        Kind::Folder { .. } => {
            archive.append_data(
                &mut header(tar::EntryType::Directory, node),
                path,
                io::empty(),
            )?;
        }
        Kind::Pipe => {
            archive.append_data(&mut header(tar::EntryType::Fifo, node), path, io::empty())?;
        }
    }
    Ok(())
}

/// Counts what was read, to know how far along it is.
struct Counting<'a, R> {
    inner: R,
    read: u64,
    size: Option<u64>,
    work: &'a Work<'a>,
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.read += count as u64;
        if let Some(size) = self.size {
            (self.work.progress)((self.read as f64 / size.max(1) as f64).min(1.0) as f32);
        }
        Ok(count)
    }
}

/// Unpacks a backup of `size` bytes, if known, into a workspace directory
/// without a system, unless `accept` says no. What an error leaves there is of
/// no use.
pub fn read(
    backup: impl Read,
    size: Option<u64>,
    place: &Place,
    work: &Work<'_>,
    accept: impl Fn(&Header) -> anyhow::Result<()>,
) -> anyhow::Result<Header> {
    let counting = Counting {
        inner: backup,
        read: 0,
        size,
        work,
    };
    let mut archive = tar::Archive::new(zstd::Decoder::new(counting)?);
    let mut header = None;
    let mut unpacking = Unpacking::new(place)?;
    for entry in archive.entries()? {
        work.proceed()?;
        let mut entry = entry.map_err(|error| unreadable(error, header.is_some()))?;
        if header.is_none() {
            let found = read_header(&mut entry)?;
            accept(&found)?;
            ensure_room(
                place.rootfs.parent().unwrap_or(&place.rootfs),
                found.size + RESERVE,
            )?;
            header = Some(found);
            continue;
        }
        if entry.path_bytes().as_ref() == REMOVED.as_bytes() {
            unpacking.remove_listed(&mut entry)?;
        } else {
            unpacking.add(&mut entry)?;
        }
    }
    let header = header.context(Unreadable::NotABackup)?;
    // The archive ends before the file does. Only the end of the file proves
    // that nothing is missing or altered.
    io::copy(&mut archive.into_inner(), &mut io::sink())
        .map_err(|error| unreadable(error, true))?;
    unpacking.finish(work)?;
    Ok(header)
}

/// Says what is wrong with a file that can't be read as an archive, unless
/// reading itself failed.
fn unreadable(error: io::Error, is_backup: bool) -> anyhow::Error {
    if error.raw_os_error().is_some() {
        return error.into();
    }
    let what = if is_backup {
        Unreadable::Damaged
    } else {
        Unreadable::NotABackup
    };
    anyhow::Error::from(error).context(what)
}

fn read_header(entry: &mut tar::Entry<'_, impl Read>) -> anyhow::Result<Header> {
    const MOST: u64 = 64 << 10;
    anyhow::ensure!(
        entry.path_bytes().as_ref() == HEADER.as_bytes(),
        Unreadable::NotABackup
    );
    let mut text = Vec::new();
    entry.take(MOST).read_to_end(&mut text)?;
    let value: serde_json::Value = serde_json::from_slice(&text).context(Unreadable::NotABackup)?;
    anyhow::ensure!(
        value["format"].as_u64() <= Some(u64::from(FORMAT)),
        Unreadable::NewerPortal
    );
    serde_json::from_value(value).context(Unreadable::NewerPortal)
}

struct Unpacking<'a> {
    place: &'a Place,
    /// Folders this made, with the mode and time they get in the end. Nothing
    /// is written anywhere else, whatever a backup asks for.
    folders: HashMap<Vec<u8>, (u32, i64)>,
    /// Paths that are names of hard-linked files.
    shared: HashMap<Vec<u8>, String>,
    tokens: u64,
    /// Written since the last look at the free storage.
    unchecked: u64,
}

impl<'a> Unpacking<'a> {
    fn new(place: &'a Place) -> anyhow::Result<Self> {
        fs::create_dir_all(place.rootfs.parent().unwrap_or(&place.rootfs))?;
        fs::create_dir(&place.rootfs)?;
        fs::create_dir_all(place.objects())?;
        Ok(Self {
            place,
            folders: HashMap::from([(Vec::new(), (0o755, 0))]),
            shared: HashMap::new(),
            tokens: 0,
            unchecked: 0,
        })
    }

    /// A path of the archive as one inside the guest.
    fn inside(path: &[u8]) -> anyhow::Result<Vec<u8>> {
        let path = path.strip_prefix(CONTENT).context(Unreadable::Damaged)?;
        let path = path.strip_suffix(b"/").unwrap_or(path);
        let plain = path
            .split(|byte| *byte == b'/')
            .all(|name| !matches!(name, b"" | b"." | b".."));
        anyhow::ensure!(plain, Unreadable::Damaged);
        Ok(path.to_vec())
    }

    /// Whether the folder of `path` is one this made. Otherwise the way there
    /// may lead through a link to anywhere.
    fn is_reachable(&self, path: &[u8]) -> bool {
        let end = path.iter().rposition(|byte| *byte == b'/').unwrap_or(0);
        self.folders.contains_key(&path[..end])
    }

    /// Leaves room on the device for `size` more bytes, whatever the backup said.
    fn make_sure_of_room(&mut self, size: u64) -> anyhow::Result<()> {
        // Something small takes up storage, too.
        self.unchecked += size + 4096;
        if self.unchecked > UNCHECKED {
            self.unchecked = 0;
            ensure_room(&self.place.rootfs, size + RESERVE)?;
        }
        Ok(())
    }

    /// Deletes what an earlier entry put at `path`.
    fn clear(&mut self, path: &[u8]) -> anyhow::Result<()> {
        let file = at(&self.place.rootfs, path);
        if self.folders.remove(path).is_some() {
            self.folders.retain(|other, _| !is_below(other, path));
            self.shared.retain(|other, _| !is_below(other, path));
            return remove_tree(&file);
        }
        self.shared.remove(path);
        match fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn remove_listed(&mut self, entry: &mut impl Read) -> anyhow::Result<()> {
        const MOST: u64 = 64 << 20;
        let mut list = Vec::new();
        entry
            .take(MOST)
            .read_to_end(&mut list)
            .map_err(|error| unreadable(error, true))?;
        for path in list
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            let path = Self::inside(path)?;
            if self.is_reachable(&path) {
                self.clear(&path)?;
            }
        }
        Ok(())
    }

    fn add(&mut self, entry: &mut tar::Entry<'_, impl Read>) -> anyhow::Result<()> {
        let kind = entry.header().entry_type();
        let path = Self::inside(&entry.path_bytes())?;
        anyhow::ensure!(self.is_reachable(&path), Unreadable::Damaged);
        self.make_sure_of_room(if kind.is_file() { entry.size() } else { 0 })?;
        let mode = entry.header().mode()? & 0o7777;
        let mtime = i64::try_from(entry.header().mtime()?)?.saturating_mul(1_000_000_000);
        let file = at(&self.place.rootfs, &path);
        // An entry replaces an earlier one of the same name.
        if kind.is_dir() {
            if !self.folders.contains_key(&path) {
                self.clear(&path)?;
                fs::create_dir(&file)?;
            }
            self.folders.insert(path, (mode, mtime));
            return Ok(());
        }
        self.clear(&path)?;
        let target = entry.link_name_bytes().map(std::borrow::Cow::into_owned);
        if kind.is_symlink() {
            let target = target.context(Unreadable::Damaged)?;
            symlink(OsStr::from_bytes(&target), &file)?;
        } else if kind.is_hard_link() {
            let target = Self::inside(&target.context(Unreadable::Damaged)?)?;
            let token = self.share(&target)?;
            symlink(link_to(&token), &file)?;
            self.shared.insert(path, token);
        } else if kind.is_fifo() {
            make_pipe(&file, mode)?;
        } else if kind.is_file() {
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)?;
            let size = entry.size();
            let copied = io::copy(entry, &mut out).map_err(|error| unreadable(error, true))?;
            anyhow::ensure!(copied == size, Unreadable::Damaged);
            set_modified(&out, mtime)?;
            out.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    /// Makes the file at `path` one with several names, as tawcroot keeps
    /// them.
    fn share(&mut self, path: &[u8]) -> anyhow::Result<String> {
        if let Some(token) = self.shared.get(path) {
            return Ok(token.clone());
        }
        let file = at(&self.place.rootfs, path);
        let is_file = self.is_reachable(path)
            && fs::symlink_metadata(&file).is_ok_and(|metadata| metadata.is_file());
        anyhow::ensure!(is_file, Unreadable::Damaged);
        self.tokens += 1;
        let token = self.tokens.to_string();
        fs::rename(&file, self.place.objects().join(&token))?;
        symlink(link_to(&token), &file)?;
        self.shared.insert(path.to_vec(), token.clone());
        Ok(token)
    }

    fn finish(self, work: &Work<'_>) -> anyhow::Result<()> {
        recount_links(self.place, work.threads)?;
        let mut folders: Vec<_> = self.folders.into_iter().collect();
        // The innermost first: the mode of an outer one may lock Portal out.
        folders.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        for (path, (mode, mtime)) in folders {
            let folder = fs::File::open(at(&self.place.rootfs, &path))?;
            set_modified(&folder, mtime)?;
            folder.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(flush_storage(&self.place.rootfs)?)
    }
}

fn link_to(token: &str) -> std::ffi::OsString {
    OsStr::from_bytes(&[TOKEN_PREFIX, token.as_bytes()].concat()).to_owned()
}
