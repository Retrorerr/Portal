//! Portal's builds of KWin, Xwayland, Qt Wayland and other libraries, kept
//! beside the distribution's own and chosen per launch.

use super::{
    assets::{
        mark_payload_current, normalize_guest_text, payload_is_current, payload_stamp_path,
        write_guest_binary_result,
    },
    payload::{compressed_payload, CompressedPayload, GuestPayload},
};
use crate::android::diagnostics;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
};

const CRASH_HANDLER_BINARY: &[u8] =
    include_bytes!("../../../assets/guest-arm64/localdesktop-crash-handler.so");

const CRASH_HANDLER_SOURCE: &str = include_str!("../../../assets/localdesktop-crash-handler.c");

pub(super) const KWIN_LIBRARY: CompressedPayload =
    compressed_payload!("kwin-debian-arm64/libkwin.so.6.3.6");

/// Project Anland unified KWin library: on-device build of Debian KWin 6.3.6
/// with the Anland backend plus the Portal Touchpad port (NaturalScroll /
/// ScrollFactor over D-Bus + kcminputrc, Finger source, axis-stop). Served
/// ONLY to Anland GPU sessions from `/usr/local/lib/portal-anland` so the
/// QPainter overlay path is untouched; the stock distro libkwin is never
/// modified. Synced idempotently on every launch (restart/reinstall persist).
pub(super) const KWIN_ANLAND_LIBRARY: CompressedPayload =
    compressed_payload!("kwin-anland-arm64/libkwin.so.6.3.6");

/// Matching `kwin_wayland` executable for Debian Anland sessions, linking
/// Portal's patched built-in effects (such as Dual Kawase blur caching/pacing).
const KWIN_ANLAND_BINARY: CompressedPayload = compressed_payload!("kwin-anland-arm64/kwin_wayland");

/// Portal's default XWayland: pinned lfdevs 461772ae (2:24.1.6-91) plus
/// Portal 0006 and 0007 (package 2:24.1.6-91portal3). 0006 stops the KGSL
/// stale frame-callback recovery leaking a window-sized buffer each time it
/// fires (fullscreen DXVK games leaked GBs and Android killed the app); 0007
/// presents depth-24 windows opaque, so software GL (llvmpipe, e.g. in
/// Flatpak sandboxes) no longer shows as a blank window. Served
/// from `/usr/local/lib/portal-xwayland-default`; `/usr/bin/Xwayland` stays
/// stock and the wrapper falls back to it on any staging problem. Pins:
/// `assets/xwayland-portal/SHA256SUMS`.
const XWAYLAND_PORTAL_BINARY: CompressedPayload = compressed_payload!("xwayland-portal/Xwayland");

/// Portal's KPackage: Debian kf6-kpackage 6.13.0-1 plus
/// `patches/kpackage/0001`, which stops Update jobs (every KDE Store
/// install) running on the caller's thread. Without it System Settings
/// freezes until a global theme's dependencies are all installed. Staged
/// in `/usr/local/lib/portal-kpackage` and bound over the stock library
/// only while that is the exact stock build it replaces, so a Debian
/// update always wins. Pins: `assets/kpackage-portal/SHA256SUMS`.
const KPACKAGE_OVERLAY: LibraryOverlay = LibraryOverlay {
    tag: "kpackage",
    payload: include_bytes!("../../../assets/kpackage-portal/libKF6Package.so.6.13.0"),
    dir: "usr/local/lib/portal-kpackage",
    file: "libKF6Package.so.6.13.0",
    stock: "usr/lib/aarch64-linux-gnu/libKF6Package.so.6.13.0",
    // libkf6package6 6.13.0-1 arm64.
    stock_sha256: "78b27bfb16e4862212c02705e35877ec2d150a097e1cc505e3275ad5116b09e1",
    abi_guards: &[],
};

