//! Picking the fastest Arch Linux ARM mirror.

use std::{
    fs,
    io::Read,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const ARCH_MIRROR_CANDIDATES: &[&str] = &[
    "https://mirrors.dotsrc.org/archlinuxarm",
    "http://dk.mirror.archlinuxarm.org",
    "http://fl.us.mirror.archlinuxarm.org",
    "http://ca.us.mirror.archlinuxarm.org",
    "http://tw.mirror.archlinuxarm.org",
    "http://mirror.archlinuxarm.org",
];

const ARCH_FALLBACK_MIRROR: &str = "http://mirror.archlinuxarm.org";

/// Race live official Arch Linux ARM mirrors in parallel (~1-3 s) and rank the
/// workspace's `/etc/pacman.d/mirrorlist` fastest-first so `pacman` does not
/// get pinned to a throttled geo-redirect stream. Only rewrites the stock
/// `ArchPortal` default mirrorlist once; user edits are preserved.
pub(super) fn rank_arch_mirrors_if_default(fs_root: &Path) {
    let mirrorlist = fs_root.join("etc/pacman.d/mirrorlist");
    let Ok(existing) = fs::read_to_string(&mirrorlist) else {
        return;
    };
    if existing.contains("# Portal ranked mirrors")
        || !existing.contains("# Arch Linux ARM mirrors")
        || !existing.contains("mirror.archlinuxarm.org")
    {
        return;
    }

    #[expect(clippy::needless_collect, reason = "starts every probe at once")]
    let handles: Vec<_> = ARCH_MIRROR_CANDIDATES
        .iter()
        .map(|&base| {
            thread::spawn(move || -> Option<(&'static str, f64)> {
                let client = reqwest::blocking::Client::builder()
                    .connect_timeout(Duration::from_millis(2500))
                    .timeout(Duration::from_secs(4))
                    .user_agent("pacman/7.0")
                    .build()
                    .ok()?;
                let url = format!("{base}/aarch64/extra/extra.db");
                let started = Instant::now();
                let mut resp = client.get(&url).send().ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let mut buf = vec![0u8; 32 * 1024];
                let mut total = 0usize;
                const SAMPLE_BYTES: usize = 512 * 1024;
                while total < SAMPLE_BYTES {
                    match resp.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => total += n,
                        Err(_) => break,
                    }
                }
                if total < 64 * 1024 {
                    return None;
                }
                let secs = started.elapsed().as_secs_f64().max(0.01);
                Some((base, total as f64 / secs))
            })
        })
        .collect();

    let mut ranked: Vec<(&'static str, f64)> = handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();
    if ranked.is_empty() {
        return;
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut out = String::from("# Portal ranked mirrors (Arch Linux ARM)\n");
    let mut saw_fallback = false;
    for &(base, _) in &ranked {
        if base == ARCH_FALLBACK_MIRROR {
            saw_fallback = true;
        }
        out.push_str("Server = ");
        out.push_str(base);
        out.push_str("/$arch/$repo\n");
    }
    if !saw_fallback {
        out.push_str("Server = ");
        out.push_str(ARCH_FALLBACK_MIRROR);
        out.push_str("/$arch/$repo\n");
    }

    let tmp = mirrorlist.with_extension("portal.tmp");
    if fs::write(&tmp, &out).is_ok() && fs::rename(&tmp, &mirrorlist).is_ok() {
        if let Some((best, bps)) = ranked.first() {
            log::info!(
                "Ranked {} Arch Linux ARM mirrors; fastest is {} ({:.0} KB/s)",
                ranked.len(),
                best,
                bps / 1024.0
            );
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}
