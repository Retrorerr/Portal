//! Taking snapshots, listing them and deleting them. What is kept where is in
//! [the module's description](super).

use super::{
    at, ensure_room, flush_storage, open_any, parallel,
    tree::{self, find, Chunk, Extent, Hash, Kind, Node, Stamp, Tree},
    PackagesChanged, Place, Work,
};
use crate::core::{provisioning::write_atomic, workspaces::remove_tree};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
};

/// Portal reads snapshots of this format only.
const FORMAT: u32 = 1;
/// Contents are stored in pieces of at most this size.
const CHUNK_SIZE: usize = 4 << 20;
/// Pieces are packed together up to this size.
const PACK_SIZE: usize = 8 << 20;
const COMPRESSION: i32 = 3;
/// With this much to store, an older snapshot may have some of it: an update
/// that was undone and is now installed again.
const MUCH: u64 = 2 * PACK_SIZE as u64;
/// Files this small could make a batch of a million.
const BATCH_FILES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// The desktop started and kept running.
    Working,
    /// Portal was about to change the system.
    BeforeUpdate,
    /// Portal was about to go back to another snapshot.
    BeforeRestore,
    /// The user asked for it.
    Manual,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    format: u32,
    /// Later snapshots have greater ones.
    pub id: u64,
    /// Seconds since 1970.
    pub created: u64,
    pub reason: Reason,
    /// Equal for snapshots with the same programs and configuration.
    pub system: Hash,
    /// The desktop is known to have run with that system.
    pub works: bool,
    /// The desktop account's home folder, such as `home/desktop`. The account
    /// can be renamed, and its documents have to follow.
    pub home: PathBuf,
    packs: Vec<Pack>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pack {
    name: String,
    /// Unpacked.
    size: u32,
}

#[derive(Clone, Copy)]
pub struct Request {
    pub reason: Reason,
    /// Take none if no program changed since a snapshot this recent (seconds
    /// since 1970).
    pub unless_since: Option<u64>,
    /// Free storage to leave.
    pub reserve: u64,
}

/// One thing at a time happens to snapshots.
pub(super) fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn info_path(place: &Place, id: u64) -> PathBuf {
    place.snapshots.join(format!("{id}.json"))
}

fn tree_path(place: &Place, id: u64) -> PathBuf {
    place.snapshots.join("trees").join(id.to_string())
}

fn packs_dir(place: &Place) -> PathBuf {
    place.snapshots.join("packs")
}

/// The ids of all snapshots there are, whether this Portal can read them or
/// not.
fn ids(place: &Place) -> io::Result<Vec<u64>> {
    let entries = match fs::read_dir(&place.snapshots) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        ids.extend(
            name.to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|id| id.parse::<u64>().ok()),
        );
    }
    ids.sort_unstable();
    Ok(ids)
}

fn read_info(place: &Place, id: u64) -> anyhow::Result<Snapshot> {
    let snapshot: Snapshot = serde_json::from_slice(&fs::read(info_path(place, id))?)?;
    anyhow::ensure!(
        snapshot.format == FORMAT && snapshot.id == id,
        "Snapshot {id} is of another format"
    );
    Ok(snapshot)
}

/// All snapshots, oldest first.
pub fn list(place: &Place) -> anyhow::Result<Vec<Snapshot>> {
    Ok(ids(place)?
        .into_iter()
        .filter_map(|id| {
            read_info(place, id)
                .inspect_err(|error| log::warn!("Skipping snapshot {id}: {error:#}"))
                .ok()
        })
        .collect())
}

/// Storage all snapshots of a workspace use.
pub fn storage_used(place: &Place) -> u64 {
    ["packs", "trees"]
        .iter()
        .filter_map(|dir| fs::read_dir(place.snapshots.join(dir)).ok())
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.metadata().ok()?.len()))
        .sum()
}

pub(super) fn read_tree(place: &Place, id: u64) -> anyhow::Result<Tree> {
    let file = fs::File::open(tree_path(place, id))?;
    let mut unpacked = Vec::new();
    zstd::Decoder::new(file)?.read_to_end(&mut unpacked)?;
    Ok(serde_json::from_slice(&unpacked)?)
}

