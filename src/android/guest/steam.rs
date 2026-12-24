//! Steam: Valve's ARM64 client, seeded by Portal, and the files that make it
//! and its games work here.

use super::{
    assets::GuestAssets,
    optional_apps::{desktop_user, log_tail, root, Progress, PUBLISH_INTERVAL},
    payload::{compressed_payload, CompressedPayload, GuestPayload},
};
use crate::{
    android::runtime::guest::GuestRuntime,
    core::{guest_file, optional_apps::*, runtime::ProcessSpec},
};
use std::{
    fs,
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

// Portal's Steam integration, synced into the guest while Steam is installed.
const STEAM_LAUNCHER: &str = include_str!("../../../assets/steam/portal-steam.sh");
const STEAM_BOOTSTRAP: &str = include_str!("../../../assets/steam/portal-steam-bootstrap.py");
const STEAM_DESKTOP: &str = include_str!("../../../assets/steam/portal-steam.desktop");
const STEAM_ICON: &[u8] = include_bytes!("../../../assets/steam/steam-256.png");
const STEAM_COMPAT_TOOL_VDF: &str =
    include_str!("../../../assets/steam/compat/compatibilitytool.vdf");
const STEAM_COMPAT_MANIFEST_VDF: &str =
    include_str!("../../../assets/steam/compat/toolmanifest.vdf");
const STEAM_COMPAT_SCRIPT: &str = include_str!("../../../assets/steam/compat/portal-proton.sh");
const STEAM_WINE_SCREEN: &str = include_str!("../../../assets/steam/compat/portal-wine-screen.py");
/// Source: `assets/guest-arm64/portal-wine-screen.c`. A Windows program that
/// has Wine take over a turned screen; the script above runs it.
const STEAM_WINE_SCREEN_EXE: &[u8] =
    include_bytes!("../../../assets/guest-arm64/portal-wine-screen.exe");
const STEAM_BOX64_TOOL_VDF: &str =
    include_str!("../../../assets/steam/compat-box64/compatibilitytool.vdf");
const STEAM_BOX64_MANIFEST_VDF: &str =
    include_str!("../../../assets/steam/compat-box64/toolmanifest.vdf");
const STEAM_BOX64_SCRIPT: &str = include_str!("../../../assets/steam/compat-box64/portal-box64.sh");
/// 22 MB raw: stored xz-compressed (build.rs `COMPRESSED_PAYLOADS`).
const STEAM_BOX64_BIN: CompressedPayload = compressed_payload!("guest-arm64/portal-box64");
/// The x86-64 C++ runtime libraries games link against. Arch Linux ARM
/// packages none of them.
const STEAM_BOX64_LIBS: CompressedPayload =
    compressed_payload!("guest-arm64/portal-box64-libs.tar");
const STEAM_BOX64_LICENSE: &[u8] = include_bytes!("../../../patches/box64/LICENSE");
const STEAM_COMPAT_MAPPER: &str = include_str!("../../../assets/steam/portal-steam-compat.py");
/// Source: `assets/guest-arm64/portal-lsof.c`. Steam checks its websocket
/// peers with `lsof -i`, which needs /proc/net/tcp; Android denies it.
const PORTAL_LSOF: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-lsof");
/// Source: `assets/guest-arm64/portal-sdl-touchdrag.c`. Makes Steam's own title
/// bar drag the window for a mouse and a finger; the launcher preloads it.
const STEAM_TOUCHDRAG: &[u8] =
    include_bytes!("../../../assets/guest-arm64/portal-sdl-touchdrag.so");
/// Source: `assets/guest-arm64/portal-steam-native.c`. Handles Steam's
/// first launch of Linux games installed while the client was open.
const STEAM_NATIVE: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-steam-native.so");
/// Source: `assets/guest-arm64/portal-execmod.c`. Lets Wine make relocated DLL
/// pages executable without SELinux execmod; the Proton tool preloads it.
const STEAM_EXECMOD: &[u8] = include_bytes!("../../../assets/guest-arm64/portal-execmod.so");
/// Source: `assets/guest-arm64/portal-appindicator.c`. Steam's tray icon needs
/// the GTK2 libappindicator.so.1 Debian dropped; the launcher links this in.
const STEAM_APPINDICATOR: &[u8] =
    include_bytes!("../../../assets/guest-arm64/portal-appindicator.so");

const STEAM_LAUNCHER_REL: &str = "usr/local/bin/steam";
const STEAM_BOOTSTRAP_REL: &str = "usr/local/lib/portal/steam/portal-steam-bootstrap.py";
const STEAM_DESKTOP_REL: &str = "usr/share/applications/portal-steam.desktop";
const STEAM_LOCAL_DESKTOP_REL: &str = "usr/local/share/applications/steam.desktop";
const STEAM_DISTRO_DESKTOP_REL: &str = "usr/share/applications/steam.desktop";
const STEAM_ICON_REL: &str = "usr/share/icons/hicolor/256x256/apps/steam.png";
const STEAM_COMPAT_DIR_REL: &str = "usr/share/steam/compatibilitytools.d/portal-proton-arm64";
const STEAM_BOX64_DIR_REL: &str = "usr/share/steam/compatibilitytools.d/portal-box64";
/// Where Box64 looks for x86-64 libraries of its own, after the game's.
const STEAM_BOX64_LIB_DIR_REL: &str = "usr/lib/box64-x86_64-linux-gnu";
/// In that folder: which `STEAM_BOX64_LIBS` Portal put there.
const STEAM_BOX64_LIBS_STAMP: &str = ".portal-stamp";
const STEAM_ICON_THEME_REL: &str = "usr/share/icons/hicolor";
const STEAM_COMPAT_MAPPER_REL: &str = "usr/local/lib/portal/steam/portal-steam-compat.py";
const PORTAL_LSOF_REL: &str = "usr/sbin/lsof";
const STEAM_TOUCHDRAG_REL: &str = "usr/local/lib/portal/steam/portal-sdl-touchdrag.so";
const STEAM_NATIVE_REL: &str = "usr/local/lib/portal/steam/portal-steam-native.so";
const STEAM_EXECMOD_REL: &str = "usr/local/lib/portal/steam/portal-execmod.so";
/// The retired steamwebhelper KGSL sync preload; the Mesa layer's KGSL
/// winsys does implicit sync for every app now.
const STEAM_KGSL_SYNC_RETIRED_REL: &str = "usr/local/lib/portal/steam/portal-kgsl-sync.so";
const STEAM_APPINDICATOR_REL: &str = "usr/local/lib/portal/steam/portal-appindicator.so";
const GUEST_STEAM_BOOTSTRAP: &str = "/usr/local/lib/portal/steam/portal-steam-bootstrap.py";

/// A desktop started meanwhile must leave the files alone.
static STEAM_INSTALLING: AtomicBool = AtomicBool::new(false);

/// Sync Portal's Steam files and seed Valve's ARM64 client, so the first start
/// goes straight to the client's own updater. Steam counts as installed only
/// once that worked; until then the next session start clears Portal's files.
pub(super) fn install_steam(progress: Progress) -> anyhow::Result<()> {
    struct Installing;
    impl Drop for Installing {
        fn drop(&mut self) {
            STEAM_INSTALLING.store(false, Ordering::Release);
        }
    }
    STEAM_INSTALLING.store(true, Ordering::Release);
    let _installing = Installing;
    let fs_root = &root();
    GuestAssets::install(fs_root, sync_steam_files)?;
    progress(42, "Downloading Steam for ARM64…".to_owned());
    let last_publish = Mutex::new(
        Instant::now()
            .checked_sub(PUBLISH_INTERVAL)
            .unwrap_or_else(Instant::now),
    );
    let output = GuestRuntime::active().execute(
        ProcessSpec::new(format!(
            "test -x \"$HOME/{STEAM_ROOT_HOME_REL}/steamrtarm64/steam\" || \
             python3 {GUEST_STEAM_BOOTSTRAP} --root \"$HOME/{STEAM_ROOT_HOME_REL}\""
        ))
        .with_user(desktop_user()),
        Some(Arc::new(move |line: String| {
            let Some((done, total)) = parse_bootstrap_progress(&line) else {
                return;
            };
            let Ok(mut last) = last_publish.lock() else {
                return;
            };
            if last.elapsed() < PUBLISH_INTERVAL && done < total {
                return;
            }
            *last = Instant::now();
            let scaled = 42 + (done * 56 / total) as u16;
            progress(
                scaled,
                format!(
                    "Downloading Steam… {} / {} MB",
                    done / 1_000_000,
                    total / 1_000_000
                ),
            );
        })),
        None,
    );
    anyhow::ensure!(
        output.status.success(),
        "The Steam client could not be downloaded: {}",
        log_tail(&output.stderr)
    );
    guest_file::replace_if_changed(&fs_root.join(STEAM_MARKER_REL), b"1\n", 0o644)?;
    Ok(())
}

/// Arch and Omarchy merge `/usr/sbin` into `/usr/bin` via a symlink.
/// Never overwrite `/usr/sbin/lsof` there: it would replace pacman's
/// `/usr/bin/lsof` (which works natively via tawcroot's `/proc/net/tcp`)
/// and cause `portal-lsof` to re-exec itself on non-TCP queries.
fn usr_sbin_is_separate_dir(fs_root: &Path) -> bool {
    fs::symlink_metadata(fs_root.join("usr/sbin")).is_ok_and(|meta| meta.file_type().is_dir())
}

/// Whether Steam is installed in `fs_root`. On Omarchy, the signed `steam`
/// package (`/usr/bin/steam`) is authoritative so both Portal's Apps panel
/// and Omarchy's native `omarchy install/remove gaming steam` stay in sync.
pub(super) fn steam_present(fs_root: &Path) -> bool {
    if crate::core::distro::os_release_is_omarchy(fs_root) {
        fs_root.join("usr/bin/steam").is_file()
    } else {
        fs_root.join(STEAM_MARKER_REL).is_file()
    }
}

pub(super) fn remove_if_portal_managed(path: &Path) {
    let ours = fs::read_to_string(path).is_ok_and(|text| {
        text.contains("Managed by Portal")
            || text.contains("X-Portal-Managed=true")
            || text.contains("Valve's native ARM64 Linux Steam client")
    });
    if ours {
        let _ = fs::remove_file(path);
    }
}

/// The package manager rebuilds the icon theme's cache during the install,
/// before Portal adds this icon, and toolkits trust a cache that is newer than
/// the theme's folder. A newer folder makes them look at the files again.
fn write_steam_icon(assets: &GuestAssets) {
    assets.file(STEAM_ICON_REL, STEAM_ICON, 0o644);
    let theme = assets.join(STEAM_ICON_THEME_REL);
    let modified = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified()).ok();
    let cache = modified(&theme.join("icon-theme.cache"));
    if cache.is_some()
        && modified(&assets.join(STEAM_ICON_REL)) >= cache
        && modified(&theme) <= cache
    {
        let _ = fs::File::open(&theme)
            .and_then(|theme| theme.set_modified(std::time::SystemTime::now()));
    }
}

