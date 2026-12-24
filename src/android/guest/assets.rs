//! Writing Portal's own files into a Linux system: whole or not at all, and
//! only when they changed.

use super::payload::GuestPayload;
use anyhow::Context;
use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process,
    time::{SystemTime, UNIX_EPOCH},
};

/// `systemctl` for guests, which have no systemd: user services in every
/// session and, through sudo, system services. `systemd-run` keeps its timers
/// with it.
const PORTAL_SYSTEMCTL: &str = include_str!("../../../assets/portal-systemctl.py");

const PYTHON_MODULES: &str = "usr/local/lib/portal/python";

pub(super) fn normalize_guest_text(contents: &str) -> String {
    // The Android build often runs from a Windows checkout. Keep generated
    // guest text deterministic even when Git has materialized an asset with
    // CRLF line endings.
    contents.replace("\r\n", "\n").replace('\r', "\n")
}

/// Keep current Portal-owned assets in place across restarts. A mode mismatch,
/// incomplete write or change in the APK still restages the file atomically.
pub(super) fn sync_guest_asset(path: &Path, contents: &[u8], mode: u32) -> anyhow::Result<bool> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.len() == contents.len() as u64
            && metadata.permissions().mode() & 0o7777 == mode
    }) && fs::read(path).is_ok_and(|current| current == contents)
    {
        return Ok(false);
    }

    let parent = path
        .parent()
        .context("Guest asset has no parent directory")?;
    fs::create_dir_all(parent)?;
    // Concurrent readers must always see a complete file. In particular,
    // PATH lookup must never skip kwin_wayland while it is being refreshed.
    let mut temporary = tempfile::Builder::new()
        .prefix(".portal-asset-")
        .tempfile_in(parent)?;
    temporary.write_all(contents)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    temporary.as_file().sync_all()?;
    // Close the writable descriptor before publishing the executable.
    temporary.into_temp_path().persist(path)?;
    Ok(true)
}

pub(super) fn write_systemctl(fs_root: &Path, command: &str) {
    write_python(fs_root, command, "portal_systemctl", PORTAL_SYSTEMCTL);
}

/// Install a Python command: a stub that imports the program, so Python keeps
/// its bytecode instead of compiling the source at every start. For the
/// `systemctl` stand-in that is a third of a call's time and 6 MB a process.
pub(super) fn write_python(fs_root: &Path, command: &str, module: &str, source: &str) {
    sync_guest_asset(
        &fs_root.join(format!("{PYTHON_MODULES}/{module}.py")),
        normalize_guest_text(source).as_bytes(),
        0o644,
    )
    .expect("Failed to install Python program");
    write_executable(
        &fs_root.join(command),
        &format!(
            "#!/usr/bin/python3 -I\nimport sys\nsys.path.append(\"/{PYTHON_MODULES}\")\n\
             from {module} import main\nsys.exit(main())\n"
        ),
    );
}

pub(super) fn write_executable(path: &Path, contents: &str) {
    // A guest kernel interprets the shebang literally: normalize Windows
    // line endings before comparing or installing the script.
    let contents = normalize_guest_text(contents);
    sync_guest_asset(path, contents.as_bytes(), 0o755)
        .expect("Failed to install executable script");
    // PRoot's fake-root extension gives a `.proot-meta-file.<name>.meta`
    // sidecar precedence over the host mode for access()/exec. A stale
    // non-executable record can send PATH lookup past this wrapper, so remove
    // the destination sidecar even when the host file is current.
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let sidecar = parent.join(format!(".proot-meta-file.{}.meta", name.to_string_lossy()));
        let _ = fs::remove_file(sidecar);
    }
}

pub(super) fn write_guest_binary(path: &Path, contents: &[u8]) {
    if sync_guest_asset(path, contents, 0o755).expect("Failed to install guest binary") {
        if let Some(parent) = path.parent() {
            crate::core::mesa_layer::sync_dir_best_effort(parent);
        }
    }
}

pub(super) fn write_guest_binary_result(
    path: &Path,
    contents: &(impl GuestPayload + ?Sized),
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("portal-tmp");
    super::payload::write_file(&temporary, contents)?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755))?;
    fs::File::open(&temporary)?.sync_all()?;
    fs::rename(&temporary, path)?;
    if let Some(parent) = path.parent() {
        crate::core::mesa_layer::sync_dir_best_effort(parent);
    }
    Ok(())
}

/// Install a shipped configuration without clobbering a user's later edits.
/// Executable launch/recovery scripts are always refreshed above so upgrades
/// receive fixes, while normal application preferences remain user-owned.
pub(super) fn write_default_file(path: &Path, contents: &str) {
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, normalize_guest_text(contents))
        .expect("Failed to write default guest configuration");
}

/// Launch-time freshness of a payload Portal copies into the guest. Size
/// alone misses same-size rebuilds (two libkwin builds from pinned source
/// matched to the byte count), so each copy carries a stamp of the embedded
/// payload's hash. Hashing the embedded bytes is cheaper than reading the
/// guest copy back on every launch.
pub(super) fn payload_is_current(target: &Path, payload: &(impl GuestPayload + ?Sized)) -> bool {
    fs::metadata(target)
        .map(|m| m.len() == payload.size())
        .unwrap_or(false)
        && fs::read_to_string(payload_stamp_path(target))
            .map(|stamp| stamp == payload.fingerprint())
            .unwrap_or(false)
}

/// Record that `target` now holds `payload` (see `payload_is_current`).
pub(super) fn mark_payload_current(target: &Path, payload: &(impl GuestPayload + ?Sized)) {
    let _ = fs::write(payload_stamp_path(target), payload.fingerprint());
}

pub(super) fn payload_stamp_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.portal-stamp"))
}

pub(super) fn atomic_write_guest_file(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .context("Initial-preferences payload has no parent directory")?;
    fs::create_dir_all(parent).context("Could not create initial-preferences directory")?;
    let parent_metadata =
        fs::symlink_metadata(parent).context("Could not inspect initial-preferences directory")?;
    anyhow::ensure!(
        parent_metadata.is_dir() && !parent_metadata.file_type().is_symlink(),
        "Initial-preferences directory is not a real directory"
    );
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = parent.join(format!(
        ".initial-preferences-{}-{nonce}.tmp",
        process::id()
    ));
    let write_result = (|| -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .context("Could not create staged initial-preferences payload")?;
        file.write_all(bytes)
            .context("Could not write staged initial-preferences payload")?;
        file.sync_all()
            .context("Could not sync staged initial-preferences payload")?;
        drop(file);
        fs::rename(&temporary, path).context("Could not commit initial-preferences payload")?;
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .context("Could not sync initial-preferences directory")?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

pub(super) fn remove_guest_file(path: &Path, required: bool) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "Refusing to remove a non-regular initial-preferences file"
            );
            fs::remove_file(path).context("Could not remove initial-preferences file")
        }
        Err(error) if error.kind() == ErrorKind::NotFound && !required => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Err(error).context("Required initial-preferences file is missing")
        }
        Err(error) => Err(error).context("Could not inspect initial-preferences file"),
    }
}