/// Deletes snapshots, and the contents only they had.
pub fn delete(place: &Place, ids: &[u64]) -> anyhow::Result<()> {
    let _lock = lock();
    anyhow::ensure!(
        !super::restore::is_interrupted(place),
        "A restore has to finish first"
    );
    for id in ids {
        match fs::remove_file(info_path(place, *id)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    sweep(place)
}

/// Deletes files that belong to no snapshot: of deleted ones, and of ones
/// Portal was killed while taking.
fn sweep(place: &Place) -> anyhow::Result<()> {
    if !super::restore::is_interrupted(place) {
        remove_tree(&place.snapshots.join("staging"))?;
    }
    let mut used: HashSet<PathBuf> = HashSet::new();
    for id in ids(place)? {
        // What an unreadable one uses is unknown, so everything stays.
        let Ok(snapshot) = read_info(place, id) else {
            return Ok(());
        };
        used.insert(tree_path(place, id));
        used.extend(
            snapshot
                .packs
                .iter()
                .map(|pack| packs_dir(place).join(&pack.name)),
        );
    }
    for dir in ["packs", "trees"] {
        let Ok(entries) = fs::read_dir(place.snapshots.join(dir)) else {
            continue;
        };
        for entry in entries {
            let path = entry?.path();
            if !used.contains(&path) {
                fs::remove_file(path)?;
            }
        }
    }
    Ok(())
}

/// The snapshot a new one builds on: what it has need not be stored again.
#[derive(Default)]
struct Base {
    tree: Tree,
    packs: Vec<Pack>,
}

impl Base {
    fn load(place: &Place, snapshots: &[Snapshot]) -> Self {
        let Some(newest) = snapshots.last() else {
            return Self::default();
        };
        match read_tree(place, newest.id) {
            Ok(tree) => Self {
                tree,
                packs: newest.packs.clone(),
            },
            Err(error) => {
                log::warn!(
                    "Starting snapshots over: {} is damaged: {error:#}",
                    newest.id
                );
                Self::default()
            }
        }
    }

    /// The chunks of an unchanged file.
    fn unchanged(nodes: &[Node], node: &Node) -> Option<Vec<Chunk>> {
        let Kind::File { size, stamp, .. } = &node.kind else {
            return None;
        };
        match &find(nodes, &node.path)?.kind {
            Kind::File {
                size: known_size,
                stamp: known,
                chunks,
            } if known.same(*stamp) && known_size == size => Some(chunks.clone()),
            _ => None,
        }
    }

    /// Packs so little of which `tree` uses that the rest is better stored
    /// anew, or snapshots would keep more and more that is long gone.
    fn outdated(&self, tree: &Tree) -> HashSet<u32> {
        let mut used = vec![0u64; self.packs.len()];
        for chunk in tree.chunks() {
            if let Some(used) = used.get_mut(chunk.pack as usize) {
                *used += u64::from(chunk.size);
            }
        }
        (0..)
            .zip(self.packs.iter().zip(used))
            .filter(|(_, (pack, used))| used * 2 < u64::from(pack.size))
            .map(|(index, _)| index)
            .collect()
    }

    fn chunks_by_hash(&self) -> HashMap<Hash, Chunk> {
        self.tree
            .chunks()
            .map(|chunk| (chunk.hash, *chunk))
            .collect()
    }
}

/// Stores contents one thread read.
struct Packer<'a> {
    place: &'a Place,
    id: u64,
    known: &'a HashMap<Hash, Chunk>,
    /// Packs of the base, which come before the new ones.
    base_packs: u32,
    buffer: Vec<u8>,
    packs: Vec<Pack>,
}

impl Packer<'_> {
    fn add(&mut self, piece: &[u8]) -> anyhow::Result<Chunk> {
        let hash = Hash::of(piece);
        if let Some(chunk) = self.known.get(&hash) {
            return Ok(*chunk);
        }
        if self.buffer.len() + piece.len() > PACK_SIZE {
            self.flush()?;
        }
        let chunk = Chunk {
            hash,
            size: piece.len() as u32,
            pack: self.base_packs + self.packs.len() as u32,
            offset: self.buffer.len() as u32,
        };
        self.buffer.extend_from_slice(piece);
        Ok(chunk)
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if self.buffer.is_empty() {
            return Ok(());
        }
        let name = format!("{}-{}", self.id, NEXT.fetch_add(1, Ordering::Relaxed));
        write_compressed(&packs_dir(self.place).join(&name), |out| {
            Ok(out.write_all(&self.buffer)?)
        })?;
        self.packs.push(Pack {
            name,
            size: self.buffer.len() as u32,
        });
        self.buffer.clear();
        Ok(())
    }

    /// Stores what is in `file`. None when it is gone.
    fn store(&mut self, path: &Path, node: &Node, now: i64) -> anyhow::Result<Option<Node>> {
        const TRIES: usize = 3;
        let mut piece = Vec::with_capacity(CHUNK_SIZE.min(node.size() as usize + 1));
        for attempt in 1.. {
            let mut file = match open_any(path) {
                Ok(file) => file,
                Err(error) if is_gone(&error) => return Ok(None),
                Err(error) => return Err(error).context(path.display().to_string()),
            };
            let before = file.metadata()?;
            if !before.is_file() {
                return Ok(None);
            }
            let mut stored = Vec::new();
            let mut length = 0;
            loop {
                piece.clear();
                (&mut file)
                    .take(CHUNK_SIZE as u64)
                    .read_to_end(&mut piece)?;
                if piece.is_empty() {
                    break;
                }
                length += piece.len() as u64;
                stored.push(self.add(&piece)?);
            }
            let after = file.metadata()?;
            let Some(mut read) = tree::describe(path, node.path.clone(), &after, now)? else {
                return Ok(None);
            };
            let steady = length == after.len() && tree::same_moment(&before, &after);
            if !steady && attempt < TRIES {
                continue;
            }
            if let Kind::File {
                size,
                stamp,
                chunks,
            } = &mut read.kind
            {
                *size = length;
                *chunks = stored;
                if !steady {
                    *stamp = Stamp::default();
                }
            }
            return Ok(Some(read));
        }
        unreachable!("the last try returns")
    }
}

