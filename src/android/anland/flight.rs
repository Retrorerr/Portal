//! Anland's frame flight recorder: the last few thousand presentation
//! decisions, always kept in memory and written out on request.
//!
//! The guest KWin keeps the matching ring (KWin patch 0014): its commits,
//! the output buffer each frame was rendered into, and whether a client's
//! buffer was still being rendered when a frame began. Both rings stamp
//! events with CLOCK_MONOTONIC, so a snapshot lines up what KWin rendered
//! into which buffer with what this side queued to SurfaceFlinger.
//!
//! A snapshot is taken when the user opens Report, before every diagnostics
//! export, when `<files>/gfx-snapshot` appears (adb: `run-as app.polarbear
//! touch files/gfx-snapshot`), and when KWin writes its ring by itself.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use super::sys;

const RING: usize = 4096;
const KEEP_DUMPS: usize = 6;
/// A KWin dump that follows our own snapshot within this long is the one we
/// asked for: our ring is already on disk.
const DEDUPE_NS: u64 = 5_000_000_000;
/// Guest paths (relative to the rootfs) shared with KWin patch 0014.
const GUEST_REQUEST: &str = "tmp/portal-gfx-dump";
const GUEST_DONE: &str = "tmp/portal-gfx-dumped";
const HOST_REQUEST: &str = "gfx-snapshot";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// The consumer asked KWin to render into output buffer `idx`.
    Select = 1,
    /// KWin rendered it and the buffer was queued to SurfaceFlinger:
    /// a = select->render done (us), b = on time for its vsync, c = expected
    /// present relative to queue (us).
    Queued,
    /// KWin had nothing new: the buffer went back unpresented.
    Skipped,
    /// The buffer went back without being presented: a = reason
    /// (1 stale surface generation, 2 producer generation mismatch,
    /// 3 render fence lost, 4 window gone, 5 slot KWin does not know).
    Cancelled,
    /// queueBuffer failed: a = status.
    QueueFailed,
    /// The frame was moved to the next tick (latch pacing).
    Deferred,
    /// A dequeued buffer was handed back to drain a backlog.
    Drained,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Select => "select",
            Kind::Queued => "queued",
            Kind::Skipped => "skipped",
            Kind::Cancelled => "CANCELLED",
            Kind::QueueFailed => "QUEUE-FAILED",
            Kind::Deferred => "deferred",
            Kind::Drained => "drained",
        }
    }
}

#[derive(Clone, Copy)]
struct Rec {
    t_ns: u64,
    kind: Kind,
    idx: i32,
    a: i64,
    b: i64,
    c: i64,
}

struct Ring {
    recs: Vec<Rec>,
    total: u64,
}

static RING_STATE: Mutex<Ring> = Mutex::new(Ring {
    recs: Vec::new(),
    total: 0,
});
static LAST_DUMP_NS: AtomicU64 = AtomicU64::new(0);
/// A snapshot is waiting for KWin's file: the render thread leaves it alone.
static WAITING: AtomicBool = AtomicBool::new(false);

/// Record one event (render thread; a short uncontended lock).
pub fn record(kind: Kind, idx: i64, a: i64, b: i64, c: i64) {
    let rec = Rec {
        t_ns: sys::now_ns(),
        kind,
        idx: idx as i32,
        a,
        b,
        c,
    };
    let mut ring = RING_STATE.lock().unwrap();
    let slot = (ring.total % RING as u64) as usize;
    if ring.recs.len() < RING {
        ring.recs.push(rec);
    } else {
        ring.recs[slot] = rec;
    }
    ring.total += 1;
}

fn guest_path(relative: &str) -> PathBuf {
    use crate::core::runtime::LinuxRuntime;
    crate::android::runtime::guest::GuestRuntime::active()
        .rootfs_path()
        .join(relative)
}

fn host_request_path() -> PathBuf {
    Path::new(crate::core::config::APP_FILES_ROOT).join(HOST_REQUEST)
}

