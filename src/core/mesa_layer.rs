//! Host-testable Mesa KGSL layer validation + transactional promotion.
//!
//! The Android wrapper (`src/android/guest/mesa_layer.rs`) owns the network
//! fetch and the pinned version constants. Everything here is pure
//! filesystem logic operating on an explicit base directory so unit and
//! integration tests can exercise crash windows with tempdirs without
//! touching the real production asset.
//!
//! Identity model: every layer carries a Portal-owned internal identity
//! file (`.portal-mesa-identity`) with the exact pinned version + archive
//! SHA it was extracted from. A layer counts as the CURRENT layer only
//! when structure validates AND the internal identity exactly matches the
//! expected pin AND the external completion marker matches. Structural
//! validity alone never relabels an old tree as a new pin.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The layer's library directory.
pub const LAYER_LIB_REL: &str = "usr/lib/aarch64-linux-gnu";

/// Files that must exist as regular files inside a provisioned layer.
/// Derived from `session_binds()` in `src/android/anland/mod.rs`: the DRI
/// driver, Vulkan driver, and the real-name EGL/GLX/GBM libraries. The
/// gallium core is versioned (`libgallium-<mesa>.so`) and found by
/// [`gallium_library`]; SONAME symlinks are validated separately.
pub const REQUIRED_REGULAR_FILES: &[&str] = &[
    "usr/lib/aarch64-linux-gnu/dri/kgsl_dri.so",
    "usr/lib/aarch64-linux-gnu/libvulkan_freedreno.so",
    "usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0.0.0",
    "usr/lib/aarch64-linux-gnu/libGLX_mesa.so.0.0.0",
    "usr/lib/aarch64-linux-gnu/libgbm.so.1.0.0",
];

/// SONAME entries the loader resolves by name. The second element is the
/// expected real-name target inside the same directory. Accept a symlink
/// resolving within the layer; a plain regular file is tolerated (some tar
/// materializations) but a missing/broken/out-of-layer link is rejected.
pub const REQUIRED_SONAME_LINKS: &[(&str, &str)] = &[
    (
        "usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0",
        "libEGL_mesa.so.0.0.0",
    ),
    (
        "usr/lib/aarch64-linux-gnu/libGLX_mesa.so.0",
        "libGLX_mesa.so.0.0.0",
    ),
    ("usr/lib/aarch64-linux-gnu/libgbm.so.1", "libgbm.so.1.0.0"),
];

/// Directories that must exist because `session_binds()` mounts them.
pub const REQUIRED_DIRS: &[&str] = &[
    "usr/lib/aarch64-linux-gnu/dri",
    "usr/lib/aarch64-linux-gnu/gbm",
    "usr/share/vulkan/icd.d",
    "usr/share/drirc.d",
];

/// Names the driver release a layer comes from and its Flatpak builds
/// (`patches/mesa/package.sh` writes it). Bound into the guest at the same
/// path, where `portal-system-services.sh` reads it.
pub const RELEASE_DIR: &str = "usr/share/portal-driver";

/// The hardware video driver inside a layer.
pub const VIDEO_DRIVER_REL: &str = "usr/lib/aarch64-linux-gnu/dri/termuxva_drv_video.so";

/// Whether `layer` is a driver release built from `patches/mesa/source.env`:
/// OpenGL, Vulkan and video from one source. Older layers (26.3.0) hold only
/// a matching OpenGL driver and need Portal's separate Vulkan and video ones.
/// The release file is no test for it: Portal 3.2.1 and earlier leave that out
/// when they update to such a driver.
pub fn is_complete_driver(layer: &Path) -> bool {
    layer.join(VIDEO_DRIVER_REL).is_file()
}

/// Portal-owned identity file inside every layer root, written at
/// extraction time from the currently pinned version + archive SHA.
/// Lets validation tell "structurally fine but built from an older pin"
/// apart from "the current pin", so recovery can never relabel an old
/// tree by rewriting the external marker alone.
pub const IDENTITY_REL: &str = ".portal-mesa-identity";

/// Filesystem locations for one Mesa base directory.
#[derive(Debug, Clone)]
pub struct LayerPaths {
    pub target: PathBuf,
    pub staging: PathBuf,
    pub previous: PathBuf,
    pub archive: PathBuf,
    pub marker: PathBuf,
}

/// Resolve the five transaction paths for a given files root.
pub fn layer_paths(base: &Path) -> LayerPaths {
    LayerPaths {
        target: base.join("mesa-kgsl-layer"),
        staging: base.join("mesa-kgsl-layer.staging"),
        previous: base.join("mesa-kgsl-layer.previous"),
        archive: base.join("mesa-kgsl-layer.tar.gz"),
        marker: base.join("mesa-kgsl-layer.complete"),
    }
}