/// Portal's KIconThemes: Debian kf6-kiconthemes 6.13.0-2 plus
/// `patches/kiconthemes/0001`, which lists icon themes in linear time and
/// without a stat(2) per entry. Discover lists the whole theme on its GUI
/// thread the first time it shows an app, and froze for a minute or more
/// with a large theme. Pins: `assets/kiconthemes-portal/SHA256SUMS`.
const KICONTHEMES_OVERLAY: LibraryOverlay = LibraryOverlay {
    tag: "kiconthemes",
    payload: include_bytes!("../../../assets/kiconthemes-portal/libKF6IconThemes.so.6.13.0"),
    dir: "usr/local/lib/portal-kiconthemes",
    file: "libKF6IconThemes.so.6.13.0",
    stock: "usr/lib/aarch64-linux-gnu/libKF6IconThemes.so.6.13.0",
    // libkf6iconthemes6 6.13.0-2 arm64.
    stock_sha256: "34e751932d5c0f1a683adb2e4972efb7110a07948365a736464dc436d8a0a058",
    abi_guards: &[],
};

/// Native Qt Wayland fixes: pre-surface fractional scaling and input burst
/// compression. Source and build recipe: patches/qtwayland/6.8.2.
const QT_WAYLAND_OVERLAY: LibraryOverlay = LibraryOverlay {
    tag: "qt6-wayland",
    payload: include_bytes!("../../../assets/qtwayland-portal/libQt6WaylandClient.so.6.8.2"),
    dir: "usr/local/lib/portal-qtwayland",
    file: "libQt6WaylandClient.so.6.8.2",
    stock: "usr/lib/aarch64-linux-gnu/libQt6WaylandClient.so.6.8.2",
    stock_sha256: "34bdb39906f0fb30e05cb8f9b2408a2e73c0be7b52f52d450ed4a0ce1962bbb0",
    abi_guards: &[(
        "usr/lib/aarch64-linux-gnu/libQt6Core.so.6.8.2",
        "22fe5be5ca8e7bcac0d4703282aca363da27257e4cc59020cb7b8b110431eae1",
    )],
};

const LIBRARY_OVERLAYS: [LibraryOverlay; 3] =
    [KPACKAGE_OVERLAY, KICONTHEMES_OVERLAY, QT_WAYLAND_OVERLAY];

/// Portal's GLEW: Debian glew 2.2.0-4 plus `patches/glew/0001`, so
/// glewInit() no longer fails on a context made current through EGL. SDL2
/// runs on native Wayland here, where Debian's GLX-only GLEW gave every
/// GLEW game (HyperRogue and ~50 other packages) a black window. Unlike the
/// binds above it must also cover a package installed mid-session (Discover,
/// then Launch), so it goes on the library path instead:
/// `/etc/ld.so.conf.d/00-portal-glew.conf` lists its directory ahead of the
/// multiarch one, and every package install re-runs ldconfig. Same SONAME
/// and upstream version as Debian's. Pins: `assets/glew-portal/SHA256SUMS`.
const GLEW_LIBRARY: &[u8] = include_bytes!("../../../assets/glew-portal/libGLEW.so.2.2.0");

const GLEW_DIR: &str = "usr/local/lib/portal-glew";

const GLEW_FILE: &str = "libGLEW.so.2.2.0";

const GLEW_LD_CONF: &str = "etc/ld.so.conf.d/00-portal-glew.conf";

/// Stock Debian trixie arm64 xinput (diagnostic tool for the XI2 proof;
/// same overlay staging, never in the default loader path).
const XWAYLAND_XINPUT_BINARY: &[u8] = include_bytes!("../../../assets/xwayland-portal/xinput");

/// Project Anland load-time stub: satisfies the lfdevs kwin_wayland binary's
/// AnlandBackend reference when QPainter sessions run the overlay libkwin
/// (which has no Anland backend). Preloaded ONLY in QPainter mode; traps if
/// ever called. Recipe: `assets/guest-arm64/anland-stub-recipe.txt`.
/// A unified overlay build (single libkwin with Anland backend + damage fix)
/// will retire this stub.
const ANLAND_STUB_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/libanland-stub.so");

/// Project Anland DRM render-device shim: fakes the open()+version probe so
/// KWin's Anland backend initializes OpenGL on devices where the app sandbox
/// cannot open /dev/dri/renderD128. Preloaded ONLY in Anland sessions.
/// Source: `assets/guest-arm64/drmshim.c` (recipe: `drmshim-recipe.txt`).
pub(super) const DRMSHIM_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/drmshim.so");

/// Project Anland damage hint: forwards KWin's own repaint requests to the
/// host so self-driven animations present at full rate without input.
/// Optional (a missing hint only restores heartbeat pacing); preloaded ONLY
/// in Anland sessions. Source: `assets/guest-arm64/anland-damage.c`.
const ANLAND_DAMAGE_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/anland-damage.so");

