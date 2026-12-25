//! Portal's builds of `KWin`, Xwayland, Qt Wayland and other libraries, kept
//! beside the distribution's own and chosen per launch.

use super::{
    assets::GuestAssets,
    payload::{self, compressed_payload, CompressedPayload},
};
use std::{fs, path::Path};

const KWIN_ANLAND_DIR: &str = "usr/local/lib/portal-anland";

const CRASH_HANDLER_BINARY: &[u8] =
    include_bytes!("../../../assets/guest-arm64/localdesktop-crash-handler.so");

const CRASH_HANDLER_SOURCE: &str = include_str!("../../../assets/localdesktop-crash-handler.c");

pub(super) const KWIN_LIBRARY: CompressedPayload =
    compressed_payload!("kwin-debian-arm64/libkwin.so.6.3.6");

/// Project Anland unified `KWin` library: on-device build of Debian `KWin` 6.3.6
/// with the Anland backend plus the Portal Touchpad port (`NaturalScroll` /
/// `ScrollFactor` over D-Bus + kcminputrc, Finger source, axis-stop). Served
/// ONLY to Anland GPU sessions from `/usr/local/lib/portal-anland` so the
/// `QPainter` overlay path is untouched; the stock distro libkwin is never
/// modified. Synced idempotently on every launch (restart/reinstall persist).
pub(super) const KWIN_ANLAND_LIBRARY: CompressedPayload =
    compressed_payload!("kwin-anland-arm64/libkwin.so.6.3.6");

/// Matching `kwin_wayland` executable for Debian Anland sessions, linking
/// Portal's patched built-in effects (such as Dual Kawase blur caching/pacing).
const KWIN_ANLAND_BINARY: CompressedPayload = compressed_payload!("kwin-anland-arm64/kwin_wayland");

/// Portal's default `XWayland`: pinned lfdevs 461772ae (2:24.1.6-91) plus
/// Portal 0006 and 0007 (package 2:24.1.6-91portal3). 0006 stops the KGSL
/// stale frame-callback recovery leaking a window-sized buffer each time it
/// fires (fullscreen DXVK games leaked GBs and Android killed the app); 0007
/// presents depth-24 windows opaque, so software GL (llvmpipe, e.g. in
/// Flatpak sandboxes) no longer shows as a blank window. Served
/// from `/usr/local/lib/portal-xwayland-default`; `/usr/bin/Xwayland` stays
/// stock and the wrapper falls back to it on any staging problem. Pins:
/// `assets/xwayland-portal/SHA256SUMS`.
const XWAYLAND_PORTAL_BINARY: CompressedPayload = compressed_payload!("xwayland-portal/Xwayland");

/// Portal's `KPackage`: Debian kf6-kpackage 6.13.0-1 plus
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

/// Portal's `KIconThemes`: Debian kf6-kiconthemes 6.13.0-2 plus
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
/// `glewInit()` no longer fails on a context made current through EGL. SDL2
/// runs on native Wayland here, where Debian's GLX-only GLEW gave every
/// GLEW game (`HyperRogue` and ~50 other packages) a black window. Unlike the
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

/// Project Anland load-time stub: satisfies the lfdevs `kwin_wayland` binary's
/// `AnlandBackend` reference when `QPainter` sessions run the overlay libkwin
/// (which has no Anland backend). Preloaded ONLY in `QPainter` mode; traps if
/// ever called. Recipe: `assets/guest-arm64/anland-stub-recipe.txt`.
/// A unified overlay build (single libkwin with Anland backend + damage fix)
/// will retire this stub.
const ANLAND_STUB_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/libanland-stub.so");

/// Project Anland DRM render-device shim: fakes the open()+version probe so
/// `KWin`'s Anland backend initializes OpenGL on devices where the app sandbox
/// cannot open /dev/dri/renderD128. Preloaded ONLY in Anland sessions.
/// Source: `assets/guest-arm64/drmshim.c` (recipe: `drmshim-recipe.txt`).
pub(super) const DRMSHIM_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/drmshim.so");

/// Project Anland damage hint: forwards `KWin`'s own repaint requests to the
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