/// Exact completion marker content for a version + SHA pair.
pub fn marker_content(version: &str, sha256: &str) -> String {
    format!("{version}\n{sha256}\n")
}

/// Exact internal identity content for a version + SHA pair
/// (version line, SHA line; same bytes as the external marker).
pub fn identity_content(version: &str, sha256: &str) -> String {
    format!("{version}\n{sha256}\n")
}

/// True when the marker file exists with the exact expected content.
pub fn is_marker_valid(marker_path: &Path, version: &str, sha256: &str) -> bool {
    fs::read_to_string(marker_path)
        .map(|s| s == marker_content(version, sha256))
        .unwrap_or(false)
}

/// Structural validation. Cheap: existence + file-type + symlink shape +
/// minimal content presence. No full-tree hashing. Identity-agnostic: use
/// `validate_layer_dir` for "is this the CURRENT pin" decisions.
///
/// Note (proven on-device): the pinned archive stores DRI drivers as
/// in-layer symlinks (`dri/kgsl_dri.so -> libdril_dri.so`), not regular
/// files. Required files therefore accept either a regular file or a
/// symlink that resolves within the layer to a file; broken or escaping
/// links are rejected.
pub fn validate_structure(layer: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        layer.is_dir(),
        "mesa layer missing directory: {}",
        layer.display()
    );
    for rel in REQUIRED_REGULAR_FILES {
        require_file_or_in_layer_symlink(layer, rel)?;
    }
    gallium_library(layer)?;
    for (link_rel, expected_target) in REQUIRED_SONAME_LINKS {
        let link_path = layer.join(link_rel);
        let meta = fs::symlink_metadata(&link_path)
            .map_err(|_| anyhow::anyhow!("mesa layer missing required SONAME {link_rel}"))?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&link_path)
                .map_err(|e| anyhow::anyhow!("mesa layer broken SONAME link {link_rel}: {e}"))?;
            let resolved = if target.is_absolute() {
                PathBuf::from(&target)
            } else {
                link_path
                    .parent()
                    .unwrap_or_else(|| Path::new("/"))
                    .join(&target)
            };
            // Resolve lexically and require containment within the layer.
            let layer_canon = normalize_lexically(layer);
            let resolved_canon = normalize_lexically(&resolved);
            anyhow::ensure!(
                resolved_canon.starts_with(&layer_canon),
                "mesa layer SONAME {link_rel} escapes layer: {}",
                target.display()
            );
            // Expected shape: points at the real-name sibling where practical.
            if let Some(file_name) = target.file_name().and_then(|s| s.to_str()) {
                anyhow::ensure!(
                    file_name == *expected_target,
                    "mesa layer SONAME {link_rel} points at {file_name}, expected {expected_target}"
                );
            }
            anyhow::ensure!(
                resolved.is_file(),
                "mesa layer SONAME {link_rel} target is not a file"
            );
        } else if meta.file_type().is_file() {
            // Tolerated: materialized as a regular file copy.
        } else {
            anyhow::bail!("mesa layer SONAME {link_rel} is not a file or symlink");
        }
    }
    for rel in REQUIRED_DIRS {
        let path = layer.join(rel);
        anyhow::ensure!(
            path.is_dir()
                && !fs::symlink_metadata(&path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(true),
            "mesa layer missing required directory {rel}"
        );
    }
    // GBM backend content: at least one shared object inside gbm/.
    let gbm_dir = layer.join("usr/lib/aarch64-linux-gnu/gbm");
    let mut gbm_entries = 0usize;
    let mut gbm_has_so = false;
    for entry in fs::read_dir(&gbm_dir)
        .map_err(|e| anyhow::anyhow!("mesa layer cannot list gbm backends: {e}"))?
    {
        let entry = entry.map_err(|e| anyhow::anyhow!("mesa layer gbm entry unreadable: {e}"))?;
        gbm_entries += 1;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.contains(".so"))
        {
            gbm_has_so = true;
        }
    }
    anyhow::ensure!(gbm_entries > 0, "mesa layer gbm backend directory is empty");
    anyhow::ensure!(
        gbm_has_so,
        "mesa layer gbm backend directory has no shared object"
    );
    // Vulkan ICD: at least one JSON, at least one referencing freedreno.
    let icd_dir = layer.join("usr/share/vulkan/icd.d");
    let mut json_count = 0usize;
    let mut freedreno_ref = false;
    for entry in fs::read_dir(&icd_dir)
        .map_err(|e| anyhow::anyhow!("mesa layer cannot list Vulkan ICDs: {e}"))?
    {
        let entry = entry.map_err(|e| anyhow::anyhow!("mesa layer ICD entry unreadable: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_str().unwrap_or_default().to_owned();
        if !name_str.ends_with(".json") {
            continue;
        }
        json_count += 1;
        if let Ok(text) = fs::read_to_string(entry.path()) {
            if text.to_ascii_lowercase().contains("freedreno") {
                freedreno_ref = true;
            }
        }
    }
    anyhow::ensure!(
        json_count > 0,
        "mesa layer Vulkan ICD directory has no JSON"
    );
    anyhow::ensure!(
        freedreno_ref,
        "mesa layer Vulkan ICD has no freedreno reference"
    );
    Ok(())
}

/// File name of the layer's gallium core (`libgallium-26.3.0-devel.so`).
/// The name carries the Mesa version and every driver of the same build
/// links it by that name, so a layer must hold exactly one.
pub fn gallium_library(layer: &Path) -> anyhow::Result<String> {
    let lib = layer.join(LAYER_LIB_REL);
    let mut found = Vec::new();
    for entry in fs::read_dir(&lib)
        .map_err(|e| anyhow::anyhow!("mesa layer cannot list {LAYER_LIB_REL}: {e}"))?
    {
        let entry = entry.map_err(|e| anyhow::anyhow!("mesa layer entry unreadable: {e}"))?;
        if let Some(name) = entry.file_name().to_str() {
            if name.starts_with("libgallium-") && name.ends_with(".so") {
                found.push(name.to_owned());
            }
        }
    }
    anyhow::ensure!(
        found.len() == 1,
        "mesa layer must hold exactly one libgallium-*.so, found {}",
        found.len()
    );
    let name = found.remove(0);
    require_file_or_in_layer_symlink(layer, &format!("{LAYER_LIB_REL}/{name}"))?;
    Ok(name)
}

/// Date of the first driver that draws into, and samples from, dma-bufs with
/// Qualcomm's framebuffer compression (UBWC). See `patches/mesa/series/0016`.
pub const COMPRESSED_BUFFERS_SINCE: u32 = 20261225;

/// The newest Portal driver in a library directory which can share compressed
/// buffers, by the date in its gallium core's name
/// (`libgallium-27.0.0-portal20261225.so`). Every system's build carries that
/// name, whether it came with Portal, with pacman or with an old runtime.
pub fn compressed_buffer_driver(lib_dir: &Path) -> Option<String> {
    fs::read_dir(lib_dir)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| {
            name.strip_prefix("libgallium-")
                .and_then(|name| name.strip_suffix(".so"))
                .and_then(|name| name.rsplit_once("-portal"))
                .and_then(|(_, date)| date.parse::<u32>().ok())
                .is_some_and(|date| date >= COMPRESSED_BUFFERS_SINCE)
        })
        .max()
}