/// Unpack the x86-64 C++ runtime libraries into Box64's own library folder.
fn sync_box64_libraries(fs_root: &Path) -> anyhow::Result<()> {
    let folder = fs_root.join(STEAM_BOX64_LIB_DIR_REL);
    let stamp = folder.join(STEAM_BOX64_LIBS_STAMP);
    let fingerprint = STEAM_BOX64_LIBS.fingerprint();
    if fs::read_to_string(&stamp).is_ok_and(|current| current == fingerprint) {
        return Ok(());
    }
    let mut unpacked = Vec::new();
    STEAM_BOX64_LIBS.write_to(&mut unpacked)?;
    for entry in tar::Archive::new(unpacked.as_slice()).entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name() else {
            continue;
        };
        let mut library = Vec::new();
        entry.read_to_end(&mut library)?;
        guest_file::replace_if_changed(&folder.join(name), &library, 0o755)?;
    }
    guest_file::replace_if_changed(&stamp, fingerprint.as_bytes(), 0o644)?;
    Ok(())
}

fn sync_steam_files(assets: &GuestAssets) {
    assets.script(STEAM_LAUNCHER_REL, STEAM_LAUNCHER);
    assets.script(STEAM_BOOTSTRAP_REL, STEAM_BOOTSTRAP);
    if assets.join(STEAM_DISTRO_DESKTOP_REL).is_file() {
        // Distro owns `/usr/share/applications/steam.desktop` (e.g. Omarchy's
        // `steam` package). Shadow it in `/usr/local/share/applications/` per
        // XDG precedence so there is a single Steam entry and `gtk-launch steam`
        // invokes Portal's launcher without touching pacman-owned files.
        assets.text(STEAM_LOCAL_DESKTOP_REL, STEAM_DESKTOP);
        remove_if_portal_managed(&assets.join(STEAM_DESKTOP_REL));
        if !assets.join(STEAM_ICON_REL).exists() {
            write_steam_icon(assets);
        }
    } else {
        assets.text(STEAM_DESKTOP_REL, STEAM_DESKTOP);
        remove_if_portal_managed(&assets.join(STEAM_LOCAL_DESKTOP_REL));
        write_steam_icon(assets);
    }
    let compat = assets.join(STEAM_COMPAT_DIR_REL);
    assets.text(compat.join("compatibilitytool.vdf"), STEAM_COMPAT_TOOL_VDF);
    assets.text(compat.join("toolmanifest.vdf"), STEAM_COMPAT_MANIFEST_VDF);
    assets.script(compat.join("portal-proton"), STEAM_COMPAT_SCRIPT);
    assets.script(compat.join("portal-wine-screen.py"), STEAM_WINE_SCREEN);
    assets.binary(compat.join("portal-wine-screen.exe"), STEAM_WINE_SCREEN_EXE);
    let box64 = assets.join(STEAM_BOX64_DIR_REL);
    assets.text(box64.join("compatibilitytool.vdf"), STEAM_BOX64_TOOL_VDF);
    assets.text(box64.join("toolmanifest.vdf"), STEAM_BOX64_MANIFEST_VDF);
    assets.script(box64.join("portal-box64"), STEAM_BOX64_SCRIPT);
    assets.payload(box64.join("box64"), &STEAM_BOX64_BIN, 0o755);
    assets.file(box64.join("BOX64-LICENSE"), STEAM_BOX64_LICENSE, 0o644);
    if let Err(error) = sync_box64_libraries(assets) {
        log::warn!("optional-apps: could not unpack Box64's libraries: {error:#}");
    }
    assets.script(STEAM_COMPAT_MAPPER_REL, STEAM_COMPAT_MAPPER);
    if usr_sbin_is_separate_dir(assets) {
        assets.binary(PORTAL_LSOF_REL, PORTAL_LSOF);
    }
    assets.binary(STEAM_TOUCHDRAG_REL, STEAM_TOUCHDRAG);
    assets.binary(STEAM_NATIVE_REL, STEAM_NATIVE);
    assets.binary(STEAM_EXECMOD_REL, STEAM_EXECMOD);
    assets.binary(STEAM_APPINDICATOR_REL, STEAM_APPINDICATOR);
}