pub(super) fn sync_crash_handler(assets: &GuestAssets<'_>) {
    // All builds need the socket fstat fix in this existing library. A
    // nested gdb frequently dies before it can attach under Android's PRoot;
    // this preload still records the fault PC/LR/SP, loader maps and a
    // best-effort glibc backtrace from inside KWin.
    assets.text(
        "usr/local/lib/localdesktop-crash-handler.c",
        CRASH_HANDLER_SOURCE,
    );
    assets.binary(
        "usr/local/lib/localdesktop-crash-handler.so",
        CRASH_HANDLER_BINARY,
    );
}

/// Install Portal's ABI-matched Debian `KWin` overlay and migrate the
/// pre-Anland layout. Runs on every provisioning pass AND every session
/// launch (via `sync_session_runtime_files`), so existing runtimes converge
/// without re-provisioning.
///
/// Project Anland layout: the overlay lives in `/usr/local/lib/portal` (NOT
/// `/usr/local/lib`) so it can never shadow the distro libkwin through the
/// default loader path. The kwin wrapper adds the portal dir to
/// `LD_LIBRARY_PATH` only for `QPainter` sessions; Anland sessions resolve the
/// unified Anland libkwin from `/usr/local/lib/portal-anland`
/// (see `sync_kwin_anland_overlay`).
pub(super) fn sync_kwin_overlay(assets: &GuestAssets<'_>) {
    let kwin_dir = Path::new("usr/local/lib/portal");
    // Project Anland DRM shim for Anland sessions (see DRMSHIM_BINARY).
    // Pure libc preload; required on both Debian and Arch.
    assets.payload(kwin_dir.join("drmshim.so"), DRMSHIM_BINARY, 0o755);
    if !crate::core::config::active_distro().uses_apk_binary_overlays() {
        // Arch ships native KWin (with Anland backend, idle-inhibit, damage
        // hints and touchpad support), native XWayland and native Mesa in its
        // [portal] pacman repository. Never drop Debian shared objects there.
        return;
    }
    // The links are repaired even when the library is current: a process
    // death between the two must not leave a permanently failing retry.
    assets.payload(kwin_dir.join("libkwin.so.6.3.6"), &KWIN_LIBRARY, 0o755);
    assets.link(kwin_dir.join("libkwin.so.6"), "libkwin.so.6.3.6");
    assets.link(kwin_dir.join("libkwin.so"), "libkwin.so.6");
    // Migration: remove pre-Anland overlay links that shadowed libkwin.so.6
    // from the default loader path. Only our overlay ever lived at these
    // paths (the distro libkwin lives under /usr/lib).
    for legacy in ["libkwin.so.6.3.6", "libkwin.so.6", "libkwin.so"] {
        let path = assets.join("usr/local/lib").join(legacy);
        if path.is_symlink() || path.is_file() {
            let _ = fs::remove_file(&path);
        }
    }
    // Project Anland load-time stub for QPainter sessions (see ANLAND_STUB_BINARY).
    assets.payload(
        kwin_dir.join("libanland-stub.so"),
        ANLAND_STUB_BINARY,
        0o755,
    );
    // Patched turnip (see TURNIP_BINARY), on Android's side. Optional:
    // without it the layer's own turnip is bound.
    let turnip = Path::new(crate::core::config::APP_FILES_ROOT).join(TURNIP_FILE);
    if let Err(error) = payload::install(&turnip, &TURNIP_BINARY, 0o755) {
        log::warn!("patched turnip not installed: {error}");
    }
    assets.binary(kwin_dir.join("anland-damage.so"), ANLAND_DAMAGE_BINARY);
    // Project Anland unified KWin library (Anland backend + Portal Touchpad).
    // Served from its own dir so the QPainter overlay above is never shadowed.
    sync_kwin_anland_overlay(assets);
    // Portal XWayland and the xinput diagnostic (own dirs, stock fallback).
    sync_xwayland_overlay(assets);
    sync_library_overlays(assets);
    sync_glew_library(assets);
}

/// Stage Portal's rebuilt Debian libraries (see `LibraryOverlay`). Inert by
/// themselves: `library_overlay_binds` decides per launch whether each one
/// replaces the stock library.
fn sync_library_overlays(assets: &GuestAssets<'_>) {
    for overlay in &LIBRARY_OVERLAYS {
        let library = Path::new(overlay.dir).join(overlay.file);
        assets.payload(library, overlay.payload, 0o644);
    }
    assets.text(
        "usr/share/doc/portal-qtwayland/README.md",
        include_str!("../../../assets/qtwayland-portal/README.md"),
    );
}