/// Require `rel` to exist as a file, accepting an in-layer symlink.
/// Regular files pass directly. Symlinks must resolve within `layer` to
/// an existing file (covers `dri/kgsl_dri.so -> libdril_dri.so` in the
/// pinned archive). Broken, directory, or escaping links are rejected.
fn require_file_or_in_layer_symlink(layer: &Path, rel: &str) -> anyhow::Result<()> {
    let path = layer.join(rel);
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| anyhow::anyhow!("mesa layer missing required file {rel}"))?;
    if meta.file_type().is_file() {
        return Ok(());
    }
    if meta.file_type().is_symlink() {
        let target = fs::read_link(&path)
            .map_err(|e| anyhow::anyhow!("mesa layer broken link {rel}: {e}"))?;
        let resolved = if target.is_absolute() {
            PathBuf::from(&target)
        } else {
            path.parent()
                .unwrap_or_else(|| Path::new("/"))
                .join(&target)
        };
        let layer_canon = normalize_lexically(layer);
        let resolved_canon = normalize_lexically(&resolved);
        anyhow::ensure!(
            resolved_canon.starts_with(&layer_canon),
            "mesa layer link {rel} escapes layer: {}",
            target.display()
        );
        anyhow::ensure!(
            resolved.is_file(),
            "mesa layer link {rel} target is not a file"
        );
        return Ok(());
    }
    anyhow::bail!("mesa layer entry is not a file: {rel}")
}

/// Authoritative layer validation for an expected pin: structure must
/// validate AND the internal identity file must exactly match the expected
/// version + SHA. A structurally valid tree from any other pin is invalid
/// here and must never be relabelled by rewriting the external marker.
pub fn validate_layer_dir(
    layer: &Path,
    expected_version: &str,
    expected_sha: &str,
) -> anyhow::Result<()> {
    validate_structure(layer)?;
    validate_identity(layer, expected_version, expected_sha)?;
    Ok(())
}