pub(super) fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || matches!(
            error.raw_os_error(),
            Some(libc::ELOOP | libc::ENXIO | libc::ENOTDIR)
        )
}

fn write_compressed(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut out = zstd::Encoder::new(fs::File::create(path)?, COMPRESSION)?;
    out.include_checksum(true)?;
    write(&mut out)?;
    out.finish()?;
    Ok(())
}

/// Which file of a tree: in its nodes, or among the hard-linked ones.
#[derive(Clone, Copy)]
enum Slot {
    Node(usize),
    Shared(usize),
}

struct Capture<'a> {
    place: &'a Place,
    id: u64,
    started: i64,
    tree: Tree,
    base: Base,
    known: HashMap<Hash, Chunk>,
    new_packs: Vec<Pack>,
    /// Files that vanished before they were read.
    gone: Vec<Slot>,
}

impl Capture<'_> {
    fn node(&self, slot: Slot) -> &Node {
        match slot {
            Slot::Node(index) => &self.tree.nodes[index],
            Slot::Shared(index) => &self.tree.shared[index],
        }
    }

    /// Knows what older snapshots than the base have, too.
    fn know_all(&mut self, snapshots: &[Snapshot]) {
        let mut numbers: HashMap<String, u32> = (0..)
            .zip(&self.base.packs)
            .map(|(number, pack)| (pack.name.clone(), number))
            .collect();
        for snapshot in snapshots.iter().rev().skip(1) {
            let Ok(tree) = read_tree(self.place, snapshot.id) else {
                continue;
            };
            let numbers: Vec<u32> = snapshot
                .packs
                .iter()
                .map(|pack| {
                    *numbers.entry(pack.name.clone()).or_insert_with(|| {
                        self.base.packs.push(pack.clone());
                        self.base.packs.len() as u32 - 1
                    })
                })
                .collect();
            for chunk in tree.chunks() {
                let Some(pack) = numbers.get(chunk.pack as usize) else {
                    continue;
                };
                self.known.entry(chunk.hash).or_insert(Chunk {
                    pack: *pack,
                    ..*chunk
                });
            }
        }
    }

    /// Reads and stores these files.
    fn store(
        &mut self,
        slots: &[Slot],
        work: &Work<'_>,
        done: &AtomicU64,
        total: u64,
    ) -> anyhow::Result<()> {
        let mut batches: Vec<Vec<Slot>> = Vec::new();
        let mut size = 0;
        for slot in slots {
            let node = self.node(*slot).size();
            match batches.last_mut() {
                Some(batch) if size + node <= PACK_SIZE as u64 && batch.len() < BATCH_FILES => {
                    batch.push(*slot);
                    size += node;
                }
                _ => {
                    batches.push(vec![*slot]);
                    size = node;
                }
            }
        }
        let base_packs = self.base.packs.len() as u32;
        let results = parallel(work.threads, &batches, |batch| {
            let mut packer = Packer {
                place: self.place,
                id: self.id,
                known: &self.known,
                base_packs,
                buffer: Vec::new(),
                packs: Vec::new(),
            };
            let mut read = Vec::with_capacity(batch.len());
            for slot in batch {
                work.proceed()?;
                let node = self.node(*slot);
                let path = match slot {
                    Slot::Node(_) => at(&self.place.rootfs, &node.path),
                    Slot::Shared(_) => at(&self.place.objects(), &node.path),
                };
                read.push((*slot, packer.store(&path, node, self.started)?));
                let done = done.fetch_add(node.size(), Ordering::Relaxed) + node.size();
                (work.progress)((done as f32 / total.max(1) as f32).min(1.0));
            }
            packer.flush()?;
            anyhow::Ok((read, packer.packs))
        });
        for result in results {
            let (read, packs) = result?;
            let earlier = self.new_packs.len() as u32;
            self.new_packs.extend(packs);
            for (slot, node) in read {
                let Some(mut node) = node else {
                    self.gone.push(slot);
                    continue;
                };
                if let Kind::File { chunks, .. } = &mut node.kind {
                    for chunk in chunks.iter_mut().filter(|chunk| chunk.pack >= base_packs) {
                        chunk.pack += earlier;
                    }
                }
                match slot {
                    Slot::Node(index) => self.tree.nodes[index] = node,
                    Slot::Shared(index) => self.tree.shared[index] = node,
                }
            }
        }
        Ok(())
    }

    /// Fills in the chunks of files that did not change.
    fn match_base(&mut self) {
        let fill = |nodes: &mut [Node], known: &[Node]| {
            for node in nodes {
                let found = Base::unchanged(known, node);
                if let (Kind::File { chunks, .. }, Some(found)) = (&mut node.kind, found) {
                    *chunks = found;
                }
            }
        };
        fill(&mut self.tree.nodes, &self.base.tree.nodes);
        fill(&mut self.tree.shared, &self.base.tree.shared);
    }

    /// The files to which `test` applies.
    fn files(&self, test: impl Fn(u64, &[Chunk]) -> bool) -> Vec<Slot> {
        let pick = |(node, slot): (&Node, Slot)| match &node.kind {
            Kind::File { size, chunks, .. } if test(*size, chunks) => Some(slot),
            _ => None,
        };
        let nodes = self.tree.nodes.iter().zip((0..).map(Slot::Node));
        let shared = self.tree.shared.iter().zip((0..).map(Slot::Shared));
        nodes.chain(shared).filter_map(pick).collect()
    }

    fn size(&self, slots: &[Slot]) -> u64 {
        slots.iter().map(|slot| self.node(*slot).size()).sum()
    }

    /// Drops files that vanished, and numbers only the packs in use.
    fn finish(&mut self) -> Vec<Pack> {
        for slot in &self.gone {
            // An impossible name marks it; nothing refers to it by position.
            match slot {
                Slot::Node(index) => self.tree.nodes[*index].path.clear(),
                Slot::Shared(index) => self.tree.shared[*index].path.clear(),
            }
        }
        self.tree.nodes.retain(|node| !node.path.is_empty());
        self.tree.shared.retain(|node| !node.path.is_empty());
        let known: HashSet<String> = self
            .tree
            .shared
            .iter()
            .map(|node| String::from_utf8_lossy(&node.path).into_owned())
            .collect();
        // A name whose file is gone leads nowhere.
        self.tree.nodes.retain(|node| match &node.kind {
            Kind::Shared { token } => known.contains(token),
            _ => true,
        });
        let mut packs = Vec::new();
        let mut numbers: HashMap<u32, u32> = HashMap::new();
        let old = &self.base.packs;
        for node in self.tree.nodes.iter_mut().chain(&mut self.tree.shared) {
            let Kind::File { chunks, .. } = &mut node.kind else {
                continue;
            };
            for chunk in chunks {
                chunk.pack = *numbers.entry(chunk.pack).or_insert_with(|| {
                    let index = chunk.pack as usize;
                    packs.push(
                        old.get(index)
                            .unwrap_or_else(|| &self.new_packs[index - old.len()])
                            .clone(),
                    );
                    packs.len() as u32 - 1
                });
            }
        }
        packs
    }
}