/// Stage Portal's GLEW (see `GLEW_LIBRARY`) and put its directory on the
/// library path. portal-system-services runs ldconfig when the cache is
/// older than either.
fn sync_glew_library(assets: &GuestAssets<'_>) {
    if assets.payload(Path::new(GLEW_DIR).join(GLEW_FILE), GLEW_LIBRARY, 0o644) {
        assets.text(GLEW_LD_CONF, &format!("/{GLEW_DIR}\n"));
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
        if !payload::is_current(&staged, overlay.payload) {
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

/// Install Portal's Anland-unified `KWin` library for GPU sessions. Runs on
/// every provisioning pass AND every session launch (via
/// `sync_session_runtime_files`), so existing runtimes converge without
/// re-provisioning and the setting survives restarts and reinstalls.
///
/// Layout: `/usr/local/lib/portal-anland` (NOT `/usr/local/lib/portal`, NOT
/// `/usr/lib`) so neither the `QPainter` overlay nor the distro libkwin is
/// shadowed. The kwin wrapper puts this dir first on `LD_LIBRARY_PATH` only
/// for Anland sessions; the `AnlandBackend` symbol resolves from the unified
/// lib, so the load-time stub must never be preloaded there.
fn sync_kwin_anland_overlay(assets: &GuestAssets<'_>) {
    let dir = Path::new(KWIN_ANLAND_DIR);
    assets.payload(dir.join("libkwin.so.6.3.6"), &KWIN_ANLAND_LIBRARY, 0o755);
    assets.payload(dir.join("kwin_wayland"), &KWIN_ANLAND_BINARY, 0o755);
    assets.link(dir.join("libkwin.so.6"), "libkwin.so.6.3.6");
    assets.link(dir.join("libkwin.so"), "libkwin.so.6");
}

/// Drop the stamps of files that don't hold what they should, so the next
/// sync writes them again. A launch only looks at the stamps; an explicit
/// repair is where same-size corruption must be found too.
pub(super) fn distrust_damaged_libraries(fs_root: &Path) {
    let dir = fs_root.join(KWIN_ANLAND_DIR);
    for (name, payload) in [
        ("libkwin.so.6.3.6", &KWIN_ANLAND_LIBRARY),
        ("kwin_wayland", &KWIN_ANLAND_BINARY),
    ] {
        let path = dir.join(name);
        if !payload.matches_file(&path) {
            let _ = fs::remove_file(payload::stamp_path(&path));
        }
    }
    let shim = fs_root.join("usr/local/lib/portal/drmshim.so");
    if !fs::read(&shim).is_ok_and(|bytes| bytes == DRMSHIM_BINARY) {
        let _ = fs::remove_file(payload::stamp_path(&shim));
    }
}

/// Stage Portal's default `XWayland` into `/usr/local/lib/portal-xwayland-default`
/// and the xinput diagnostic into `/usr/local/lib/portal-xwayland`, and
/// remove the retired 0005 touchpad-source candidate build that older
/// versions staged beside it (NOT `/usr/bin`, NOT the default loader
/// path). Runs on every provisioning pass AND every session launch, so
/// existing runtimes converge without re-provisioning.
///
/// Staging is inert by itself: the `KWin` wrapper only puts a dir on PATH for
/// the selected variant, and it SHA-validates the binary there first
/// (falling back to stock otherwise).
/// Sync is idempotent (size-freshness, atomic temp+rename, 0755) mirroring
/// the `KWin` overlay above.
fn sync_xwayland_overlay(assets: &GuestAssets<'_>) {
    let retired = assets.join("usr/local/lib/portal-xwayland/Xwayland");
    let _ = fs::remove_file(payload::stamp_path(&retired));
    let _ = fs::remove_file(retired);
    assets.payload(
        "usr/local/lib/portal-xwayland-default/Xwayland",
        &XWAYLAND_PORTAL_BINARY,
        0o755,
    );
    assets.payload(
        "usr/local/lib/portal-xwayland/xinput",
        &XWAYLAND_XINPUT_BINARY,
        0o755,
    );
}