/// Check the internal identity file against the expected pin.
pub fn validate_identity(
    layer: &Path,
    expected_version: &str,
    expected_sha: &str,
) -> anyhow::Result<()> {
    let path = layer.join(IDENTITY_REL);
    let content = fs::read_to_string(&path)
        .map_err(|_| anyhow::anyhow!("mesa layer missing internal identity ({IDENTITY_REL})"))?;
    anyhow::ensure!(
        content == identity_content(expected_version, expected_sha),
        "mesa layer internal identity does not match expected pin"
    );
    Ok(())
}

/// Write the internal identity file into a layer (fresh staging, or the
/// one-time legacy migration). Best-effort persistence: fsync failures are
/// ignored (some Android filesystems reject them); the external marker is
/// only written after a successful revalidation, so a lost write simply
/// retries later instead of corrupting state.
pub fn write_identity(layer: &Path, version: &str, sha256: &str) -> anyhow::Result<()> {
    let path = layer.join(IDENTITY_REL);
    fs::write(&path, identity_content(version, sha256))?;
    sync_file_best_effort(&path);
    if let Some(parent) = path.parent() {
        sync_dir_best_effort(parent);
    }
    Ok(())
}

/// One-time safe migration for a layer installed before the internal
/// identity file existed. Migrates ONLY when the external marker already
/// proves the SAME current pin (exact version + SHA match) and the tree
/// is structurally valid; the identity file must additionally be absent.
/// Returns Ok(true) when migration happened, Ok(false) when not
/// applicable. Never manufactures identity for an ambiguously old tree:
/// stale markers, foreign pins, and invalid structures all return false.
pub fn try_migrate_legacy_identity(
    layer: &Path,
    marker_path: &Path,
    version: &str,
    sha256: &str,
) -> anyhow::Result<bool> {
    if !is_marker_valid(marker_path, version, sha256) {
        return Ok(false);
    }
    if fs::symlink_metadata(layer.join(IDENTITY_REL)).is_ok() {
        return Ok(false);
    }
    if validate_structure(layer).is_err() {
        return Ok(false);
    }
    write_identity(layer, version, sha256)?;
    validate_layer_dir(layer, version, sha256)?;
    Ok(true)
}