/// Write this ring to the diagnostics `gfx` directory.
pub fn dump(reason: &str) -> Option<PathBuf> {
    let dir = crate::android::diagnostics::gfx_dir()?;
    let _ = fs::create_dir_all(&dir);
    let now = sys::now_ns();
    let (recs, total) = {
        let ring = RING_STATE.lock().unwrap();
        let start = if ring.recs.len() < RING {
            0
        } else {
            (ring.total % RING as u64) as usize
        };
        let mut recs = Vec::with_capacity(ring.recs.len());
        recs.extend_from_slice(&ring.recs[start..]);
        recs.extend_from_slice(&ring.recs[..start]);
        (recs, ring.total)
    };
    let mut out = String::with_capacity(64 + recs.len() * 64);
    let _ = writeln!(
        out,
        "# Portal Anland frame flight recorder\n# reason={reason} now_us={} events={} total={total}\n\
         # columns: t_us rel_ms event output_buffer a b c\n\
         #  queued: a=select->rendered us, b=on time, c=expected present minus queue us\n\
         #  CANCELLED: a=1 stale surface generation, 2 producer generation, 3 fence lost, 4 window gone, 5 unknown slot\n\
         #  QUEUE-FAILED: a=status",
        now / 1000,
        recs.len()
    );
    for r in &recs {
        let _ = writeln!(
            out,
            "{} {:.1} {} {} {} {} {}",
            r.t_ns / 1000,
            (r.t_ns as i64 - now as i64) as f64 / 1e6,
            r.kind.name(),
            r.idx,
            r.a,
            r.b,
            r.c
        );
    }
    let path = dir.join(format!(
        "anland-{}-{reason}.txt",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    ));
    if let Err(error) = fs::write(&path, out) {
        log::warn!("anland.flight cannot write {}: {error}", path.display());
        return None;
    }
    LAST_DUMP_NS.store(now, Ordering::Release);
    prune(&dir);
    log::info!("anland.flight wrote {} ({reason})", path.display());
    Some(path)
}

fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut dumps: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("anland-") && n.ends_with(".txt"))
        })
        .collect();
    dumps.sort();
    let excess = dumps.len().saturating_sub(KEEP_DUMPS);
    for old in &dumps[..excess] {
        let _ = fs::remove_file(old);
    }
}

/// Ask KWin for its ring and write ours. Returns at once; KWin answers
/// within a second (it checks for the request once a second).
pub fn snapshot(reason: &str) {
    let _ = fs::write(guest_path(GUEST_REQUEST), reason);
    dump(reason);
}

/// Like [`snapshot`], then wait up to `wait_ms` for KWin's file, so an
/// archive built right after holds both rings.
/// Does nothing when Anland never presented a frame in this process (no
/// desktop session, or the QPainter renderer).
pub fn snapshot_and_wait(reason: &str, wait_ms: u64) {
    if RING_STATE.lock().unwrap().total == 0 {
        return;
    }
    let done = guest_path(GUEST_DONE);
    WAITING.store(true, Ordering::Release);
    let _ = fs::remove_file(&done);
    snapshot(reason);
    let deadline = sys::now_ns() + wait_ms * 1_000_000;
    let mut answered = false;
    while sys::now_ns() < deadline {
        if done.exists() {
            let _ = fs::remove_file(&done);
            answered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    WAITING.store(false, Ordering::Release);
    if !answered {
        log::info!("anland.flight KWin did not write its ring within {wait_ms} ms");
    }
}

/// Render thread, about once a second: act on a snapshot request from adb,
/// and add our ring when KWin wrote its own (it does that by itself when a
/// frame began while a client buffer was still being rendered).
pub fn poll_triggers() {
    let request = host_request_path();
    if request.exists() {
        let _ = fs::remove_file(&request);
        snapshot("request");
        return;
    }
    let done = guest_path(GUEST_DONE);
    if !WAITING.load(Ordering::Acquire) && done.exists() {
        let _ = fs::remove_file(&done);
        let since = sys::now_ns().saturating_sub(LAST_DUMP_NS.load(Ordering::Acquire));
        if since > DEDUPE_NS {
            dump("kwin");
        }
    }
}