/// Vulkan for layers from before the driver had one source: their turnip plus
/// the KGSL zero-timeout poll fix (polls used to wait for GPU idle, capping
/// WebGPU). Bound over the layer's copy by `anland::session_binds`. Source:
/// `assets/mesa-turnip/README.md`.
const TURNIP_BINARY: CompressedPayload = compressed_payload!("mesa-turnip/libvulkan_freedreno.so");

pub const TURNIP_FILE: &str = "portal-turnip/libvulkan_freedreno.so";

/// A Debian library Portal ships rebuilt with a fix. Staged in `dir` and
/// bound over `stock` only while that is the exact build it replaces, so a
/// Debian update always wins.
struct LibraryOverlay {
    tag: &'static str,
    payload: &'static [u8],
    dir: &'static str,
    file: &'static str,
    stock: &'static str,
    stock_sha256: &'static str,
    abi_guards: &'static [(&'static str, &'static str)],
}

pub(super) fn sync_crash_handler(fs_root: &Path) -> anyhow::Result<()> {
    // All builds need the socket fstat fix in this existing library. A
    // nested gdb frequently dies before it can attach under Android's PRoot;
    // this preload still records the fault PC/LR/SP, loader maps and a
    // best-effort glibc backtrace from inside KWin.
    let crash_handler_source = fs_root.join("usr/local/lib/localdesktop-crash-handler.c");
    if let Some(parent) = crash_handler_source.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        &crash_handler_source,
        normalize_guest_text(CRASH_HANDLER_SOURCE),
    )?;
    fs::set_permissions(&crash_handler_source, fs::Permissions::from_mode(0o644))?;

    let handler = fs_root.join("usr/local/lib/localdesktop-crash-handler.so");
    let temporary = handler.with_extension("so.tmp");
    fs::write(&temporary, CRASH_HANDLER_BINARY)?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755))?;
    fs::rename(&temporary, &handler)?;
    diagnostics::guest_event(
        "guest-support",
        "installed bundled ARM64 glibc socket-stat shim",
    );
    Ok(())
}