/// Lexically normalize a path (resolve `.`/`..` without touching the FS).
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        use std::path::Component::*;
        match comp {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// True when marker matches exactly AND the target tree validates as the
/// CURRENT pin (structure + internal identity).
pub fn is_provisioned_at(base: &Path, version: &str, sha256: &str) -> bool {
    let paths = layer_paths(base);
    is_marker_valid(&paths.marker, version, sha256)
        && validate_layer_dir(&paths.target, version, sha256).is_ok()
}

/// Best-effort fsync of a file: failures are ignored. Some Android
/// filesystems reject fsync (notably directory fsync on certain mounts),
/// so persistence here is a hint, not a guarantee — crash consistency
/// comes from marker/identity revalidation on the next launch, which
/// simply retries when a write was lost.
pub fn sync_file_best_effort(path: &Path) {
    if let Ok(f) = fs::File::open(path) {
        let _ = f.sync_all();
    }
}

/// Best-effort fsync of a directory (durability hint for renames).
/// See `sync_file_best_effort` for why failures are ignored.
pub fn sync_dir_best_effort(path: &Path) {
    if let Ok(f) = fs::File::open(path) {
        let _ = f.sync_all();
    }
}

/// Persist the directory entries affected by a rename. On Android/Linux
/// `sync_dir_best_effort` performs a real directory fsync; Windows keeps the
/// host-test fallback intentionally best-effort because it has no portable
/// directory-fsync equivalent.
fn rename_synced(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    if let Some(parent) = from.parent() {
        sync_dir_best_effort(parent);
    }
    if let Some(parent) = to.parent() {
        sync_dir_best_effort(parent);
    }
    Ok(())
}

fn remove_file_synced(path: &Path) -> io::Result<()> {
    fs::remove_file(path)?;
    if let Some(parent) = path.parent() {
        sync_dir_best_effort(parent);
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_marker_atomic(temporary: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(temporary, destination)
}

#[cfg(windows)]
fn replace_marker_atomic(temporary: &Path, destination: &Path) -> io::Result<()> {
    // Windows host tests do not have Unix rename-over-existing semantics.
    // Android/Linux always use the atomic replacement branch above.
    if fs::symlink_metadata(destination).is_ok() {
        fs::remove_file(destination)?;
    }
    fs::rename(temporary, destination)
}

/// Write the completion marker (temp + rename + best-effort syncs). The
/// marker is only written after the target has revalidated, so a lost
/// write degrades to a retry, never to a false completion claim.
pub fn write_marker_best_effort(
    marker_path: &Path,
    version: &str,
    sha256: &str,
) -> anyhow::Result<()> {
    if let Some(parent) = marker_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = marker_path.with_extension("complete.tmp");
    fs::write(&tmp, marker_content(version, sha256))?;
    sync_file_best_effort(&tmp);
    replace_marker_atomic(&tmp, marker_path)?;
    sync_file_best_effort(marker_path);
    if let Some(parent) = marker_path.parent() {
        sync_dir_best_effort(parent);
    }
    Ok(())
}

/// Outcome of crash recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing to do.
    None,
    /// Valid staging was promoted to target.
    PromotedStaging,
    /// Valid previous was restored to target.
    RestoredPrevious,
    /// Stale marker was repaired because the target already validates as
    /// the current pin (structure + internal identity already matched).
    RepairedMarker,
    /// A pre-identity install with a current-pin marker received its
    /// internal identity in place; no download was needed.
    Migrated,
    /// Stale staging/previous cleaned; a fresh download is needed.
    NeedsProvision,
}

/// Recover an interrupted promotion (crash between `target -> previous`
/// and `staging -> target`). All "valid" judgments below mean valid for
/// the CURRENT pin (structure + internal identity); a structurally valid
/// tree from any other pin is never promoted, restored, or relabelled.
///
/// - target missing + current staging valid -> promote staging.
/// - target missing + staging invalid + current previous valid -> restore.
/// - target current-valid + marker stale -> repair marker (no download).
/// - target structurally valid + current marker + identity absent ->
///   one-time in-place migration (no download).
/// - otherwise clean disposable staging and report.
pub fn recover_interrupted(base: &Path, version: &str, sha256: &str) -> anyhow::Result<Recovery> {
    let paths = layer_paths(base);
    let target_current = validate_layer_dir(&paths.target, version, sha256).is_ok();
    let staging_current = validate_layer_dir(&paths.staging, version, sha256).is_ok();
    let previous_current = validate_layer_dir(&paths.previous, version, sha256).is_ok();
    let marker_valid = is_marker_valid(&paths.marker, version, sha256);

    let target_exists = fs::symlink_metadata(&paths.target).is_ok();

    if !target_exists {
        if staging_current {
            rename_synced(&paths.staging, &paths.target)
                .map_err(|e| anyhow::anyhow!("recovery: cannot promote staging: {e}"))?;
            validate_layer_dir(&paths.target, version, sha256).map_err(|e| {
                anyhow::anyhow!("recovery: promoted staging failed validation: {e}")
            })?;
            write_marker_best_effort(&paths.marker, version, sha256)?;
            sync_dir_best_effort(base);
            if previous_current {
                let _ = fs::remove_dir_all(&paths.previous);
            }
            return Ok(Recovery::PromotedStaging);
        }
        if previous_current {
            if paths.staging.exists() {
                let _ = fs::remove_dir_all(&paths.staging);
            }
            rename_synced(&paths.previous, &paths.target)
                .map_err(|e| anyhow::anyhow!("recovery: cannot restore previous: {e}"))?;
            validate_layer_dir(&paths.target, version, sha256).map_err(|e| {
                anyhow::anyhow!("recovery: restored previous failed validation: {e}")
            })?;
            write_marker_best_effort(&paths.marker, version, sha256)?;
            sync_dir_best_effort(base);
            return Ok(Recovery::RestoredPrevious);
        }
        // No current-pin tree anywhere: drop invalid staging so the next
        // provision starts fresh, but never claim completion. A wrong-pin
        // previous is left alone (not current, not ours to delete here;
        // promotion clears room when the new pin arrives).
        if fs::symlink_metadata(&paths.staging).is_ok() {
            let _ = fs::remove_dir_all(&paths.staging);
        }
        if !marker_valid {
            let _ = remove_file_synced(&paths.marker);
        }
        return Ok(Recovery::NeedsProvision);
    }

    // Target exists.
    if target_current {
        // Discard non-current staging; it must never replace a good tree.
        if fs::symlink_metadata(&paths.staging).is_ok() && !staging_current {
            let _ = fs::remove_dir_all(&paths.staging);
        }
        if !marker_valid {
            write_marker_best_effort(&paths.marker, version, sha256)?;
            return Ok(Recovery::RepairedMarker);
        }
        return Ok(Recovery::None);
    }

    // Target exists but is not the current pin: maybe a pre-identity
    // install whose marker already proves the same current pin.
    if try_migrate_legacy_identity(&paths.target, &paths.marker, version, sha256)? {
        if fs::symlink_metadata(&paths.staging).is_ok()
            && validate_layer_dir(&paths.staging, version, sha256).is_err()
        {
            let _ = fs::remove_dir_all(&paths.staging);
        }
        return Ok(Recovery::Migrated);
    }

    // Target exists but is invalid (or foreign-pin): do not touch previous
    // here; the promotion path decides. Just report provisioning is needed.
    Ok(Recovery::NeedsProvision)
}

/// Promote an already-extracted, already-validated staging tree.
///
/// Uses `validator` for the pre-promotion, parking-decision, and
/// post-promotion checks so tests can inject post-promotion failure.
/// Production passes `|p| validate_layer_dir(p, version, sha)`, so a
/// foreign-pin target is never parked as "known-good": it is cleared to
/// make room (leaving it would silently serve the wrong Mesa under the
/// new pin's binds).
pub fn promote_with_validator(
    base: &Path,
    version: &str,
    sha256: &str,
    mut validator: impl FnMut(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let paths = layer_paths(base);

    // 4. Fully validate staging BEFORE touching the working tree or the
    // marker, so corrupt staging never invalidates a good installation.
    validator(&paths.staging)
        .map_err(|e| anyhow::anyhow!("mesa promotion: staging failed validation: {e}"))?;

    // 1. Invalidate the completion marker BEFORE modifying the working
    // target so a crash can never leave a valid marker over a
    // half-replaced tree.
    match remove_file_synced(&paths.marker) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => anyhow::bail!("mesa promotion: cannot invalidate marker: {e}"),
    }
    sync_dir_best_effort(base);

    let target_exists = fs::symlink_metadata(&paths.target).is_ok();
    let target_valid = validator(&paths.target).is_ok();
    let mut moved_to_previous = false;

    if target_exists && target_valid {
        // 5. Preserve last known-good before replacing.
        if fs::symlink_metadata(&paths.previous).is_ok() {
            fs::remove_dir_all(&paths.previous)
                .map_err(|e| anyhow::anyhow!("mesa promotion: cannot clear previous: {e}"))?;
        }
        rename_synced(&paths.target, &paths.previous)
            .map_err(|e| anyhow::anyhow!("mesa promotion: cannot park current target: {e}"))?;
        moved_to_previous = true;
    } else if target_exists {
        // Corrupt target is not worth preserving; make room for staging.
        // Never delete a valid previous here: it may be the last good tree.
        fs::remove_dir_all(&paths.target)
            .map_err(|e| anyhow::anyhow!("mesa promotion: cannot remove corrupt target: {e}"))?;
    }

    // 6. Promote staging.
    if let Err(e) = rename_synced(&paths.staging, &paths.target) {
        // Restore the parked good tree if we moved it.
        if moved_to_previous {
            let _ = rename_synced(&paths.previous, &paths.target);
        }
        anyhow::bail!("mesa promotion: staging rename failed: {e}");
    }

    // 7. Validate the promoted target AGAIN.
    if let Err(e) = validator(&paths.target) {
        // Roll back: drop the bad promotion, restore previous.
        let _ = fs::remove_dir_all(&paths.target);
        if moved_to_previous {
            let _ = rename_synced(&paths.previous, &paths.target);
        }
        anyhow::bail!("mesa promotion: promoted target failed validation: {e}");
    }

    // 8-9. Only now claim completion (best-effort persistence; a lost
    // write degrades to a retry, never to a false claim).
    write_marker_best_effort(&paths.marker, version, sha256)?;
    sync_file_best_effort(
        &paths
            .target
            .join("usr/lib/aarch64-linux-gnu/dri/kgsl_dri.so"),
    );
    sync_dir_best_effort(&paths.target);
    sync_dir_best_effort(base);

    // 10. Drop the parked tree only after the new target + marker prove out.
    if moved_to_previous {
        let _ = fs::remove_dir_all(&paths.previous);
    }
    Ok(())
}

/// Production promotion entry point (staging must already carry the
/// current internal identity; the Android wrapper writes it post-extract).
pub fn promote_staged(base: &Path, version: &str, sha256: &str) -> anyhow::Result<()> {
    promote_with_validator(base, version, sha256, |p| {
        validate_layer_dir(p, version, sha256)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "26.3.0-test";
    const S: &str = "abc123";

    #[cfg(unix)]
    fn make_soname(link: &Path, target: &str) {
        use std::os::unix::fs::symlink;
        let _ = fs::remove_file(link);
        symlink(target, link).unwrap();
    }

    #[cfg(not(unix))]
    fn make_soname(link: &Path, target: &str) {
        // Windows CI lacks symlink privilege: materialize a copy, which
        // validation tolerates as a regular file.
        let sibling = link.parent().unwrap().join(target);
        let bytes = fs::read(&sibling).unwrap_or_else(|_| b"fake-so".to_vec());
        let _ = fs::remove_file(link);
        fs::write(link, bytes).unwrap();
    }

    fn valid_tree(base: &Path, root_name: &str) {
        let root = base.join(root_name);
        for rel in REQUIRED_REGULAR_FILES
            .iter()
            .chain(REQUIRED_DIRS.iter())
            .chain(REQUIRED_SONAME_LINKS.iter().map(|(l, _)| l))
        {
            // SONAME entries are created as links below.
            if REQUIRED_SONAME_LINKS.iter().any(|(l, _)| l == rel) {
                continue;
            }
            // The pinned archive stores kgsl_dri.so as an in-layer symlink
            // (kgsl_dri.so -> libdril_dri.so); materialize that shape here.
            if *rel == "usr/lib/aarch64-linux-gnu/dri/kgsl_dri.so" {
                let dri = root.join("usr/lib/aarch64-linux-gnu/dri");
                fs::create_dir_all(&dri).unwrap();
                fs::write(dri.join("libdril_dri.so"), b"fake-dri").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::symlink;
                    let _ = fs::remove_file(dri.join("kgsl_dri.so"));
                    symlink("libdril_dri.so", dri.join("kgsl_dri.so")).unwrap();
                }
                #[cfg(not(unix))]
                {
                    fs::write(dri.join("kgsl_dri.so"), b"fake-dri").unwrap();
                }
                continue;
            }
            let p = root.join(rel);
            if rel.ends_with(".so")
                || rel.ends_with(".so.0.0.0")
                || rel.ends_with(".so.1.0.0")
                || rel.contains("kgsl_dri")
                || rel.contains("libgallium")
                || rel.contains("libvulkan")
            {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, b"fake-so").unwrap();
            } else {
                fs::create_dir_all(&p).unwrap();
            }
        }
        for (link, target) in REQUIRED_SONAME_LINKS {
            let lp = root.join(link);
            let _ = fs::remove_file(&lp);
            make_soname(&lp, target);
        }
        fs::write(
            root.join("usr/lib/aarch64-linux-gnu/libgallium-26.3.0-devel.so"),
            b"fake-so",
        )
        .unwrap();
        fs::write(
            root.join("usr/lib/aarch64-linux-gnu/gbm/dri_gbm.so"),
            b"backend",
        )
        .unwrap();
        fs::write(
            root.join("usr/share/vulkan/icd.d/freedreno_icd.aarch64.json"),
            r#"{"ICD": {"library_path": "libvulkan_freedreno.so"}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("usr/share/drirc.d")).unwrap();
        // Test trees carry the test pin's internal identity.
        write_identity(&root, V, S).unwrap();
    }

    #[test]
    fn validation_accepts_complete_tree() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        validate_layer_dir(&t.path().join("mesa-kgsl-layer"), V, S).unwrap();
    }

    #[test]
    fn a_layer_with_its_own_video_driver_replaces_the_separate_ones() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        let root = t.path().join("mesa-kgsl-layer");
        assert!(!is_complete_driver(&root));
        fs::write(root.join(VIDEO_DRIVER_REL), b"driver").unwrap();
        assert!(is_complete_driver(&root));
        validate_layer_dir(&root, V, S).unwrap();
    }

    #[test]
    fn validation_rejects_foreign_identity() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        let root = t.path().join("mesa-kgsl-layer");
        // Wrong version and wrong SHA are both rejected despite valid
        // structure: an old pin must never validate as the current one.
        fs::write(root.join(IDENTITY_REL), identity_content("99.9", S)).unwrap();
        assert!(validate_layer_dir(&root, V, S).is_err());
        fs::write(
            root.join(IDENTITY_REL),
            identity_content(V, "0".repeat(64).as_str()),
        )
        .unwrap();
        assert!(validate_layer_dir(&root, V, S).is_err());
        fs::remove_file(root.join(IDENTITY_REL)).unwrap();
        assert!(validate_layer_dir(&root, V, S).is_err());
        // Restoring the right identity validates again.
        write_identity(&root, V, S).unwrap();
        validate_layer_dir(&root, V, S).unwrap();
    }

    #[test]
    fn validation_accepts_in_layer_symlinked_dri_driver() {
        // Proven on-device: kgsl_dri.so -> libdril_dri.so in the pinned
        // archive. A strict regular-file requirement breaks the working
        // layer; in-layer symlinks must validate.
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        let kgsl = t
            .path()
            .join("mesa-kgsl-layer/usr/lib/aarch64-linux-gnu/dri/kgsl_dri.so");
        assert!(kgsl.exists());
        validate_layer_dir(&t.path().join("mesa-kgsl-layer"), V, S).unwrap();
        // An escaping symlink must still be rejected.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            fs::remove_file(&kgsl).unwrap();
            symlink("/etc/passwd", &kgsl).unwrap();
            assert!(validate_layer_dir(&t.path().join("mesa-kgsl-layer"), V, S).is_err());
        }
    }

    #[test]
    fn validation_rejects_missing_critical_file() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        fs::remove_file(
            t.path()
                .join("mesa-kgsl-layer/usr/lib/aarch64-linux-gnu/libgbm.so.1.0.0"),
        )
        .unwrap();
        assert!(validate_layer_dir(&t.path().join("mesa-kgsl-layer"), V, S).is_err());
    }

    #[test]
    fn validation_needs_exactly_one_gallium_of_any_version() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        let layer = t.path().join("mesa-kgsl-layer");
        let lib = layer.join(LAYER_LIB_REL);
        assert_eq!(
            gallium_library(&layer).unwrap(),
            "libgallium-26.3.0-devel.so"
        );

        // A newer Mesa build names its core differently and still validates.
        fs::rename(
            lib.join("libgallium-26.3.0-devel.so"),
            lib.join("libgallium-26.4.0-devel.so"),
        )
        .unwrap();
        assert!(validate_layer_dir(&layer, V, S).is_ok());
        assert_eq!(
            gallium_library(&layer).unwrap(),
            "libgallium-26.4.0-devel.so"
        );

        fs::write(lib.join("libgallium-26.3.0-devel.so"), b"fake-so").unwrap();
        assert!(validate_layer_dir(&layer, V, S).is_err());
        fs::remove_file(lib.join("libgallium-26.3.0-devel.so")).unwrap();
        fs::remove_file(lib.join("libgallium-26.4.0-devel.so")).unwrap();
        assert!(validate_layer_dir(&layer, V, S).is_err());
    }

    #[test]
    fn validation_rejects_broken_soname() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        let link = t
            .path()
            .join("mesa-kgsl-layer/usr/lib/aarch64-linux-gnu/libEGL_mesa.so.0");
        fs::remove_file(&link).unwrap();
        #[cfg(unix)]
        {
            make_soname(&link, "libEGL_mesa.so.9.9.9");
        }
        // On Windows symlinks are materialized as copies (tolerated), so a
        // missing SONAME is the meaningful failure there.
        assert!(validate_layer_dir(&t.path().join("mesa-kgsl-layer"), V, S).is_err());
    }

    #[test]
    fn validation_rejects_empty_gbm_and_missing_icd() {
        let t = tempfile::tempdir().unwrap();
        valid_tree(t.path(), "mesa-kgsl-layer");
        fs::remove_file(
            t.path()
                .join("mesa-kgsl-layer/usr/lib/aarch64-linux-gnu/gbm/dri_gbm.so"),
        )
        .unwrap();
        assert!(validate_layer_dir(&t.path().join("mesa-kgsl-layer"), V, S).is_err());
        valid_tree(t.path(), "mesa-kgsl-layer2");
        fs::remove_file(
            t.path()
                .join("mesa-kgsl-layer2/usr/share/vulkan/icd.d/freedreno_icd.aarch64.json"),
        )
        .unwrap();
        assert!(validate_layer_dir(&t.path().join("mesa-kgsl-layer2"), V, S).is_err());
    }

    #[test]
    fn only_drivers_that_share_compressed_buffers_are_offered_them() {
        let dir = tempfile::tempdir().unwrap();
        let driver = || compressed_buffer_driver(dir.path());
        assert_eq!(compressed_buffer_driver(&dir.path().join("missing")), None);
        for older in [
            "libgallium-26.3.0-devel.so",
            "libgallium-27.0.0-arch1.93.4.so",
            "libgallium-27.0.0-portal20261224.so",
            "libEGL_mesa.so.0.0.0",
        ] {
            fs::write(dir.path().join(older), b"").unwrap();
            assert_eq!(driver(), None, "{older}");
        }
        for newer in [
            "libgallium-27.0.0-portal20261225.so",
            "libgallium-27.1.0-portal20270301.so",
        ] {
            fs::write(dir.path().join(newer), b"").unwrap();
            assert_eq!(driver().as_deref(), Some(newer));
        }
    }
}
