//! Files a user picks for a sandboxed app (Flatpak's document portal).
//!
//! `portal-documents.py` keeps them in two directories below `/run/portal`,
//! and tawcroot shows the files themselves through the bind made here
//! (`third_party/tawcroot/include/documents.h` describes the layout). It opens
//! them by their Android path, so the guest is told where its directories are.

use std::{fs, path::Path};

/// Relative to the rootfs.
const SHOWN: &str = "run/portal/documents";
const FILES: &str = "run/portal/document-files";
const HOST_PATHS: &str = "run/portal/host-paths";
const MOUNT_POINT: &str = "/run/portal/doc";

/// The host and guest directories to bind. `shared_storage` is where the guest
/// has Android's shared storage, when it may use it.
pub fn bind(rootfs: &Path, shared_storage: Option<&str>) -> Option<(String, &'static str)> {
    let rootfs = fs::canonicalize(rootfs).ok()?;
    if !rootfs.join("usr").is_dir() {
        return None;
    }
    let mut places = format!("/\t{}\n", rootfs.display());
    if let (Some(guest), Ok(host)) = (shared_storage, fs::canonicalize("/sdcard")) {
        places.push_str(&format!("{guest}\t{}\n", host.display()));
    }
    super::battery::write_reading(&rootfs, HOST_PATHS, &places);
    [SHOWN, FILES, MOUNT_POINT.trim_start_matches('/')]
        .iter()
        .try_for_each(|directory| fs::create_dir_all(rootfs.join(directory)))
        .ok()?;
    Some((rootfs.join(SHOWN).display().to_string(), MOUNT_POINT))
}