/// Takes a snapshot. None when [`Request::unless_since`] says there is no need
/// for one.
pub fn take(place: &Place, request: Request, work: &Work<'_>) -> anyhow::Result<Option<Snapshot>> {
    let _lock = lock();
    let taken = take_locked(place, request, work);
    if taken.is_err() {
        // What it had stored so far. The next one does this if it fails.
        let _ = sweep(place);
    }
    taken
}

pub(super) fn take_locked(
    place: &Place,
    request: Request,
    work: &Work<'_>,
) -> anyhow::Result<Option<Snapshot>> {
    fs::create_dir_all(packs_dir(place))?;
    fs::create_dir_all(place.snapshots.join("trees"))?;
    sweep(place)?;
    let earlier = list(place)?;
    let packages = place.packages();
    let started = tree::now_ns();
    let now = started as u64 / 1_000_000_000;
    let mut capture = Capture {
        place,
        id: earlier
            .last()
            .map_or(0, |snapshot| snapshot.id + 1)
            .max(started as u64 / 1_000_000),
        started,
        tree: tree::scan(place, Extent::Snapshot, work)?,
        base: Base::load(place, &earlier),
        known: HashMap::new(),
        new_packs: Vec::new(),
        gone: Vec::new(),
    };
    capture.match_base();
    capture.known = capture.base.chunks_by_hash();
    let (programs, others): (Vec<Slot>, Vec<Slot>) = capture
        .files(|size, chunks| size > 0 && chunks.is_empty())
        .into_iter()
        .partition(|slot| match slot {
            Slot::Node(index) => tree::is_program(&capture.tree.nodes[*index].path),
            Slot::Shared(_) => true,
        });
    let total = capture.size(&programs) + capture.size(&others);
    if total > MUCH {
        capture.know_all(&earlier);
    }
    // Programs and settings shrink to well under half.
    ensure_room(&place.snapshots, total / 2 + request.reserve)?;
    let done = AtomicU64::new(0);
    // Programs first: they decide whether this is worth finishing.
    capture.store(&programs, work, &done, total)?;
    let system = capture.tree.fingerprint();
    let is_known = |snapshot: &Snapshot| {
        snapshot.system == system && Some(snapshot.created) >= request.unless_since
    };
    if let Some(known) = earlier.iter().rfind(|snapshot| is_known(snapshot)) {
        if request.unless_since.is_some() {
            if request.reason == Reason::Working && !known.works {
                write_info(
                    place,
                    &Snapshot {
                        works: true,
                        ..known.clone()
                    },
                )?;
            }
            sweep(place)?;
            return Ok(None);
        }
    }
    capture.store(&others, work, &done, total)?;
    let outdated = capture.base.outdated(&capture.tree);
    let is_outdated = |chunk: &Chunk| outdated.contains(&chunk.pack);
    capture.known.retain(|_, chunk| !is_outdated(chunk));
    let to_move = capture.files(|_, chunks| chunks.iter().any(is_outdated));
    ensure_room(
        &place.snapshots,
        capture.size(&to_move) / 2 + request.reserve,
    )?;
    capture.store(&to_move, work, &done, total)?;
    // Before an update or a restore the guest is stopped, and the state is
    // worth keeping whatever it is.
    let may_run = matches!(request.reason, Reason::Working | Reason::Manual);
    anyhow::ensure!(!may_run || packages == place.packages(), PackagesChanged);
    let packs = capture.finish();
    let system = capture.tree.fingerprint();
    let snapshot = Snapshot {
        format: FORMAT,
        id: capture.id,
        created: now,
        reason: request.reason,
        system,
        works: request.reason == Reason::Working
            || earlier
                .iter()
                .any(|snapshot| snapshot.works && snapshot.system == system),
        home: crate::core::desktop_account::active_desktop_home_rel(&place.rootfs),
        packs,
    };
    write_compressed(&tree_path(place, snapshot.id), |out| {
        Ok(serde_json::to_writer(out, &capture.tree)?)
    })?;
    work.proceed()?;
    flush_storage(&place.snapshots)?;
    write_info(place, &snapshot)?;
    Ok(Some(snapshot))
}