/// Install Portal's ABI-matched Debian KWin overlay and migrate the
/// pre-Anland layout. Runs on every provisioning pass AND every session
/// launch (via `sync_session_runtime_files`), so existing runtimes converge
/// without re-provisioning.
///
/// Project Anland layout: the overlay lives in `/usr/local/lib/portal` (NOT
/// `/usr/local/lib`) so it can never shadow the distro libkwin through the
/// default loader path. The kwin wrapper adds the portal dir to
/// LD_LIBRARY_PATH only for QPainter sessions; Anland sessions resolve the
/// unified Anland libkwin from `/usr/local/lib/portal-anland`
/// (see `sync_kwin_anland_overlay`).
pub(super) fn sync_kwin_overlay(fs_root: &Path) {
    let kwin_dir = fs_root.join("usr/local/lib/portal");
    let _ = fs::create_dir_all(&kwin_dir);
    // Project Anland DRM shim for Anland sessions (see DRMSHIM_BINARY).
    // Pure libc preload; required on both Debian and Arch.
    let shim_path = kwin_dir.join("drmshim.so");
    if !payload_is_current(&shim_path, DRMSHIM_BINARY) {
        let shim_tmp = shim_path.with_extension("so.tmp");
        if super::payload::write_file(&shim_tmp, DRMSHIM_BINARY).is_ok() {
            let _ = fs::set_permissions(&shim_tmp, fs::Permissions::from_mode(0o755));
            if fs::rename(&shim_tmp, &shim_path).is_ok() {
                mark_payload_current(&shim_path, DRMSHIM_BINARY);
            }
        }
    }
    if !crate::core::config::active_distro().uses_apk_binary_overlays() {
        // Arch ships native KWin (with Anland backend, idle-inhibit, damage
        // hints and touchpad support), native XWayland and native Mesa in its
        // [portal] pacman repository. Never drop Debian shared objects there.
        return;
    }
    let kwin_library = kwin_dir.join("libkwin.so.6.3.6");
    if !payload_is_current(&kwin_library, &KWIN_LIBRARY) {
        let kwin_temporary = kwin_library.with_extension("6.3.6.tmp");
        if super::payload::write_file(&kwin_temporary, &KWIN_LIBRARY).is_ok() {
            let _ = fs::set_permissions(&kwin_temporary, fs::Permissions::from_mode(0o755));
            if fs::rename(&kwin_temporary, &kwin_library).is_ok() {
                mark_payload_current(&kwin_library, &KWIN_LIBRARY);
            }
        }
    }
    // Repair the soname chain even when the binary itself is already the
    // expected size. A process death after the binary rename must not leave a
    // same-size library with missing links and a permanently failed retry.
    for (link, target) in [
        ("libkwin.so.6", "libkwin.so.6.3.6"),
        ("libkwin.so", "libkwin.so.6"),
    ] {
        let path = kwin_dir.join(link);
        let tmp = kwin_dir.join(format!("{link}.tmp"));
        let _ = fs::remove_file(&tmp);
        if symlink(target, &tmp).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
    // Migration: remove pre-Anland overlay links that shadowed libkwin.so.6
    // from the default loader path. Only our overlay ever lived at these
    // paths (the distro libkwin lives under /usr/lib).
    for legacy in ["libkwin.so.6.3.6", "libkwin.so.6", "libkwin.so"] {
        let path = fs_root.join("usr/local/lib").join(legacy);
        if path.is_symlink() || path.is_file() {
            let _ = fs::remove_file(&path);
        }
    }
    // Project Anland load-time stub for QPainter sessions (see ANLAND_STUB_BINARY).
    let stub_path = kwin_dir.join("libanland-stub.so");
    if !payload_is_current(&stub_path, ANLAND_STUB_BINARY) {
        let stub_tmp = stub_path.with_extension("so.tmp");
        if super::payload::write_file(&stub_tmp, ANLAND_STUB_BINARY).is_ok() {
            let _ = fs::set_permissions(&stub_tmp, fs::Permissions::from_mode(0o755));
            if fs::rename(&stub_tmp, &stub_path).is_ok() {
                mark_payload_current(&stub_path, ANLAND_STUB_BINARY);
            }
        }
    }
    // Patched turnip (see TURNIP_BINARY). Optional: without it the layer's
    // own turnip is bound.
    let turnip_path = Path::new(crate::core::config::APP_FILES_ROOT).join(TURNIP_FILE);
    if !payload_is_current(&turnip_path, &TURNIP_BINARY) {
        match write_guest_binary_result(&turnip_path, &TURNIP_BINARY) {
            Ok(()) => mark_payload_current(&turnip_path, &TURNIP_BINARY),
            Err(error) => log::warn!("patched turnip not installed: {error:#}"),
        }
    }
    // Project Anland damage hint (see ANLAND_DAMAGE_BINARY). Content-compared:
    // it is tiny, and a same-size rebuild must still replace it.
    let damage_path = kwin_dir.join("anland-damage.so");
    let damage_fresh = fs::read(&damage_path)
        .map(|bytes| bytes == ANLAND_DAMAGE_BINARY)
        .unwrap_or(false);
    if !damage_fresh {
        let damage_tmp = damage_path.with_extension("so.tmp");
        if fs::write(&damage_tmp, ANLAND_DAMAGE_BINARY).is_ok() {
            let _ = fs::set_permissions(&damage_tmp, fs::Permissions::from_mode(0o755));
            let _ = fs::rename(&damage_tmp, &damage_path);
        }
    }
    // Project Anland unified KWin library (Anland backend + Portal Touchpad).
    // Served from its own dir so the QPainter overlay above is never shadowed.
    sync_kwin_anland_overlay(fs_root);
    // Portal XWayland and the xinput diagnostic (own dirs, stock fallback).
    sync_xwayland_overlay(fs_root);
    sync_library_overlays(fs_root);
    sync_glew_library(fs_root);
}

/// Stage Portal's rebuilt Debian libraries (see `LibraryOverlay`). Inert by
/// themselves: `library_overlay_binds` decides per launch whether each one
/// replaces the stock library.
fn sync_library_overlays(fs_root: &Path) {
    for overlay in &LIBRARY_OVERLAYS {
        stage_library(&fs_root.join(overlay.dir), overlay.file, overlay.payload);
    }
    let notice = fs_root.join("usr/share/doc/portal-qtwayland");
    if fs::create_dir_all(&notice).is_ok() {
        let _ = fs::write(
            notice.join("README.md"),
            include_str!("../../../assets/qtwayland-portal/README.md"),
        );
    }
}

/// Write `payload` to `dir/file` unless it is already there.
fn stage_library(dir: &Path, file: &str, payload: &[u8]) -> bool {
    let target = dir.join(file);
    if payload_is_current(&target, payload) {
        return true;
    }
    let _ = fs::create_dir_all(dir);
    // Never write over the file in place: running apps have it mapped.
    let tmp = dir.join(format!("{file}.tmp"));
    if super::payload::write_file(&tmp, payload).is_ok() {
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
        if fs::rename(&tmp, &target).is_ok() {
            mark_payload_current(&target, payload);
            return true;
        }
    }
    false
}

/// Stage Portal's GLEW (see `GLEW_LIBRARY`) and put its directory on the
/// library path. portal-system-services runs ldconfig when the cache is
/// older than either.
fn sync_glew_library(fs_root: &Path) {
    if !stage_library(&fs_root.join(GLEW_DIR), GLEW_FILE, GLEW_LIBRARY) {
        return;
    }
    let conf = fs_root.join(GLEW_LD_CONF);
    let wanted = format!("/{GLEW_DIR}\n");
    if fs::read_to_string(&conf).ok().as_deref() != Some(wanted.as_str()) {
        let _ = fs::write(&conf, wanted);
    }
}

/// Bind each of Portal's rebuilt libraries over the stock one when the guest
/// still has the exact Debian build it was made from. Any other version (an
/// update, a user rebuild) is left alone.
pub(super) fn library_overlay_binds(fs_root: &Path) -> Vec<crate::core::runtime::BindMount> {
    if !crate::core::config::active_distro().uses_apk_binary_overlays() {
        return Vec::new();
    }
    use sha2::{Digest, Sha256};

    let mut binds = Vec::new();
    for overlay in &LIBRARY_OVERLAYS {
        let tag = overlay.tag;
        let staged = fs_root.join(overlay.dir).join(overlay.file);
        if !payload_is_current(&staged, overlay.payload) {
            log::warn!("{tag}: Portal library not staged; using stock");
            continue;
        }
        let stock = match fs::read(fs_root.join(overlay.stock)) {
            Ok(bytes) => format!("{:x}", Sha256::digest(&bytes)),
            Err(error) => {
                log::info!("{tag}: stock library absent ({error}); using guest's own");
                continue;
            }
        };
        if stock != overlay.stock_sha256 {
            log::info!("{tag}: stock library is not the Debian build it replaces ({stock}); using it as is");
            continue;
        }
        if !overlay
            .abi_guards
            .iter()
            .all(|(path, digest)| crate::core::guest_compat::library_matches(fs_root, path, digest))
        {
            log::info!("{tag}: dependency ABI changed; using the guest's own library");
            continue;
        }
        binds.push(crate::core::runtime::BindMount::new(
            staged,
            format!("/{}", overlay.stock),
        ));
    }
    binds
}

/// Install Portal's Anland-unified KWin library for GPU sessions. Runs on
/// every provisioning pass AND every session launch (via
/// `sync_session_runtime_files`), so existing runtimes converge without
/// re-provisioning and the setting survives restarts and reinstalls.
///
/// Layout: `/usr/local/lib/portal-anland` (NOT `/usr/local/lib/portal`, NOT
/// `/usr/lib`) so neither the QPainter overlay nor the distro libkwin is
/// shadowed. The kwin wrapper puts this dir first on LD_LIBRARY_PATH only
/// for Anland sessions; the AnlandBackend symbol resolves from the unified
/// lib, so the load-time stub must never be preloaded there.
fn sync_kwin_anland_overlay(fs_root: &Path) {
    if let Err(error) = sync_kwin_anland_overlay_inner(fs_root, false) {
        log::warn!("Could not refresh Anland KWin overlay: {error:#}");
    }
}

/// Strict variant used by the explicit migration. Normal launch only needs a
/// cheap size check, but an intentional repair must replace same-size
/// corruption instead of merely reporting it during final validation.
pub(super) fn sync_kwin_anland_overlay_for_repair(fs_root: &Path) -> anyhow::Result<()> {
    sync_kwin_anland_overlay_inner(fs_root, true)
}

fn sync_kwin_anland_overlay_inner(fs_root: &Path, verify_bytes: bool) -> anyhow::Result<()> {
    let kwin_dir = fs_root.join("usr/local/lib/portal-anland");
    fs::create_dir_all(&kwin_dir)?;
    let kwin_library = kwin_dir.join("libkwin.so.6.3.6");
    let fresh = if verify_bytes {
        KWIN_ANLAND_LIBRARY.matches_file(&kwin_library)
    } else {
        payload_is_current(&kwin_library, &KWIN_ANLAND_LIBRARY)
    };
    if !fresh {
        write_guest_binary_result(&kwin_library, &KWIN_ANLAND_LIBRARY)?;
        mark_payload_current(&kwin_library, &KWIN_ANLAND_LIBRARY);
    }
    let kwin_binary = kwin_dir.join("kwin_wayland");
    let binary_fresh = if verify_bytes {
        KWIN_ANLAND_BINARY.matches_file(&kwin_binary)
    } else {
        payload_is_current(&kwin_binary, &KWIN_ANLAND_BINARY)
    };
    if !binary_fresh {
        let tmp = kwin_dir.join("kwin_wayland.tmp");
        super::payload::write_file(&tmp, &KWIN_ANLAND_BINARY)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
        fs::rename(&tmp, &kwin_binary)?;
        if let Some(parent) = kwin_binary.parent() {
            crate::core::mesa_layer::sync_dir_best_effort(parent);
        }
        mark_payload_current(&kwin_binary, &KWIN_ANLAND_BINARY);
    }
    // Atomic symlink swap (temp + rename): KWin must never observe a
    // half-deployed soname chain if a launch races a previous update. This
    // also repairs links after a process death following the library rename.
    for (link, target) in [
        ("libkwin.so.6", "libkwin.so.6.3.6"),
        ("libkwin.so", "libkwin.so.6"),
    ] {
        let path = kwin_dir.join(link);
        let tmp = kwin_dir.join(format!("{link}.tmp"));
        let link_is_valid = fs::read_link(&path).ok().as_deref() == Some(Path::new(target));
        if !link_is_valid {
            match fs::remove_file(&tmp) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            symlink(target, &tmp)?;
            fs::rename(&tmp, &path)?;
            if let Some(parent) = path.parent() {
                crate::core::mesa_layer::sync_dir_best_effort(parent);
            }
        }
    }
    Ok(())
}

/// Stage Portal's default XWayland into `/usr/local/lib/portal-xwayland-default`
/// and the xinput diagnostic into `/usr/local/lib/portal-xwayland`, and
/// remove the retired 0005 touchpad-source candidate build that older
/// versions staged beside it (NOT `/usr/bin`, NOT the default loader
/// path). Runs on every provisioning pass AND every session launch, so
/// existing runtimes converge without re-provisioning.
///
/// Staging is inert by itself: the KWin wrapper only puts a dir on PATH for
/// the selected variant, and it SHA-validates the binary there first
/// (falling back to stock otherwise).
/// Sync is idempotent (size-freshness, atomic temp+rename, 0755) mirroring
/// the KWin overlay above.
fn sync_xwayland_overlay(fs_root: &Path) {
    let retired = fs_root.join("usr/local/lib/portal-xwayland/Xwayland");
    let _ = fs::remove_file(payload_stamp_path(&retired));
    let _ = fs::remove_file(retired);
    let payloads: [(&str, &str, &dyn GuestPayload); 2] = [
        (
            "usr/local/lib/portal-xwayland-default",
            "Xwayland",
            &XWAYLAND_PORTAL_BINARY,
        ),
        (
            "usr/local/lib/portal-xwayland",
            "xinput",
            &XWAYLAND_XINPUT_BINARY,
        ),
    ];
    for (dir, name, payload) in payloads {
        let staging_dir = fs_root.join(dir);
        let _ = fs::create_dir_all(&staging_dir);
        let target = staging_dir.join(name);
        if !payload_is_current(&target, payload) {
            let tmp = staging_dir.join(format!("{name}.tmp"));
            if super::payload::write_file(&tmp, payload).is_ok() {
                let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
                if fs::rename(&tmp, &target).is_ok() {
                    mark_payload_current(&target, payload);
                }
            }
        }
    }
}