/// Keep Portal's Steam files current while Steam is installed and gone when
/// it is not. Runs before every session.
pub fn sync_steam_integration(fs_root: &Path) {
    let _ = fs::remove_file(fs_root.join(STEAM_KGSL_SYNC_RETIRED_REL));
    if steam_present(fs_root) {
        if let Err(error) = GuestAssets::install(fs_root, sync_steam_files) {
            log::warn!("optional-apps: could not sync Steam files: {error:#}");
        }
        return;
    }
    if STEAM_INSTALLING.load(Ordering::Acquire) {
        return;
    }
    if crate::core::distro::os_release_is_omarchy(fs_root) {
        let _ = fs::remove_file(fs_root.join(STEAM_MARKER_REL));
    }
    let separate_sbin = usr_sbin_is_separate_dir(fs_root);
    let has_distro_desktop = fs_root.join(STEAM_DISTRO_DESKTOP_REL).is_file();
    for rel in [
        STEAM_LAUNCHER_REL,
        STEAM_BOOTSTRAP_REL,
        STEAM_COMPAT_MAPPER_REL,
        STEAM_DESKTOP_REL,
        STEAM_LOCAL_DESKTOP_REL,
        STEAM_ICON_REL,
        PORTAL_LSOF_REL,
        STEAM_TOUCHDRAG_REL,
        STEAM_NATIVE_REL,
        STEAM_EXECMOD_REL,
        STEAM_APPINDICATOR_REL,
    ] {
        if rel == PORTAL_LSOF_REL && !separate_sbin {
            continue;
        }
        if rel == STEAM_ICON_REL && has_distro_desktop {
            continue;
        }
        let path = fs_root.join(rel);
        let ours = match rel {
            STEAM_ICON_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_ICON),
            PORTAL_LSOF_REL => fs::read(&path).is_ok_and(|bytes| bytes == PORTAL_LSOF),
            STEAM_TOUCHDRAG_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_TOUCHDRAG),
            STEAM_NATIVE_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_NATIVE),
            STEAM_EXECMOD_REL => fs::read(&path).is_ok_and(|bytes| bytes == STEAM_EXECMOD),
            STEAM_APPINDICATOR_REL => {
                fs::read(&path).is_ok_and(|bytes| bytes == STEAM_APPINDICATOR)
            }
            _ => fs::read_to_string(&path).is_ok_and(|text| {
                text.contains("Managed by Portal")
                    || text.contains("X-Portal-Managed=true")
                    || text.contains("Valve's native ARM64 Linux Steam client")
            }),
        };
        if ours {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir_all(fs_root.join(STEAM_COMPAT_DIR_REL));
    let _ = fs::remove_dir_all(fs_root.join(STEAM_BOX64_DIR_REL));
    let libraries = fs_root.join(STEAM_BOX64_LIB_DIR_REL);
    if libraries.join(STEAM_BOX64_LIBS_STAMP).is_file() {
        let _ = fs::remove_dir_all(libraries);
    }
}