fn write_info(place: &Place, snapshot: &Snapshot) -> anyhow::Result<()> {
    write_atomic(
        &info_path(place, snapshot.id),
        &serde_json::to_vec(snapshot)?,
    )
}

/// Hands every needed piece of `files` to `write`, unpacking each pack once.
/// A piece is checked before it is handed on.
pub(super) fn read_contents(
    place: &Place,
    snapshot: &Snapshot,
    files: &[&Node],
    work: &Work<'_>,
    write: impl Fn(usize, u64, &[u8]) -> anyhow::Result<()> + Sync,
) -> anyhow::Result<()> {
    struct Piece {
        file: usize,
        at: u64,
        chunk: Chunk,
    }
    let mut by_pack: HashMap<u32, Vec<Piece>> = HashMap::new();
    for (file, node) in files.iter().enumerate() {
        let Kind::File { chunks, .. } = &node.kind else {
            continue;
        };
        let mut at = 0;
        for chunk in chunks {
            by_pack.entry(chunk.pack).or_default().push(Piece {
                file,
                at,
                chunk: *chunk,
            });
            at += u64::from(chunk.size);
        }
    }
    let packs: Vec<(u32, Vec<Piece>)> = by_pack.into_iter().collect();
    let done = AtomicU64::new(0);
    parallel(work.threads, &packs, |(index, pieces)| {
        work.proceed()?;
        let pack = snapshot
            .packs
            .get(*index as usize)
            .context("The snapshot is damaged")?;
        let mut unpacked = Vec::with_capacity(pack.size as usize);
        fs::File::open(packs_dir(place).join(&pack.name))
            .and_then(zstd::Decoder::new)
            .and_then(|mut pack| pack.read_to_end(&mut unpacked))
            .with_context(|| format!("The snapshot is damaged: pack {}", pack.name))?;
        for piece in pieces {
            let start = piece.chunk.offset as usize;
            let content = unpacked
                .get(start..start + piece.chunk.size as usize)
                .filter(|content| Hash::of(content) == piece.chunk.hash)
                .with_context(|| format!("The snapshot is damaged: pack {}", pack.name))?;
            write(piece.file, piece.at, content)?;
        }
        let done = done.fetch_add(1, Ordering::Relaxed) + 1;
        (work.progress)(done as f32 / packs.len() as f32);
        Ok(())
    })
    .into_iter()
    .collect()
}
