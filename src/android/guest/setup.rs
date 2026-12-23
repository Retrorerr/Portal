use super::payload::{compressed_payload, CompressedPayload, GuestPayload};
use crate::{
    android::{
        app::build::PolarBearBackend,
        backend::{
            status::{ErrorVariant, StatusBackend},
            wayland::{Compositor, TouchMode, WaylandBackend},
        },
        diagnostics,
        utils::application_context::get_application_context,
        utils::ndk::{
            active_refresh_millihz, long_press_timeout_ms, run_in_jvm, scale_factor, touch_slop_px,
        },
    },
    core::{
        config::{rootfs, APP_FILES_ROOT},
        guest_browser as browser, guest_sudo,
        install_plan::{
            validate_initial_setup_proof_for_shell, AppearanceChoice, AppliedAppearance,
            InstallPlan, InstallPlanState, OptionalApp, PersistedInstallPlan, INSTALL_PLAN_FILE,
        },
        provisioning::{InstallOperationState, ProvisioningPhase, ProvisioningSnapshot},
    },
};
use anyhow::Context;
use jni::{objects::JObject, sys::_jobject};
use smithay::utils::Clock;
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read, Write},
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Sender},
        Arc, Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    android::runtime::guest::GuestRuntime,
    core::runtime::ProcessSpec,
    core::signal::{self, Signal},
};
use winit::platform::android::activity::AndroidApp;

pub struct SetupOptions {
    pub android_app: AndroidApp,
    pub progress: Arc<dyn Fn(ProvisioningSnapshot) + Send + Sync>,
    /// Exact native-validated choices accepted before this worker started.
    /// Stages must never recover choices from Compose defaults or current
    /// Android settings.
    pub install_plan: Option<InstallPlan>,
    /// Optional apt selections are first-install work only. Existing
    /// bootable runtimes never replay this transaction on launch.
    pub install_optional_apps: bool,
}

/// Completion hook used by the lifecycle owner to leave the setup status backend
/// and send an event through its event-loop proxy. Keeping this hook outside
/// `StatusBackend` avoids recreating the NativeActivity just to swap to the
/// Wayland backend.
pub type SetupCompletionCallback = Arc<dyn Fn() + Send + Sync + 'static>;

const KWIN_WRAPPER: &str = include_str!("../../../assets/localdesktop-kwin-wrapper-v2.sh");
/// KWin script: undecorated X11 windows covering their output (borderless
/// fullscreen games) become fullscreen, above the panel. Enabled by default;
/// System Settings > Window Management > KWin Scripts can turn it off.
const KWIN_SCRIPT_BORDERLESS_FULLSCREEN: [(&str, &str); 2] = [
    (
        "metadata.json",
        include_str!("../../../assets/kwin-scripts/portal-borderless-fullscreen/metadata.json"),
    ),
    (
        "contents/code/main.js",
        include_str!(
            "../../../assets/kwin-scripts/portal-borderless-fullscreen/contents/code/main.js"
        ),
    ),
];
/// Opt-in helper deriving user desktop entries for Chromium/Electron apps
/// (see `setup_chromium_no_sandbox`). Both guest engines emulate the user and PID
/// namespaces their sandbox needs; `--no-sandbox` is only added where that
/// emulation is unavailable, which `/proc/self/ns/user` tells. It keeps a
/// byte-exact record of each copy it writes and of the vendor entry behind it
/// (see `record_chromium_entry`), the only proof that a copy is still Portal's.
/// `--refresh` only replaces such copies and never creates an entry
/// (see `refresh_chromium_entries`).
const CHROMIUM_ENTRIES_HELPER: &str = r#"#!/bin/sh
target_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
record_dir="${XDG_DATA_HOME:-$HOME/.local/share}/portal/chromium-entries"
mkdir -p "$target_dir" || exit 1
mkdir -p "$record_dir"
# Drop only unedited copies whose vendor entry is gone. The recorded bytes
# still prove ownership after a package is removed or changes its desktop ID.
for record in "$record_dir"/*.desktop; do
    [ -f "$record" ] || continue
    name=${record##*/}
    [ ! -e "/usr/share/applications/$name" ] &&
        [ ! -e "/usr/local/share/applications/$name" ] || continue
    dst="$target_dir/$name"
    if [ ! -L "$dst" ] && cmp -s "$dst" "$record"; then
        rm -f "$dst" || continue
    fi
    rm -f "$record" "$record.source"
done
no_sandbox=0
[ -L /proc/self/ns/user ] || no_sandbox=1
refresh=0
[ "$1" = --refresh ] && refresh=1
seen=/

for src in /usr/share/applications/*.desktop /usr/local/share/applications/*.desktop; do
    [ -f "$src" ] || continue

    prog=$(sed -n 's/^Exec=//p' "$src" | head -n1 | awk '{print $1}')
    [ -n "$prog" ] || continue
    case "$prog" in
        /*) bin="$prog" ;;
        *) bin=$(command -v "$prog" 2>/dev/null) || continue ;;
    esac
    bin=$(readlink -f "$bin" 2>/dev/null)
    [ -n "$bin" ] || continue

    dir=$(dirname "$bin")
    electron=0
    for root in "$dir" "$dir/.."; do
        if [ -f "$root/resources/app.asar" ] || [ -d "$root/resources/app" ]; then
            electron=1
            break
        fi
    done
    if [ "$electron" -ne 1 ] &&
       [ ! -e "$dir/chrome-sandbox" ] && [ ! -e "$dir/../chrome-sandbox" ]; then
        continue
    fi

    name=$(basename "$src")
    # The first source of a name wins, as at session startup: a second one
    # must not read as a vendor change.
    case "$seen" in */"$name"/*) continue ;; esac
    seen="$seen$name/"

    dst="$target_dir/$name"
    record="$record_dir/$name"
    # Existing user entries belong to the user. A copy is regenerated only
    # while it is byte for byte what Portal last wrote and its vendor entry
    # has changed since, so an unchanged vendor entry never undoes what
    # session startup migrated.
    move=-n
    if [ -e "$dst" ] || [ -L "$dst" ]; then
        { [ -f "$dst" ] && [ ! -L "$dst" ] && cmp -s "$dst" "$record" &&
          [ -f "$record.source" ] && ! cmp -s "$src" "$record.source"; } || continue
        move=-f
    elif [ "$refresh" -eq 1 ]; then
        continue
    fi

    tmp="$dst.portal-tmp.$$"
    if ! awk -v electron="$electron" -v no_sandbox="$no_sandbox" '
        /^\[Desktop Entry\]/ && !seen { print; print "X-LocalDesktop-NoSandbox=true"; seen = 1; next }
        /^Exec=/ {
            if (no_sandbox == 1 && index($0, "--no-sandbox") == 0)
                sub(/^Exec=[^ ]+/, "& --no-sandbox")
            # On Wayland Chromium reports text fields to the input method
            # (and so opens the Android keyboard) only with this switch.
            # The bare name also spots a --disable-wayland-ime the user chose.
            if (index($0, "wayland-ime") == 0)
                sub(/^Exec=[^ ]+/, "& --enable-wayland-ime --wayland-text-input-version=3")
            # KDE confirms each portal global-shortcut session by opening
            # System Settings over the app on launch.
            if (index($0, "--disable-features=") == 0)
                sub(/^Exec=[^ ]+/, "& --disable-features=GlobalShortcutsPortal")
        }
        { print }
    ' "$src" > "$tmp" || ! chmod 0644 "$tmp" || ! mv "$move" "$tmp" "$dst"; then
        rm -f "$tmp"
        printf 'Failed to update Portal desktop integration for %s\n' "$src" >&2
    elif [ ! -e "$tmp" ] && ! { cp "$dst" "$record" && cp "$src" "$record.source"; }; then
        # Without a record the copy simply stays unproven until session startup.
        printf 'Failed to record Portal desktop integration for %s\n' "$src" >&2
    fi
    rm -f "$tmp"
done
"#;
const CHROMIUM_WAYLAND_IME: &str = r#"# Portal: report text fields to the input method (Android keyboard) on Wayland.
export CHROMIUM_FLAGS="$CHROMIUM_FLAGS --enable-wayland-ime --wayland-text-input-version=3"
"#;
const PLASMA_LAUNCHER: &str = include_str!("../../../assets/localdesktop-startplasma.sh");
const PORTAL_PING: &str = include_str!("../../../assets/portal-ping.sh");
const PORTAL_SYSTEMD_RUN: &str = include_str!("../../../assets/portal-systemd-run.sh");
const PORTAL_SYSTEMD_CAT: &str = include_str!("../../../assets/portal-systemd-cat.sh");
const PORTAL_SETUP_PLASMA: &str = include_str!("../../../assets/portal-setup-plasma.sh");
const PORTAL_SETUP_CAELESTIA: &str = include_str!("../../../assets/portal-setup-caelestia.sh");
const PORTAL_SETUP_NOCTALIA: &str = include_str!("../../../assets/portal-setup-noctalia.sh");
const PORTAL_SETUP_NEXTKDE: &str = include_str!("../../../assets/portal-setup-nextkde.sh");
const PORTAL_SETUP_DMS: &str = include_str!("../../../assets/portal-setup-dms.sh");
const PORTAL_SETUP_ILLOGICAL_IMPULSE: &str =
    include_str!("../../../assets/portal-setup-illogical-impulse.sh");
const PORTAL_SETUP_AMBXST: &str = include_str!("../../../assets/portal-setup-ambxst.sh");
const PORTAL_SETUP_NOCTALIA_HYPR: &str =
    include_str!("../../../assets/portal-setup-noctalia-hypr.sh");
const PLASMASHELL_SUPERVISOR: &str =
    include_str!("../../../assets/localdesktop-plasmashell-supervisor.sh");
const RECOVERY_LAUNCHER: &str = include_str!("../../../assets/localdesktop-recovery.sh");
const RETRY_PLASMA: &str = include_str!("../../../assets/localdesktop-retry-plasma.sh");
const PREPARE_DESKTOP_LOGIN: &str = include_str!("../../../assets/localdesktop-prepare-login.py");
const SYSTEM_CACHES: &str = include_str!("../../../assets/localdesktop-system-caches.sh");
const PIPEWIRE_CLIENT_NO_RT: &str =
    include_str!("../../../assets/localdesktop-pipewire-client-no-rt.conf");
const PIPEWIRE_CLIENT_NO_RT_PATHS: [&str; 2] = [
    "etc/pipewire/client.conf.d/90-localdesktop-no-rt.conf",
    "etc/pipewire/client-rt.conf.d/90-localdesktop-no-rt.conf",
];
const INITIAL_APPEARANCE_PLAN: &str = "var/lib/localdesktop/initial-setup-plan-v2";
const INITIAL_APPEARANCE_PROOF: &str = ".local/state/localdesktop/initial-setup-proof-v2";
const INITIAL_APPEARANCE_HANDOFF_TIMEOUT: Duration = Duration::from_secs(240);
const INITIAL_APPEARANCE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const KONSOLE_CONFIG: &str = include_str!("../../../assets/konsole/konsolerc");
const KONSOLE_PROFILE: &str = include_str!("../../../assets/konsole/LocalDesktop.profile");
const CRASH_HANDLER_BINARY: &[u8] =
    include_bytes!("../../../assets/guest-arm64/localdesktop-crash-handler.so");
const CRASH_HANDLER_SOURCE: &str = include_str!("../../../assets/localdesktop-crash-handler.c");
const PORTAL_IME_BRIDGE: &str = include_str!("../../../assets/portal-ime-bridge.py");
const PORTAL_IME_DESKTOP: &str = include_str!("../../../assets/portal-ime.desktop");
/// Project Anland X11/GTK input-method bridge: IBus engine routing X11
/// editable focus (real FocusIn/FocusOut) and host commits into GTK clients
/// (proven: Firefox URL bar/input/textarea/contenteditable, exact Unicode).
const PORTAL_IBUS_ENGINE: &str = include_str!("../../../assets/portal-ibus-engine.py");
const PORTAL_IBUS_COMPONENT: &str = include_str!("../../../assets/portal-ibus-component.xml");
/// IBus lazy starter for the Plasma autostart entry. Returns in milliseconds
/// and does all work detached with bounded waits: never apt-get, never a
/// fixed sleep on the splash->desktop path. Packages are provisioned by
/// `provision_ibus_packages`, ahead of it or behind the running desktop.
const PORTAL_IBUS_LAZY: &str = include_str!("../../../assets/portal-ibus-lazy.sh");
const PORTAL_SYSTEM_SERVICES: &str = include_str!("../../../assets/portal-system-services.sh");
/// Flatpak's bubblewrap front-end (`FLATPAK_BWRAP`, set by startplasma):
/// drops binds of device nodes SELinux hides from stat and gives
/// `--device=dri` sandboxes the kgsl GPU and DMA heaps.
const PORTAL_FLATPAK_BWRAP: &str = include_str!("../../../assets/portal-flatpak-bwrap.py");
/// One-time first-run Plasma color scheme and KScreen scale applicator. The
/// autostart entry is inert when native setup has no pending plan or has
/// already accepted the matching attempt-bound proof.
const INITIAL_APPEARANCE_HELPER: &str =
    include_str!("../../../assets/localdesktop-apply-initial-appearance.py");
const INITIAL_APPEARANCE_AUTOSTART: &str =
    include_str!("../../../assets/localdesktop-initial-appearance.desktop");
/// Per-screen Plasma scale for foldables (cover vs inner screen), driven by
/// the `/tmp/localdesktop-output` file Portal rewrites on every resize.
const OUTPUT_SCALE_HELPER: &str = include_str!("../../../assets/localdesktop-output-scale.py");
const OUTPUT_SCALE_AUTOSTART: &str = concat!(
    "[Desktop Entry]\n",
    "Name=Portal Output Scale\n",
    "Type=Application\n",
    "Exec=/usr/local/bin/localdesktop-output-scale\n",
    "OnlyShowIn=KDE;\n",
    "X-KDE-autostart-after=panel\n",
    "NoDisplay=true\n",
);
/// Opens the default KWallet at login the way kwallet-pam would, so apps
/// that keep secrets there (Chromium, Electron) never stop on its wizard.
const KWALLET_UNLOCK_HELPER: &str = include_str!("../../../assets/portal-kwallet-unlock.py");
const KWALLET_UNLOCK_AUTOSTART: &str = concat!(
    "[Desktop Entry]\n",
    "Name=Portal Wallet Unlock\n",
    "Type=Application\n",
    "Exec=/usr/local/bin/portal-kwallet-unlock\n",
    "OnlyShowIn=KDE;Hyprland;\n",
    "X-KDE-autostart-phase=1\n",
    "NoDisplay=true\n",
);
/// `systemctl` for guests, which have no systemd: user services in every
/// session and, through sudo, system services. `systemd-run` keeps its timers
/// with it.
const PORTAL_SYSTEMCTL: &str = include_str!("../../../assets/portal-systemctl.py");
/// Starts the user's enabled units with Plasma. Hyprland's config does it there.
const USER_SERVICES_AUTOSTART: &str = concat!(
    "[Desktop Entry]\n",
    "Name=Portal User Services\n",
    "Type=Application\n",
    "Exec=/usr/local/lib/portal/portal-systemctl --portal-start\n",
    "OnlyShowIn=KDE;\n",
    "X-KDE-autostart-after=panel\n",
    "NoDisplay=true\n",
);
const CLIPBOARD_SYNC: &str = include_str!("../../../assets/localdesktop-clipboard-sync.sh");
const CLIPBOARD_PUSH: &str = include_str!("../../../assets/localdesktop-clipboard-push.sh");
const WL_COPY_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/wl-copy");
const WL_PASTE_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/wl-paste");
const KWIN_LIBRARY: CompressedPayload = compressed_payload!("kwin-debian-arm64/libkwin.so.6.3.6");
/// Project Anland unified KWin library: on-device build of Debian KWin 6.3.6
/// with the Anland backend plus the Portal Touchpad port (NaturalScroll /
/// ScrollFactor over D-Bus + kcminputrc, Finger source, axis-stop). Served
/// ONLY to Anland GPU sessions from `/usr/local/lib/portal-anland` so the
/// QPainter overlay path is untouched; the stock distro libkwin is never
/// modified. Synced idempotently on every launch (restart/reinstall persist).
const KWIN_ANLAND_LIBRARY: CompressedPayload =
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
const DRMSHIM_BINARY: &[u8] = include_bytes!("../../../assets/guest-arm64/drmshim.so");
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

/// Setup is a process that should be done **only once** when the user installed the app.
/// The setup process consists of several stages.
/// Each stage is a function that takes the `SetupOptions` and returns a `StageOutput`.
type SetupStage = Box<dyn Fn(&SetupOptions) -> StageOutput + Send>;
type NamedSetupStage = (&'static str, SetupStage);

/// Each stage should indicate whether the associated task is done previously or not.
/// Thus, it should return a finished status if the task is done, so that the setup process can move on to the next stage.
/// Otherwise, it should return a `JoinHandle`, so that the setup process can wait for the task to finish, but not block the main thread so that the setup progress can be reported to the user.
///
/// Where work belongs:
/// - Heavy/long work belongs inside the spawned thread of a returned `Some(JoinHandle)`, so it runs once at install and surfaces as setup progress.
/// - Simple/light tasks or important settings that must be run every launch (e.g. the Firefox config) can be done inline on the `None` path.
type StageOutput = Option<JoinHandle<anyhow::Result<()>>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupFailureKind {
    Network,
    Storage,
    Verification,
    Extraction,
    Graphics,
    Filesystem,
    Unsupported,
    Stage,
}

#[derive(Clone, Debug)]
pub struct SetupFailure {
    pub stage: String,
    pub kind: SetupFailureKind,
    /// Detailed diagnostics stay in native logs/diagnostics and never cross
    /// the installer UI boundary.
    pub diagnostic: String,
    pub user_message: String,
}

impl SetupFailure {
    fn from_detail(index: usize, name: &str, detail: impl Into<String>) -> Self {
        let diagnostic = detail.into();
        let lower = diagnostic.to_ascii_lowercase();
        // The overlay installer's own verdict, below pacman's download log.
        let kind = if lower.contains("graphics don't match this omarchy yet") {
            SetupFailureKind::Graphics
        // Network first: download errors quote the URL, whose ".tar.xz"
        // would otherwise read as an extraction failure.
        } else if lower.contains("waiting for a network connection")
            || lower.contains("error sending request")
            || lower.contains("dns error")
            || lower.contains("connection")
        {
            SetupFailureKind::Network
        } else if lower.contains("no space")
            || lower.contains("enospc")
            || lower.contains("storage")
            || lower.contains("free space")
        {
            SetupFailureKind::Storage
        } else if lower.contains("plasma") {
            // Handoff failures; "start" must not read as "tar" below.
            SetupFailureKind::Stage
        } else if lower.contains("sha-256")
            || lower.contains("sha256")
            || lower.contains("size mismatch")
            || lower.contains("content-range")
            || lower.contains("verify")
        {
            SetupFailureKind::Verification
        } else if lower.contains("extract")
            || lower.contains("archive")
            || lower.contains(".tar")
            || lower.contains("tar:")
            || lower.contains("unsafe runtime")
        {
            SetupFailureKind::Extraction
        } else if lower.contains("http")
            || lower.contains("download")
            || lower.contains("timeout")
            || lower.contains("connection")
            || lower.contains("dns")
        {
            SetupFailureKind::Network
        } else if lower.contains("mesa") || lower.contains("kgsl") || lower.contains("gbm") {
            SetupFailureKind::Graphics
        } else if lower.contains("permission")
            || lower.contains("filesystem")
            || lower.contains("file system")
            || lower.contains("failed to")
        {
            SetupFailureKind::Filesystem
        } else {
            SetupFailureKind::Stage
        };
        let action = match kind {
            SetupFailureKind::Network => {
                "Portal lost its internet connection. Check it and tap Try again.".to_string()
            }
            SetupFailureKind::Storage => {
                "Your device is out of space. Free some up and tap Try again.".to_string()
            }
            SetupFailureKind::Verification => {
                "The download was damaged on the way. Tap Try again.".to_string()
            }
            SetupFailureKind::Extraction => format!(
                "{} couldn’t be unpacked. Tap Try again.",
                crate::core::config::active_distro().short_name()
            ),
            SetupFailureKind::Graphics => {
                "Portal’s graphics drivers couldn’t be set up. Tap Try again.".to_string()
            }
            SetupFailureKind::Filesystem => {
                "Portal couldn’t write its setup files. Tap Try again.".to_string()
            }
            SetupFailureKind::Unsupported => "This device can’t run Portal.".to_string(),
            SetupFailureKind::Stage => {
                "Portal couldn’t finish setting up. Tap Try again.".to_string()
            }
        };
        Self {
            stage: format!("{index} ({name})"),
            kind,
            diagnostic,
            user_message: action,
        }
    }

    fn from_panic(index: usize, name: &str, payload: &(dyn std::any::Any + Send)) -> Self {
        Self::from_detail(index, name, panic_text(payload))
    }
}

struct SetupSink {
    android_app: AndroidApp,
    progress: Arc<Mutex<u16>>,
    on_complete: Option<SetupCompletionCallback>,
}

#[derive(Clone)]
struct SetupRegistration {
    // The worker owns this shared sink rather than a particular Activity. A
    // recreation can bind a fresh UI to the same running
    // operation without starting a second worker or sending JNI calls to a
    // stale Activity instance.
    sink: Arc<Mutex<SetupSink>>,
}

impl SetupRegistration {
    fn new(
        android_app: AndroidApp,
        progress: Arc<Mutex<u16>>,
        on_complete: Option<SetupCompletionCallback>,
    ) -> Self {
        Self {
            sink: Arc::new(Mutex::new(SetupSink {
                android_app,
                progress,
                on_complete,
            })),
        }
    }

    fn rebind_from(&self, other: &Self) {
        if Arc::ptr_eq(&self.sink, &other.sink) {
            return;
        }
        let Some((android_app, progress, on_complete)) = other.sink.lock().ok().map(|sink| {
            (
                sink.android_app.clone(),
                sink.progress.clone(),
                sink.on_complete.clone(),
            )
        }) else {
            return;
        };
        if let Ok(mut sink) = self.sink.lock() {
            sink.android_app = android_app;
            sink.progress = progress;
            sink.on_complete = on_complete;
        }
    }

    fn android_app(&self) -> Option<AndroidApp> {
        self.sink.lock().ok().map(|sink| sink.android_app.clone())
    }

    fn progress(&self) -> Option<Arc<Mutex<u16>>> {
        self.sink.lock().ok().map(|sink| sink.progress.clone())
    }

    fn completion_callback(&self) -> Option<SetupCompletionCallback> {
        self.sink
            .lock()
            .ok()
            .and_then(|sink| sink.on_complete.clone())
    }
}

struct SetupCoordinator {
    state: InstallOperationState,
    snapshot: ProvisioningSnapshot,
    registration: Option<SetupRegistration>,
    /// The plan used by the running operation.  The app-private persisted
    /// record remains authoritative across process death; this copy only
    /// keeps a live worker from rereading mutable UI state.
    install_plan: Option<InstallPlan>,
    initial_preferences_handoff: InitialPreferencesHandoff,
    pending_initial_preferences_failure: Option<String>,
}

/// A provisional guest is permitted only to apply a user-accepted initial
/// appearance/scale plan.  It has no Portal completion marker until the live
/// KScreen/Plasma proof validates.
#[derive(Clone, Debug, Eq, PartialEq)]
enum InitialPreferencesHandoff {
    Idle,
    Pending(InstallPlan),
    Launched(InstallPlan),
    Proven(InstallPlan),
    Failed(String),
}

impl Default for SetupCoordinator {
    fn default() -> Self {
        Self {
            state: InstallOperationState::Idle,
            snapshot: ProvisioningSnapshot::update(
                ProvisioningPhase::Idle,
                0,
                "Portal setup is waiting to begin.",
            ),
            registration: None,
            install_plan: None,
            initial_preferences_handoff: InitialPreferencesHandoff::Idle,
            pending_initial_preferences_failure: None,
        }
    }
}

fn setup_coordinator() -> &'static Mutex<SetupCoordinator> {
    static COORDINATOR: OnceLock<Mutex<SetupCoordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| Mutex::new(SetupCoordinator::default()))
}

/// App-private durable record for a committed first-run plan.  It lives next
/// to `runtime-B`, not inside it, because extraction/promotion is allowed to
/// replace an incomplete image but must never lose a choice already accepted
/// by the user.
pub fn persisted_install_plan_path() -> PathBuf {
    crate::core::config::workspace_dir().join(INSTALL_PLAN_FILE)
}

pub fn load_persisted_install_plan() -> anyhow::Result<Option<PersistedInstallPlan>> {
    PersistedInstallPlan::read(&persisted_install_plan_path())
}

fn persist_install_plan_state(plan: &InstallPlan, state: InstallPlanState) -> anyhow::Result<()> {
    let path = persisted_install_plan_path();
    let existing = PersistedInstallPlan::read(&path)?;
    if let Some(existing) = existing {
        anyhow::ensure!(
            existing.plan() == plan,
            "Persisted install plan does not match the active native plan"
        );
        existing.with_state(state).write_atomic(&path)
    } else {
        anyhow::ensure!(
            state == InstallPlanState::InProgress,
            "Cannot create a failed or completed plan without its accepted record"
        );
        PersistedInstallPlan::new(state, plan.clone())?.write_atomic(&path)
    }
}

fn persist_system_appearance(
    plan: &InstallPlan,
    appearance: AppliedAppearance,
) -> anyhow::Result<AppliedAppearance> {
    let path = persisted_install_plan_path();
    let existing = PersistedInstallPlan::read(&path)?
        .context("Accepted install plan disappeared before appearance application")?;
    anyhow::ensure!(
        existing.plan() == plan,
        "Persisted install plan changed before appearance application"
    );
    if let Some(resolved) = existing.resolved_appearance() {
        return Ok(resolved);
    }
    let resolved = existing.with_resolved_appearance(appearance)?;
    resolved.write_atomic(&path)?;
    Ok(appearance)
}

fn current_android_appearance(android_app: &AndroidApp) -> anyhow::Result<AppliedAppearance> {
    run_in_jvm(
        |env, app| -> anyhow::Result<AppliedAppearance> {
            let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as *mut _jobject) };
            let resources = env
                .call_method(
                    &activity,
                    "getResources",
                    "()Landroid/content/res/Resources;",
                    &[],
                )?
                .l()?;
            let configuration = env
                .call_method(
                    &resources,
                    "getConfiguration",
                    "()Landroid/content/res/Configuration;",
                    &[],
                )?
                .l()?;
            let ui_mode = env.get_field(&configuration, "uiMode", "I")?.i()?;
            match ui_mode & 0x30 {
                0x20 => Ok(AppliedAppearance::Dark),
                0x10 => Ok(AppliedAppearance::Light),
                value => anyhow::bail!(
                    "Android uiMode did not resolve a System appearance (night mask {value:#x})"
                ),
            }
        },
        android_app.clone(),
    )
}

fn resolve_initial_appearance(
    android_app: &AndroidApp,
    plan: &InstallPlan,
) -> anyhow::Result<AppliedAppearance> {
    let record = load_persisted_install_plan()?
        .context("Accepted install plan disappeared before appearance application")?;
    anyhow::ensure!(
        record.plan() == plan,
        "Persisted install plan changed before appearance application"
    );
    if let Some(resolved) = record.resolved_appearance() {
        return Ok(resolved);
    }
    anyhow::ensure!(
        plan.appearance() == AppearanceChoice::System,
        "Explicit appearance plan is missing its committed resolution"
    );
    let current = current_android_appearance(android_app)?;
    persist_system_appearance(plan, current)
}

/// Validate a new JNI proposal or recover the single durable accepted plan.
/// The `InProgress` write is deliberately complete before the caller changes
/// the process coordinator or spawns a provisioning thread.
fn persist_plan_before_start(
    proposed: Option<InstallPlan>,
    retrying: bool,
) -> anyhow::Result<InstallPlan> {
    let path = persisted_install_plan_path();
    match PersistedInstallPlan::read(&path)? {
        Some(existing) => {
            if let Some(proposed) = proposed {
                anyhow::ensure!(
                    existing.plan() == &proposed,
                    "A different first-run plan was already accepted; retry must use that plan"
                );
            }
            anyhow::ensure!(
                existing.state() != InstallPlanState::Complete,
                "The persisted install plan is already complete"
            );
            anyhow::ensure!(
                retrying || existing.state() != InstallPlanState::Failed,
                "A failed install plan must use the explicit retry action"
            );
            let plan = existing.plan().clone();
            existing
                .with_state(InstallPlanState::InProgress)
                .write_atomic(&path)?;
            Ok(plan)
        }
        None => {
            let plan = proposed.context(
                "No first-run plan is persisted; Portal cannot infer setup choices from UI defaults",
            )?;
            let root = &rootfs();
            anyhow::ensure!(
                is_truly_fresh_runtime(root),
                "A first-run plan cannot replace or resume an existing or partial runtime without its accepted plan; export diagnostics or recover the accepted plan"
            );
            plan.validate()?;
            PersistedInstallPlan::new(InstallPlanState::InProgress, plan.clone())?
                .write_atomic(&path)?;
            Ok(plan)
        }
    }
}

fn mark_active_plan_failed() {
    if crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()) {
        // The installation marker is the authoritative commit point. A late
        // bookkeeping/setup error must not downgrade a committed runtime or
        // move its immutable plan back to retryable Failed state.
        log::warn!(
            "Not marking the accepted plan failed because the installation marker is bootable"
        );
        return;
    }
    let plan = setup_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| coordinator.install_plan.clone());
    let Some(plan) = plan else { return };
    if let Err(error) = persist_install_plan_state(&plan, InstallPlanState::Failed) {
        // The worker already reports its real setup failure.  Do not mask it
        // with a secondary record-write error, but keep enough native detail
        // to diagnose why a later process may conservatively resume it.
        log::error!("Could not persist failed install-plan state: {error:#}");
    }
}

fn mark_active_plan_complete() {
    let plan = setup_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| coordinator.install_plan.clone());
    let Some(plan) = plan else { return };
    if let Err(error) = persist_install_plan_state(&plan, InstallPlanState::Complete) {
        // The Portal completion marker is already the durable installation
        // commit point.  Keep this record for audit/restart behavior when we
        // can, but never downgrade a validated completed installation.
        log::warn!("Could not persist completed install-plan state: {error:#}");
    }
}

/// Result of the explicit, existing-install Anland graphics migration. This
/// is intentionally separate from installation completion: a successful
/// repair never changes the Debian installation truth.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AnlandRepairResult {
    Succeeded,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AnlandRepairState {
    Idle,
    Running,
    Failed,
    Complete,
}

struct AnlandRepairCoordinator {
    state: AnlandRepairState,
    snapshot: ProvisioningSnapshot,
    result: Option<AnlandRepairResult>,
}

impl Default for AnlandRepairCoordinator {
    fn default() -> Self {
        Self {
            state: AnlandRepairState::Idle,
            snapshot: ProvisioningSnapshot::update(
                ProvisioningPhase::Idle,
                0,
                "Anland graphics repair is ready.",
            ),
            result: None,
        }
    }
}

fn anland_repair_coordinator() -> &'static Mutex<AnlandRepairCoordinator> {
    static COORDINATOR: OnceLock<Mutex<AnlandRepairCoordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| Mutex::new(AnlandRepairCoordinator::default()))
}

/// Native state exposed to the Return-to-Plasma affordance. Availability is
/// deliberately derived here, next to the repair coordinator, so Compose
/// never guesses from a stale flag or from the presence of Mesa files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnlandRepairAvailability {
    Unavailable,
    Available,
    Running,
    Failed,
    Complete,
}

impl AnlandRepairAvailability {
    pub const fn code(self) -> i32 {
        match self {
            Self::Unavailable => 0,
            Self::Available => 1,
            Self::Running => 2,
            Self::Failed => 3,
            Self::Complete => 4,
        }
    }
}

/// Return the current process-lifetime repair state and its real native
/// progress snapshot. The normal renderer policy remains conservative: a
/// completed runtime is merely *eligible* when it still resolves to QPainter;
/// this query never changes renderer-mode or starts repair work.
pub fn anland_repair_ui_snapshot() -> (AnlandRepairAvailability, ProvisioningSnapshot) {
    let (state, snapshot) = anland_repair_coordinator()
        .lock()
        .ok()
        .map(|coordinator| (coordinator.state, coordinator.snapshot.clone()))
        .unwrap_or_else(|| {
            (
                AnlandRepairState::Idle,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Idle,
                    0,
                    "Anland graphics repair is ready.",
                ),
            )
        });

    let availability = match state {
        AnlandRepairState::Running => AnlandRepairAvailability::Running,
        AnlandRepairState::Failed => AnlandRepairAvailability::Failed,
        AnlandRepairState::Complete => AnlandRepairAvailability::Complete,
        AnlandRepairState::Idle => {
            let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
            let root = &rootfs();
            let eligible = crate::android::anland::kgsl_available()
                && !crate::core::distro::arch_console_selected(root)
                && artifact.classify_runtime(root).is_trusted_recovery()
                && matches!(
                    crate::android::anland::active_renderer(),
                    crate::android::anland::RendererKind::Smithay
                );
            if eligible {
                AnlandRepairAvailability::Available
            } else {
                AnlandRepairAvailability::Unavailable
            }
        }
    };
    (availability, snapshot)
}

pub fn anland_repair_failed() -> bool {
    anland_repair_coordinator()
        .lock()
        .map(|coordinator| coordinator.state == AnlandRepairState::Failed)
        .unwrap_or(false)
}

/// One-shot handoff token set only after targeted repair validation. It keeps
/// the immediately following `launch()` from replaying the broad normal
/// per-launch sync; the token is consumed before the guest starts, and every
/// later launch uses the normal repair path again.
static PREPARED_ANLAND_LAUNCH: AtomicBool = AtomicBool::new(false);

pub fn take_prepared_anland_launch() -> bool {
    PREPARED_ANLAND_LAUNCH.swap(false, Ordering::AcqRel)
}

pub fn cancel_prepared_anland_launch() {
    PREPARED_ANLAND_LAUNCH.store(false, Ordering::Release);
}

fn setup_debian_runtime(options: &SetupOptions) -> StageOutput {
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    if crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()) {
        return None;
    }
    let report = options.progress.clone();
    let base = crate::core::config::workspace_dir();
    Some(thread::spawn(move || {
        // An offline image staged in app-private storage uses the same pinned
        // size, digest and image validation as a downloaded archive. Leave the
        // source intact so additional workspaces can reuse it.
        let offline = Path::new(APP_FILES_ROOT)
            .join("runtime-images")
            .join(format!("portal-{}.tar.zst", artifact.version));
        let archive = base.join("portal-runtime.tar.xz");
        if !archive.exists() && offline.is_file() && artifact.verify(&offline).is_ok() {
            fs::create_dir_all(&base)?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&archive)?;
            std::io::copy(&mut fs::File::open(offline)?, &mut output)?;
            output.sync_all()?;
        }
        artifact.provision_with_progress(&base, |snapshot| {
            diagnostics::host_event("runtime-provisioning", &snapshot.message);
            report(snapshot);
        })
    }))
}

fn installed_dpkg_packages(fs_root: &Path) -> anyhow::Result<HashSet<String>> {
    let status = fs::read_to_string(fs_root.join("var/lib/dpkg/status"))
        .context("Could not read Debian package status before optional app provisioning")?;
    let mut installed = HashSet::new();
    for stanza in status.split("\n\n") {
        let mut package = None;
        let mut state = None;
        for line in stanza.lines() {
            if let Some(value) = line.strip_prefix("Package: ") {
                package = Some(value.trim());
            } else if let Some(value) = line.strip_prefix("Status: ") {
                state = Some(value.trim());
            }
        }
        if state == Some("install ok installed") {
            if let Some(package) = package {
                installed.insert(package.to_owned());
            }
        }
    }
    Ok(installed)
}

pub(crate) fn validate_optional_app_apt_setup(fs_root: &Path) -> anyhow::Result<()> {
    let apt_sandbox = fs::read_to_string(fs_root.join("etc/apt/apt.conf.d/01no-sandbox"))
        .context("Portal's apt sandbox policy is missing")?;
    anyhow::ensure!(
        apt_sandbox.contains("APT::Sandbox::User \"root\";"),
        "Portal's apt sandbox policy is invalid"
    );
    let policy_rc_d = fs_root.join("usr/sbin/policy-rc.d");
    let metadata =
        fs::metadata(&policy_rc_d).context("Portal's service-start policy is missing")?;
    #[cfg(unix)]
    anyhow::ensure!(
        metadata.permissions().mode() & 0o111 != 0,
        "Portal's service-start policy is not executable"
    );
    anyhow::ensure!(
        fs_root.join(DPKG_INFO_MIGRATION_MARKER).is_file(),
        "Debian multiarch package metadata is not ready for apt"
    );
    let architectures = fs::read_to_string(fs_root.join("var/lib/dpkg/arch"))
        .context("Debian dpkg architecture metadata is missing")?;
    anyhow::ensure!(
        architectures.lines().any(|line| line.trim() == "arm64"),
        "Debian dpkg arm64 architecture is not configured"
    );
    anyhow::ensure!(
        fs_root.join("etc/apt/sources.list").is_file(),
        "Debian apt sources are not configured"
    );
    Ok(())
}

/// Install only the fixed native allowlist selected in the durable plan.
/// Debian apt/dpkg preparation has already run in `plasma-wayland`; retry
/// checks package state and installs only missing selections. An app that
/// still cannot be installed is handed to the app manager; setup goes on.
fn setup_optional_apps(options: &SetupOptions) -> StageOutput {
    if !options.install_optional_apps {
        return None;
    }
    let distro = crate::core::config::active_distro();
    if !distro.supports_apt_updates() {
        let workspace = crate::core::config::workspace_dir();
        let aur_marker = workspace.join(crate::core::workspaces::ARCH_AUR_SETUP_FILE);
        use super::optional_apps::ArchDesktopShell;
        let want_aur = aur_marker.is_file();
        let shell = ArchDesktopShell::ALL
            .into_iter()
            .rev()
            .find(|s| {
                s.setup_marker()
                    .is_some_and(|m| workspace.join(m).is_file())
            })
            .or_else(|| {
                fs::read_to_string(rootfs().join("var/lib/localdesktop/desktop-shell"))
                    .ok()
                    .and_then(|s| ArchDesktopShell::from_id(&s))
            })
            .unwrap_or(ArchDesktopShell::Plasma);
        let apps_path = workspace.join(crate::core::workspaces::ARCH_APPS_SETUP_FILE);
        let apps = fs::read_to_string(&apps_path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if distro == crate::core::distro::GuestDistro::ArchArm {
            sync_arch_shell_setup_scripts(&rootfs());
            // NextKde's installer runs sudo, and extraction strips its setuid bit.
            sync_sudo_access(&rootfs());
            let (from, to) = stage_span("optional-apps", options);
            let report = options.progress.clone();
            let reached = Arc::new(std::sync::atomic::AtomicU16::new(from));
            let extras_report: super::optional_apps::SetupAppsProgress =
                Arc::new(move |done, message| {
                    let progress = from + (f32::from(to - from) * done.clamp(0.0, 1.0)) as u16;
                    let progress = reached
                        .fetch_max(progress, std::sync::atomic::Ordering::Relaxed)
                        .max(progress);
                    report(ProvisioningSnapshot::update(
                        ProvisioningPhase::Configuring,
                        progress,
                        message,
                    ));
                });
            return Some(thread::spawn(move || -> anyhow::Result<()> {
                let install = |aur, shell, apps| {
                    super::optional_apps::install_arch_modules(
                        aur,
                        Some(shell),
                        apps,
                        extras_report.clone(),
                    )
                };
                let first = install(want_aur, shell, apps);
                let Err(error) = first else {
                    return Ok(());
                };
                log::warn!("Arch extras setup failed, trying once more: {error:#}");
                thread::sleep(Duration::from_secs(3));
                let Err(error) = install(want_aur, shell, apps) else {
                    return Ok(());
                };
                // Something upstream broke must not leave a system that can
                // never start: try without the extras, then another shell with
                // them, then that shell alone. Without a network this fails
                // too, and the request stays for the next try.
                let extras = want_aur || apps != 0;
                let fallback = super::optional_apps::fallback_arch_shell(shell);
                let attempts = [
                    extras.then_some((false, shell, 0)),
                    fallback.map(|used| (want_aur, used, apps)),
                    fallback.filter(|_| extras).map(|used| (false, used, 0)),
                ];
                for (aur, used, apps) in attempts.into_iter().flatten() {
                    log::error!(
                        "Arch setup continues with {}, aur={aur} apps={apps:#x}",
                        used.id()
                    );
                    if used != shell {
                        extras_report(
                            0.0,
                            format!(
                                "{} couldn't be installed. Setting up {} instead",
                                shell.display_name(),
                                used.display_name()
                            ),
                        );
                    }
                    if let Err(error) = install(aur, used, apps) {
                        log::error!("{} failed too: {error:#}", used.id());
                        continue;
                    }
                    crate::android::diagnostics::host_event(
                        "arch-setup-fallback",
                        &format!("wanted={} used={} {error:#}", shell.id(), used.id()),
                    );
                    if used != shell {
                        super::optional_apps::note_arch_shell_fallback(shell, used);
                        // An interrupted setup must resume with what is installed.
                        if let Some(marker) = used.setup_marker() {
                            fs::write(workspace.join(marker), "1\n")?;
                        }
                        if let Some(marker) = shell.setup_marker() {
                            let _ = fs::remove_file(workspace.join(marker));
                        }
                    }
                    return Ok(());
                }
                Err(error)
            }));
        }
    }
    let plan = options.install_plan.as_ref()?;
    let selected_apps = plan.selected_apps();
    if selected_apps.is_empty() {
        return if distro.supports_apt_updates() {
            provision_ibus_stage()
        } else {
            None
        };
    }
    let fs_root = &rootfs();
    let installed = if distro.supports_apt_updates() {
        if let Err(error) = validate_optional_app_apt_setup(fs_root) {
            let detail = format!("{error:#}");
            return Some(thread::spawn(move || Err(anyhow::anyhow!(detail))));
        }
        match installed_dpkg_packages(fs_root) {
            Ok(installed) => installed,
            Err(error) => {
                let detail = format!("{error:#}");
                return Some(thread::spawn(move || Err(anyhow::anyhow!(detail))));
            }
        }
    } else {
        crate::core::optional_apps::installed_pacman_packages(&fs_root.join("var/lib/pacman/local"))
    };
    let missing = selected_apps
        .iter()
        .copied()
        .filter(|app| {
            crate::core::optional_apps::install_command_for(*app, distro).is_some()
                && (!app
                    .required_packages_for(distro)
                    .iter()
                    .all(|package| installed.contains(*package))
                    || (*app == OptionalApp::Steam
                        && !fs_root
                            .join(crate::core::optional_apps::STEAM_MARKER_REL)
                            .is_file()))
        })
        .collect::<Vec<_>>();
    if missing.is_empty() {
        // An app an earlier attempt deferred has been installed since.
        clear_deferred_optional_apps();
    }
    if missing.is_empty() {
        return if distro.supports_apt_updates() {
            provision_ibus_stage()
        } else {
            None
        };
    }
    // The stage owns its slice of the bar; each app moves through it.
    let (from, to) = stage_span("optional-apps", options);
    let report = options.progress.clone();
    // A second attempt starts its count over; the bar holds where it was.
    let reached = Arc::new(std::sync::atomic::AtomicU16::new(from));
    let apps_report: super::optional_apps::SetupAppsProgress = Arc::new(move |done, message| {
        let progress = from + (f32::from(to - from) * done.clamp(0.0, 1.0)) as u16;
        let progress = reached
            .fetch_max(progress, std::sync::atomic::Ordering::Relaxed)
            .max(progress);
        report(ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            progress,
            message,
        ));
    });
    Some(thread::spawn(move || -> anyhow::Result<()> {
        // Every package token comes from fixed allowlist commands in
        // core::optional_apps; the UI only chooses which apps are included.
        let mut installed = super::optional_apps::install_for_setup(&missing, apps_report.clone());
        if let Err(error) = &installed {
            log::warn!("Optional app installation failed, trying once more: {error:#}");
            thread::sleep(Duration::from_secs(3));
            installed = super::optional_apps::install_for_setup(&missing, apps_report);
        }
        match installed {
            Ok(()) => {
                clear_deferred_optional_apps();
                super::optional_apps::refresh_app_launchers();
            }
            // An extra app must never stand between the user and the
            // desktop: the app manager installs it once Plasma is up.
            Err(error) => {
                log::warn!("Deferring optional apps to the app manager: {error:#}");
                diagnostics::host_event("optional-apps-deferred", &format!("{error:#}"));
                defer_optional_apps(&missing)?;
            }
        }
        provision_ibus_packages(&rootfs());
        // Before the first desktop, so its tray shows the battery at once.
        ensure_battery_widget(&rootfs(), &|| true);
        Ok(())
    }))
}

/// The optional-apps stage with no app to install: only the IBus check
/// and the battery widget.
fn provision_ibus_stage() -> StageOutput {
    let root = rootfs();
    Some(thread::spawn(move || {
        provision_ibus_packages(&root);
        ensure_battery_widget(&root, &|| true);
        Ok(())
    }))
}

/// Optional apps setup could not install; queued for the app manager.
const DEFERRED_OPTIONAL_APPS: &str = crate::core::workspaces::DEFERRED_OPTIONAL_APPS_FILE;

fn defer_optional_apps(apps: &[OptionalApp]) -> anyhow::Result<()> {
    let ids = apps
        .iter()
        .map(|app| app.id())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(
        crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS),
        ids,
    )
    .context("could not record the optional apps left for later")
}

fn clear_deferred_optional_apps() {
    let _ = fs::remove_file(crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS));
}

/// IDs the latest optional-apps run left for the app manager.
fn deferred_optional_app_ids() -> Vec<String> {
    fs::read_to_string(crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS))
        .map(|ids| {
            ids.lines()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Hand apps setup deferred to the app manager. Runs once the runtime is
/// bootable, after first setup or on the next start if the process died.
fn queue_deferred_optional_apps() {
    let path = crate::core::config::workspace_dir().join(DEFERRED_OPTIONAL_APPS);
    let Ok(ids) = fs::read_to_string(&path) else {
        return;
    };
    let mut all_queued = true;
    for id in ids.lines().map(str::trim).filter(|id| !id.is_empty()) {
        if !super::optional_apps::request(id, true) {
            log::warn!("Could not queue deferred optional app {id}; a later start retries");
            all_queued = false;
        }
    }
    if all_queued {
        let _ = fs::remove_file(&path);
    }
}

/// Establish renderer selection before Mesa and Plasma stages inspect it.
/// This is a small durable config transaction, not a renderer probe: fresh
/// and image-only installs get Anland, while a completed legacy/older v1
/// Portal marker gets an explicit QPainter compatibility value. A write
/// failure is a retryable setup error and therefore cannot be hidden by the
/// final marker.
fn setup_renderer_mode(_options: &SetupOptions) -> StageOutput {
    match crate::android::anland::ensure_renderer_mode() {
        Ok(_) => None,
        Err(error) => Some(thread::spawn(move || -> anyhow::Result<()> { Err(error) })),
    }
}

fn simulate_linux_sysdata_stage(options: &SetupOptions) -> StageOutput {
    let fs_root = rootfs();
    let report = options.progress.clone();
    let (at, _) = stage_span("linux-sysdata", options);

    if !fs_root.join("proc/.version").exists() {
        return Some(thread::spawn(move || {
            report(ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                at,
                "Preparing Linux system data…",
            ));

            // Create necessary directories - don't fail if they already exist
            fs::create_dir_all(fs_root.join("proc"))?;
            fs::create_dir_all(fs_root.join("sys"))?;
            fs::create_dir_all(fs_root.join("sys/.empty"))?;

            // Set permissions on the guest directories. A failure is a real
            // setup failure, not something the installer may silently ignore.
            #[cfg(unix)]
            {
                fs::set_permissions(fs_root.join("proc"), fs::Permissions::from_mode(0o700))?;
                fs::set_permissions(fs_root.join("sys"), fs::Permissions::from_mode(0o700))?;
                fs::set_permissions(
                    fs_root.join("sys/.empty"),
                    fs::Permissions::from_mode(0o700),
                )?;
            }

            // Create fake proc files
            let proc_files = [
                ("proc/.version", "Linux version 6.1.0-portal\n"),
                ("proc/.sysctl_entry_cap_last_cap", "40\n"),
                ("proc/.sysctl_inotify_max_user_watches", "4096\n"),
            ];

            for (path, content) in proc_files {
                fs::write(fs_root.join(path), content)?;
            }
            Ok(())
        }));
    }
    None
}

fn setup_machine_id(_: &SetupOptions) -> StageOutput {
    let fs_root = &rootfs();
    let machine_id = fs_root.join("etc/machine-id");

    let existing = fs::read_to_string(&machine_id).unwrap_or_default();
    if !is_valid_machine_id(&existing) {
        if let Some(parent) = machine_id.parent() {
            fs::create_dir_all(parent).expect("Failed to create /etc for machine-id");
        }

        // The file is left read-only (0444) after a successful seed. chmod
        // before rewriting so a repair after a crashed first install does not
        // fail with EACCES and panic every subsequent setup.
        let _ = fs::set_permissions(&machine_id, fs::Permissions::from_mode(0o644));
        fs::write(&machine_id, format!("{}\n", generate_machine_id()))
            .expect("Failed to write machine-id");
        let _ = fs::set_permissions(&machine_id, fs::Permissions::from_mode(0o444));
        log::info!("Seeded guest /etc/machine-id");
    }

    let dbus_dir = fs_root.join("var/lib/dbus");
    fs::create_dir_all(&dbus_dir).expect("Failed to create /var/lib/dbus");
    let dbus_machine_id = dbus_dir.join("machine-id");
    match fs::symlink_metadata(&dbus_machine_id) {
        // A regular file or dangling symlink from a crashed install would
        // otherwise pin divergent IDs forever. Replace anything that is not a
        // symlink to /etc/machine-id.
        Ok(meta) => {
            let needs_repair = if meta.file_type().is_symlink() {
                fs::read_link(&dbus_machine_id).ok().as_deref()
                    != Some(Path::new("/etc/machine-id"))
            } else {
                true
            };
            if needs_repair {
                let _ = fs::remove_file(&dbus_machine_id);
                symlink("/etc/machine-id", &dbus_machine_id)
                    .expect("Failed to symlink /var/lib/dbus/machine-id");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            symlink("/etc/machine-id", &dbus_machine_id)
                .expect("Failed to symlink /var/lib/dbus/machine-id");
        }
        Err(err) => panic!("Failed to inspect /var/lib/dbus/machine-id: {}", err),
    }

    None
}

fn is_valid_machine_id(value: &str) -> bool {
    let value = value.trim();
    value.len() == 32
        && value.chars().all(|c| c.is_ascii_hexdigit())
        && value.chars().any(|c| c != '0')
}

fn generate_machine_id() -> String {
    if let Ok(uuid) = fs::read_to_string("/proc/sys/kernel/random/uuid") {
        let id = uuid.trim().replace('-', "").to_ascii_lowercase();
        if is_valid_machine_id(&id) {
            return id;
        }
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{:016x}{:016x}", nanos as u64, process::id() as u64)
}

fn validate_firefox_anland_config(fs_root: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        browser::firefox_installed(fs_root),
        "Firefox is not installed in the Portal runtime"
    );

    let mut checked = 0usize;
    for dir in browser::firefox_install_dirs(fs_root) {
        if !dir.is_dir() {
            continue;
        }
        checked += 1;
        let autoconfig = fs::read_to_string(dir.join("defaults/pref/autoconfig.js"))
            .map_err(|error| anyhow::anyhow!("Firefox autoconfig is unreadable: {error}"))?;
        anyhow::ensure!(
            autoconfig.contains("pref(\"general.config.filename\", \"localdesktop.cfg\");"),
            "Firefox Portal autoconfig is incomplete"
        );
        let config = fs::read_to_string(dir.join("localdesktop.cfg"))
            .map_err(|error| anyhow::anyhow!("Firefox Portal config is unreadable: {error}"))?;
        for required in [
            "defaultPref(\"gfx.webrender.all\", true);",
            "defaultPref(\"layers.acceleration.force-enabled\", true);",
        ] {
            anyhow::ensure!(
                config.contains(required),
                "Firefox Portal GPU preference is missing: {required}"
            );
        }
    }
    anyhow::ensure!(checked > 0, "Firefox configuration directory is missing");
    Ok(())
}

fn sync_guest_session_directories(fs_root: &Path) -> anyhow::Result<()> {
    // A guest chmod of `/` (Arch's tmpfiles `z / 555`) also locks Portal and
    // the guest's root out of the rootfs top directory; undo it each launch.
    crate::core::provisioning::restore_owner_access(fs_root)?;
    // Normally created by systemd-tmpfiles, which does not run in PRoot.
    // KWin refuses to start Xwayland without this socket directory, and
    // Debian's ksmserver still needs that X connection in a Wayland session.
    // `tmp` itself must also be world-writable: the image ships it as 0755,
    // which breaks the Pulse native socket and wayland-0 in the guest.
    for relative in ["tmp", "tmp/.X11-unix", "tmp/.ICE-unix", "var/tmp"] {
        let directory = fs_root.join(relative);
        fs::create_dir_all(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o1777))?;
    }
    Ok(())
}

/// Stage the initial-appearance autostart only for a newly accepted install
/// plan. This must not be part of normal session asset synchronization: an
/// already bootable desktop owns its appearance and display configuration.
pub fn stage_initial_appearance_helper(fs_root: &Path) -> anyhow::Result<()> {
    let completion_marker = fs_root.join(".portal-runtime-complete");
    match fs::symlink_metadata(&completion_marker) {
        Ok(_) => {
            anyhow::bail!("Refusing to stage initial-appearance setup into a completed runtime")
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    stage_initial_appearance_asset(
        fs_root,
        "usr/local/bin/localdesktop-apply-initial-appearance",
        normalize_guest_text(INITIAL_APPEARANCE_HELPER).as_bytes(),
        0o755,
    )?;
    stage_initial_appearance_asset(
        fs_root,
        "etc/xdg/autostart/localdesktop-initial-appearance.desktop",
        normalize_guest_text(INITIAL_APPEARANCE_AUTOSTART).as_bytes(),
        0o644,
    )
}

fn stage_initial_appearance_asset(
    fs_root: &Path,
    relative_path: &str,
    contents: &[u8],
    mode: u32,
) -> anyhow::Result<()> {
    let path = fs_root.join(relative_path);
    let parent = path
        .parent()
        .context("Initial-appearance asset has no parent directory")?;
    fs::create_dir_all(parent).context("Could not create initial-appearance asset directory")?;
    let parent_metadata = fs::symlink_metadata(parent)
        .context("Could not inspect initial-appearance asset directory")?;
    anyhow::ensure!(
        parent_metadata.is_dir() && !parent_metadata.file_type().is_symlink(),
        "Initial-appearance asset directory is not a real directory"
    );

    let temporary = path.with_extension("portal-tmp");
    let write_result = (|| -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temporary)
            .context("Could not create staged initial-appearance asset")?;
        file.write_all(contents)
            .context("Could not write staged initial-appearance asset")?;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))
            .context("Could not set staged initial-appearance asset permissions")?;
        file.sync_all()
            .context("Could not sync staged initial-appearance asset")?;
        drop(file);
        fs::rename(&temporary, &path).context("Could not install initial-appearance asset")?;
        if mode & 0o111 != 0 {
            if let Some(name) = path.file_name() {
                let sidecar =
                    parent.join(format!(".proot-meta-file.{}.meta", name.to_string_lossy()));
                let _ = fs::remove_file(sidecar);
            }
        }
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .context("Could not sync initial-appearance asset directory")?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result?;
    Ok(())
}

fn supervise_plasmashell_autostart(original: &str) -> anyhow::Result<String> {
    const STOCK: &str = "Exec=/usr/bin/plasmashell";
    const SUPERVISED: &str = "Exec=/usr/local/bin/localdesktop-plasmashell-supervisor";
    let exec_lines: Vec<_> = original
        .lines()
        .filter(|line| line.starts_with("Exec="))
        .collect();
    anyhow::ensure!(
        exec_lines.len() == 1 && (exec_lines[0] == STOCK || exec_lines[0] == SUPERVISED),
        "unexpected Plasma shell autostart command"
    );
    if exec_lines[0] == SUPERVISED {
        return Ok(original.to_owned());
    }
    Ok(original.replacen(STOCK, SUPERVISED, 1))
}

pub(super) fn sync_kwin_wrapper(fs_root: &Path) {
    let wrapper = fs_root.join("usr/local/bin/kwin_wayland");
    if crate::core::config::active_distro() == crate::core::distro::GuestDistro::ArchArm
        && !fs_root.join("usr/bin/kwin_wayland").is_file()
    {
        // Keep command discovery accurate when Plasma isn't installed.
        if fs::read_to_string(&wrapper).is_ok_and(|s| s == normalize_guest_text(KWIN_WRAPPER)) {
            let _ = fs::remove_file(wrapper);
        }
    } else {
        write_executable(&wrapper, KWIN_WRAPPER);
    }
}

/// Refresh only Portal-owned files needed by the running session. This is
/// shared by normal launch repair and the explicit Anland migration. It never
/// installs or removes Debian packages and never touches user home
/// configuration; the only system files it edits are the sudo-access ones
/// described in `core::guest_sudo`.
fn sync_portal_runtime_assets(fs_root: &Path, ui_scale: i32) {
    write_executable(
        &fs_root.join("usr/local/lib/portal/portal-file-transfer.py"),
        include_str!("../../../assets/portal-file-transfer.py"),
    );
    // The guest scripts are versioned assets so the classic startup contract,
    // KWin crash capture and graphical recovery UI cannot drift apart. The
    // launcher substitutes only the device-specific scale factor.
    // Debugger capture stays off in all builds: running every KWin instance
    // under gdb changes startup timing and ptrace is commonly denied by
    // Android's sandbox. It remains opt-in via the environment override.
    let gdb_backtrace = "0";
    let launcher = PLASMA_LAUNCHER
        .replace("@UI_SCALE@", &ui_scale.to_string())
        .replace("@GDB_BACKTRACE@", gdb_backtrace);
    write_executable(
        &fs_root.join("usr/local/bin/startplasma-localdesktop"),
        &launcher,
    );
    if crate::core::config::active_distro().uses_pacman() {
        write_executable(&fs_root.join("usr/local/bin/portal-session"), &launcher);
    }
    write_executable(
        &fs_root.join("usr/local/bin/portal-logout"),
        include_str!("../../../assets/portal-logout.sh"),
    );
    write_systemctl(fs_root, "usr/local/lib/portal/portal-systemctl");
    write_systemctl(fs_root, "usr/local/lib/portal/kde-bin/systemctl");
    write_executable(
        &fs_root.join("usr/local/lib/portal/kde-bin/loginctl"),
        include_str!("../../../assets/portal-loginctl.sh"),
    );
    write_executable(
        &fs_root.join("etc/xdg/plasma-workspace/shutdown/portal-logout.sh"),
        include_str!("../../../assets/portal-logout-approved.sh"),
    );
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-plasmashell-supervisor"),
        PLASMASHELL_SUPERVISOR,
    );
    write_executable(
        &fs_root.join("usr/local/bin/systemd-run"),
        PORTAL_SYSTEMD_RUN,
    );
    write_executable(
        &fs_root.join("usr/local/bin/systemd-cat"),
        PORTAL_SYSTEMD_CAT,
    );
    let shell_autostart = fs_root.join("etc/xdg/autostart/org.kde.plasmashell.desktop");
    // Supervision is a robustness layer, not a requirement: a distro update
    // that reshapes this entry must leave the stock shell starting, not
    // block every launch.
    match fs::read_to_string(&shell_autostart)
        .map_err(anyhow::Error::from)
        .and_then(|entry| Ok((supervise_plasmashell_autostart(&entry)?, entry)))
    {
        Ok((supervised_entry, desktop_entry)) if supervised_entry != desktop_entry => {
            fs::write(&shell_autostart, supervised_entry)
                .expect("Failed to install Plasma shell autostart supervision");
        }
        Ok(_) => {}
        Err(error) => {
            log::warn!("Plasma shell left unsupervised: {error:#}");
        }
    }
    sync_kwin_wrapper(fs_root);
    sync_screen_inhibition(fs_root);
    if let Err(error) = crate::core::guest_fonts::sync(
        fs_root,
        Path::new(crate::core::guest_fonts::ANDROID_FONTS),
    ) {
        log::warn!("Android's CJK font not linked: {error}");
    }
    retire_portal_menu_app(fs_root);
    sync_bwrap_shim(fs_root);
    write_executable(
        &fs_root.join("usr/local/lib/portal/portal-flatpak-bwrap"),
        PORTAL_FLATPAK_BWRAP,
    );
    sync_arch_shell_setup_scripts(fs_root);
    remove_retired_app_installers(fs_root);
    sync_system_services(fs_root);
    let kwin_script = fs_root.join("usr/share/kwin/scripts/portal-borderless-fullscreen");
    for (name, contents) in KWIN_SCRIPT_BORDERLESS_FULLSCREEN {
        let path = kwin_script.join(name);
        let current = fs::read_to_string(&path)
            .map(|old| old == contents)
            .unwrap_or(false);
        if !current {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(error) = fs::write(&path, contents) {
                log::warn!("KWin script {} not installed: {error}", path.display());
            }
        }
    }
    let recovery_launcher = RECOVERY_LAUNCHER.replace("@UI_SCALE@", &ui_scale.to_string());
    write_executable(
        &fs_root.join("usr/local/bin/start-localdesktop-recovery"),
        &recovery_launcher,
    );
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-retry-plasma"),
        RETRY_PLASMA,
    );
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-prepare-login"),
        PREPARE_DESKTOP_LOGIN,
    );
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-system-caches"),
        SYSTEM_CACHES,
    );
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-clipboard-sync"),
        CLIPBOARD_SYNC,
    );
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-clipboard-push"),
        CLIPBOARD_PUSH,
    );
    write_python(
        fs_root,
        "usr/local/bin/localdesktop-output-scale",
        "localdesktop_output_scale",
        OUTPUT_SCALE_HELPER,
    );
    // Started by Plasma's session so it inherits the session bus and KWin's
    // Wayland socket, which kscreen-doctor needs.
    if let Err(error) = sync_guest_asset(
        &fs_root.join("etc/xdg/autostart/localdesktop-output-scale.desktop"),
        OUTPUT_SCALE_AUTOSTART.as_bytes(),
        0o644,
    ) {
        log::warn!("Output scale autostart not installed: {error}");
    }
    write_executable(
        &fs_root.join("usr/local/bin/portal-kwallet-unlock"),
        KWALLET_UNLOCK_HELPER,
    );
    if let Err(error) = sync_guest_asset(
        &fs_root.join("etc/xdg/autostart/portal-kwallet-unlock.desktop"),
        KWALLET_UNLOCK_AUTOSTART.as_bytes(),
        0o644,
    ) {
        log::warn!("Wallet unlock autostart not installed: {error}");
    }
    if let Err(error) = sync_guest_asset(
        &fs_root.join("etc/xdg/autostart/portal-user-services.desktop"),
        USER_SERVICES_AUTOSTART.as_bytes(),
        0o644,
    ) {
        log::warn!("User services autostart not installed: {error}");
    }
    if crate::core::config::active_distro().uses_apk_binary_overlays() {
        // Debian Trixie's locked runtime still carries wl-clipboard 2.2.1,
        // which predates KWin's ext-data-control support. Bundle the matching
        // ARM64 2.3 clients into /usr/local/bin so the helper is authoritative
        // across existing and newly provisioned runtime slots. Arch already
        // ships native wl-clipboard 2.3.0 in /usr/bin.
        write_guest_binary(&fs_root.join("usr/local/bin/wl-copy"), WL_COPY_BINARY);
        write_guest_binary(&fs_root.join("usr/local/bin/wl-paste"), WL_PASTE_BINARY);
        // ABI-matched optional backend, reproduced by build_canberra_backend.py.
        // libcanberra discovers modules here; no package manager runs at startup.
        write_guest_binary(
            &fs_root.join("usr/lib/aarch64-linux-gnu/libcanberra-0.30/libcanberra-pulse.so"),
            include_bytes!("../../../assets/guest-arm64/libcanberra-pulse.so"),
        );
        let canberra_notice = fs_root.join("usr/share/doc/portal-canberra-backend");
        fs::create_dir_all(&canberra_notice).expect("Failed to create backend license directory");
        fs::write(
            canberra_notice.join("copyright"),
            include_bytes!("../../../assets/guest-arm64/libcanberra-copyright"),
        )
        .expect("Failed to install backend license");
    }
    install_camera_bridge(fs_root);
    sync_qt_anim_rate(fs_root);
    sync_stackclean(fs_root);
    // Migrate older APKs that shadowed the distribution's splash executables.
    let _ = fs::remove_file(fs_root.join("usr/local/bin/ksplashqml"));
    let _ = fs::remove_file(fs_root.join("usr/local/bin/plasma_waitforname"));
    // iputils ping exits when Android refuses its PR_SET_KEEPCAPS; the
    // wrapper preloads a stand-in for that one call (see the C source).
    write_guest_binary(
        &fs_root.join("usr/local/lib/portal/ping-keepcaps.so"),
        include_bytes!("../../../assets/guest-arm64/ping-keepcaps.so"),
    );
    write_executable(&fs_root.join("usr/local/bin/ping"), PORTAL_PING);
    // Older bridges logged private input, even if the engine is now disabled.
    for name in ["portal_ime.log", "portal_ibus_engine.log"] {
        let _ = fs::remove_file(fs_root.join("tmp").join(name));
    }
    write_python(
        fs_root,
        "usr/local/bin/portal-ime-bridge",
        "portal_ime_bridge",
        PORTAL_IME_BRIDGE,
    );
    write_executable(
        &fs_root.join("usr/local/lib/portal/input-method-env.sh"),
        include_str!("../../../assets/portal-input-method-env.sh"),
    );
    write_executable(
        &fs_root.join("usr/local/lib/portal/input-method-choice.sh"),
        include_str!("../../../assets/portal-input-method-choice.sh"),
    );
    // Project Anland X11/GTK input-method bridge: IBus engine routing X11
    // editable focus and host commits into GTK clients (proven: Firefox URL
    // bar/input/textarea/contenteditable, exact Unicode). Synced idempotently
    // like the ime bridge (size-gated rewrite).
    write_python(
        fs_root,
        "usr/local/bin/portal-ibus-engine",
        "portal_ibus_engine",
        PORTAL_IBUS_ENGINE,
    );
    // Non-blocking autostart launcher for the IBus daemon/engine (see
    // assets/portal-ibus-lazy.sh). Deployed idempotently like the engine.
    write_executable(
        &fs_root.join("usr/local/bin/portal-ibus-lazy"),
        PORTAL_IBUS_LAZY,
    );
    let _ = sync_guest_asset(
        &fs_root.join("usr/share/ibus/component/portal.xml"),
        PORTAL_IBUS_COMPONENT.as_bytes(),
        0o644,
    );
    let _ = sync_guest_asset(
        &fs_root.join("usr/share/applications/portal-ime.desktop"),
        PORTAL_IME_DESKTOP.as_bytes(),
        0o644,
    );
    repair_virtual_keyboard_toggle(fs_root);
    skip_hidden_splash(fs_root);
    // Debian's chromium launcher sources /etc/chromium.d. Under Wayland Chromium
    // reports text fields to the input method only with --enable-wayland-ime,
    // so without it no field ever opens the Android keyboard. X11 ignores it.
    let _ = sync_guest_asset(
        &fs_root.join("etc/chromium.d/portal-wayland-ime"),
        CHROMIUM_WAYLAND_IME.as_bytes(),
        0o644,
    );
    // Stop guest PipeWire clients from clamping RLIMIT_RTTIME to 0 through
    // the RTKit-less realtime portal (see the asset for the failure mode).
    for relative in PIPEWIRE_CLIENT_NO_RT_PATHS {
        sync_guest_asset(
            &fs_root.join(relative),
            PIPEWIRE_CLIENT_NO_RT.as_bytes(),
            0o644,
        )
        .expect("Failed to install PipeWire client realtime policy");
    }
    // Keep the QPainter overlay present and the default loader path free of
    // shadows on every launch (idempotent; see sync_kwin_overlay).
    sync_kwin_overlay(fs_root);
    sync_guest_host_path_alias(fs_root);
    sync_chromium_entries(fs_root);
    retire_libreoffice_launchers(fs_root);
    write_python(
        fs_root,
        "usr/local/bin/portal-run",
        "portal_run",
        include_str!("../../../assets/portal-run.py"),
    );
    // A newer entry makes the system-services launcher rebuild mimeinfo.cache.
    // Preserve its timestamp once the installed handler is current.
    let _ = sync_guest_asset(
        &fs_root.join("usr/share/applications/portal-run.desktop"),
        include_bytes!("../../../assets/portal-run.desktop"),
        0o644,
    );
    super::optional_apps::sync_steam_integration(fs_root);
    browser::sync_default_applications(fs_root);
    browser::repair_user_default_browser(fs_root);
    sync_default_menu(fs_root);
    browser::sync_firefox_config(fs_root);
    browser::sync_firefox_prefs_hook(fs_root);
    crate::core::guest_media::sync_player_defaults(fs_root);
    sync_thunderbird_defaults(fs_root);
    sync_sudo_access(fs_root);
}

/// Passwordless `sudo` for the desktop account (see `core::guest_sudo` for
/// what that takes). Runs on every launch so existing installs converge; it
/// changes nothing that is already right and never overwrites a sudoers file
/// the user edited.
fn sync_sudo_access(fs_root: &Path) {
    let report = guest_sudo::sync_sudo_access(fs_root);
    if !report.changed.is_empty() {
        log::info!("sudo access synced: {}", report.changed.join(", "));
    }
    for (step, error) in &report.failed {
        log::warn!("sudo access ({step}) could not be synced: {error}");
    }
}

/// Give unprefixed menu lookups Plasma's menu.
///
/// KService indexes applications through `${XDG_MENU_PREFIX}applications.menu`.
/// The session exports `XDG_MENU_PREFIX=plasma-`, but Debian ships no plain
/// `applications.menu`, so any process without that variable that triggers
/// kbuildsycoca6 rewrote the shared database with zero applications: every
/// panel launcher then showed a "?" icon until the next rebuild.
fn sync_default_menu(fs_root: &Path) {
    let menus = fs_root.join("etc/xdg/menus");
    let link = menus.join("applications.menu");
    if link.symlink_metadata().is_ok() || !menus.join("plasma-applications.menu").is_file() {
        return;
    }
    if let Err(error) = std::os::unix::fs::symlink("plasma-applications.menu", &link) {
        log::warn!("default application menu could not be installed: {error}");
    }
}

/// Make the rootfs's own Android host path resolve inside the guest.
///
/// PRoot translates paths in syscalls but not the contents of
/// `/proc/<pid>/maps`, which therefore list libraries under the host path
/// (`/data/data/<package>/files/runtime-B/usr/lib/...`). Software that locates
/// its resources relative to its own library by parsing maps sees a path that
/// does not exist in the guest: VLC's `config_GetLibDir()` found zero plugins
/// and exited silently on every launch. A guest symlink from that host path to
/// `/` makes such paths resolve to the right files. It is a symlink rather
/// than a bind so recursive walks (`find /`, indexers, backups) never loop.
fn sync_guest_host_path_alias(fs_root: &Path) {
    let mut host_paths = vec![fs_root.to_path_buf()];
    if let Ok(canonical) = fs::canonicalize(fs_root) {
        if !host_paths.contains(&canonical) {
            host_paths.push(canonical);
        }
    }
    for host_path in host_paths {
        let Ok(relative) = host_path.strip_prefix("/") else {
            continue;
        };
        let alias = fs_root.join(relative);
        if fs::read_link(&alias).is_ok_and(|target| target == Path::new("/")) {
            continue;
        }
        if alias.symlink_metadata().is_ok() {
            // Never replace something that is not our alias.
            log::warn!(
                "guest host-path alias {} exists and is not ours",
                alias.display()
            );
            continue;
        }
        let created = alias
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| std::os::unix::fs::symlink("/", &alias));
        if let Err(error) = created {
            log::warn!("guest host-path alias {} failed: {error}", alias.display());
        }
    }
}

/// KWin only drives Portal's input method (the Android keyboard bridge) while its virtual
/// keyboard is enabled. Plasma's Virtual Keyboard tray toggle turns that off in kwinrc for
/// good, after which no guest Wayland text field opens the Android keyboard again; Portal
/// has no other on-screen keyboard to offer, so a session never starts with it off.
fn repair_virtual_keyboard_toggle(fs_root: &Path) {
    let username = get_application_context().local_config.user.username;
    let kwinrc = chroot_home_dir(fs_root, &username).join(".config/kwinrc");
    let Ok(text) = fs::read_to_string(&kwinrc) else {
        return;
    };
    if kconfig_value(&text, "Wayland", "VirtualKeyboardEnabled")
        .is_some_and(|value| value.eq_ignore_ascii_case("false"))
    {
        log::info!("Re-enabling KWin's virtual keyboard for the Android keyboard bridge");
        if let Err(error) =
            try_upsert_kconfig_value(&kwinrc, "Wayland", "VirtualKeyboardEnabled", "true")
        {
            log::warn!("Could not re-enable KWin's virtual keyboard: {error}");
        }
    }
}

/// Plasma's startup splash plays behind Portal's veil, which stays up until
/// the desktop itself shows, so nobody ever sees it. Its QML process only
/// competes with plasmashell while the workspace starts. Applying a global
/// theme (first-run appearance, or System Settings) turns it back on.
fn skip_hidden_splash(fs_root: &Path) {
    let username = get_application_context().local_config.user.username;
    let ksplashrc = chroot_home_dir(fs_root, &username).join(".config/ksplashrc");
    let text = fs::read_to_string(&ksplashrc).unwrap_or_default();
    for (key, value) in [("Engine", "none"), ("Theme", "None")] {
        if kconfig_value(&text, "KSplash", key) == Some(value) {
            continue;
        }
        if let Err(error) = try_upsert_kconfig_value(&ksplashrc, "KSplash", key, value) {
            log::warn!("Could not turn off Plasma's hidden splash: {error}");
            return;
        }
    }
}

fn kconfig_value<'a>(text: &'a str, group: &str, key: &str) -> Option<&'a str> {
    let header = format!("[{group}]");
    let mut in_group = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_group = line.eq_ignore_ascii_case(&header);
        } else if in_group {
            if let Some((name, value)) = line.split_once('=') {
                if name.trim().eq_ignore_ascii_case(key) {
                    return Some(value.trim());
                }
            }
        }
    }
    None
}

/// Keep the Chromium/Electron entries helper current and bring entries it
/// already derived up to its current flags. Entries must still match their
/// vendor source plus known Portal additions; a user edit takes ownership.
/// Proven entries carrying only what the helper derives are recorded for it,
/// as it alone regenerates a copy after its vendor entry changes.
///
/// Earlier helpers forced `--password-store=basic`. Electron's safeStorage is
/// unavailable with that store, so apps such as Claude could not keep their
/// sign-in; derived entries drop it and use the desktop's secret service.
/// They also forced `--no-sandbox`, which PRoot's namespace emulation made
/// unnecessary: derived entries drop it and keep Chromium's sandbox.
/// Unchanged derived entries also retire forced Electron backend and stdio
/// options; native runtime selection now works without them. Options the
/// vendor's own Exec carries stay.
fn sync_chromium_entries(fs_root: &Path) {
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-no-sandbox-entries"),
        CHROMIUM_ENTRIES_HELPER,
    );
    let active_user = crate::core::desktop_account::active_desktop_user(fs_root);
    let Ok(entries) =
        fs::read_dir(chroot_home_dir(fs_root, &active_user).join(".local/share/applications"))
    else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "desktop") {
            continue;
        }
        let Ok(original) = fs::read_to_string(&path) else {
            continue;
        };
        if !original
            .lines()
            .any(|line| line == "X-LocalDesktop-NoSandbox=true")
        {
            continue;
        }
        let native = ["usr/share/applications", "usr/local/share/applications"]
            .into_iter()
            .find_map(|directory| {
                fs::read_to_string(fs_root.join(directory).join(entry.file_name())).ok()
            });
        let Some(source) = native.as_deref() else {
            continue;
        };
        let Some(text) =
            crate::core::guest_compat::retire_electron_launch_options(&original, source)
        else {
            continue;
        };
        // The proof above matched the entries line by line, Exec lines included.
        let mut vendor_exec = source.lines().filter(|line| line.starts_with("Exec="));
        let updated = text
            .split_inclusive('\n')
            .map(|line| {
                let body = line.trim_end_matches(['\r', '\n']);
                let eol = &line[body.len()..];
                let Some(exec) = body.strip_prefix("Exec=") else {
                    return line.to_owned();
                };
                let vendor = vendor_exec.next().unwrap_or_default();
                let mut exec = exec.to_owned();
                if !vendor.contains(" --password-store=basic") {
                    exec = exec.replace(" --password-store=basic", "");
                }
                if !vendor.contains(" --no-sandbox") {
                    exec = exec.replace(" --no-sandbox", "");
                }
                let exec = exec.as_str();
                let (program, rest) = match exec.split_once(' ') {
                    Some((program, rest)) => (program, format!(" {rest}")),
                    None => (exec, String::new()),
                };
                let mut added = String::new();
                for (probe, flag) in [
                    (
                        "--disable-features=",
                        "--disable-features=GlobalShortcutsPortal",
                    ),
                    (
                        "wayland-ime",
                        "--enable-wayland-ime --wayland-text-input-version=3",
                    ),
                ] {
                    if !exec.contains(probe) {
                        added.push(' ');
                        added.push_str(flag);
                    }
                }
                format!("Exec={program}{added}{rest}{eol}")
            })
            .collect::<String>();
        if updated != original {
            if fs::read_to_string(&path).ok().as_deref() != Some(original.as_str()) {
                continue;
            }
            let temporary = path.with_extension("desktop.portal-tmp");
            if let Err(error) =
                fs::write(&temporary, &updated).and_then(|()| fs::rename(&temporary, &path))
            {
                log::warn!("{} could not be updated: {error}", path.display());
                continue;
            }
        }
        if crate::core::guest_compat::is_helper_derived(&updated, source) {
            record_chromium_entry(fs_root, &entry.file_name(), &updated, source);
        }
    }
}

/// What the helper compares a copy against: the bytes Portal last wrote and
/// the vendor entry they came from. Kept outside the applications directory,
/// so a menu never lists them and an edited copy can never match by accident.
fn record_chromium_entry(fs_root: &Path, name: &std::ffi::OsStr, entry: &str, source: &str) {
    let active_user = crate::core::desktop_account::active_desktop_user(fs_root);
    let directory =
        chroot_home_dir(fs_root, &active_user).join(".local/share/portal/chromium-entries");
    let mut source_name = name.to_owned();
    source_name.push(".source");
    let result = fs::create_dir_all(&directory).and_then(|()| {
        for (path, text) in [
            (directory.join(name), entry),
            (directory.join(source_name), source),
        ] {
            if fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
                fs::write(&path, text)?;
            }
        }
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("{} could not be recorded: {error}", name.to_string_lossy());
    }
}

/// Follow vendor entries that changed under a recorded copy, as an upgrade or
/// system update does: session startup then no longer proves that copy, and
/// nothing else runs the helper unless an app is installed. Runs it only when
/// it has work, and only as `--refresh`, so a removed entry stays removed and
/// an edited one stays the user's.
fn refresh_chromium_entries(fs_root: &Path) {
    let active_user = crate::core::desktop_account::active_desktop_user(fs_root);
    let data = chroot_home_dir(fs_root, &active_user).join(".local/share");
    let records = data.join("portal/chromium-entries");
    let Ok(listing) = fs::read_dir(&records) else {
        return;
    };
    let outdated = listing.flatten().any(|record| {
        let file_name = record.file_name();
        let Some(name) = file_name
            .to_str()
            .and_then(|name| name.strip_suffix(".source"))
        else {
            return false;
        };
        let vendor = ["usr/share/applications", "usr/local/share/applications"]
            .into_iter()
            .find_map(|directory| fs::read(fs_root.join(directory).join(name)).ok());
        vendor != fs::read(record.path()).ok()
            && fs::read(data.join("applications").join(name))
                .is_ok_and(|copy| fs::read(records.join(name)).is_ok_and(|kept| kept == copy))
    });
    if !outdated {
        return;
    }
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new("/usr/local/bin/localdesktop-no-sandbox-entries --refresh")
            .with_user(&active_user)
            .with_time_limit(std::time::Duration::from_secs(60)),
        None,
        None,
    );
    if !output.status.success() {
        log::warn!(
            "Portal desktop entries could not be refreshed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Retire only the exact Portal-owned LibreOffice launcher generation.
/// Native Qt Wayland now owns scaling and event compression; independent
/// Qt builds must never inherit a Qt 6.8 private-API input preload.
fn retire_libreoffice_launchers(fs_root: &Path) {
    if let Err(error) = crate::core::guest_compat::retire_libreoffice_launchers(fs_root) {
        log::warn!("Legacy LibreOffice launchers could not be retired: {error}");
    }
}

/// Thunderbird default preferences. Like Firefox (see `browser::sync_firefox_config`),
/// it renders at KWin's fractional scale on Wayland and forces GPU WebRender
/// past the gfxInfo blocklist, without which it composited in software
/// (`WebRender (Software)`, device-verified).
fn sync_thunderbird_defaults(fs_root: &Path) {
    const PREFS: &str = "// Managed by Portal: Thunderbird defaults (user settings still win).\n\
pref(\"widget.wayland.fractional-scale.enabled\", true);\n\
pref(\"gfx.webrender.all\", true);\n\
pref(\"layers.acceleration.force-enabled\", true);\n";
    let dir = fs_root.join("usr/lib/thunderbird/defaults/pref");
    if !dir.is_dir() {
        return;
    }
    let path = dir.join("portal.js");
    if fs::read_to_string(&path).ok().as_deref() != Some(PREFS) {
        if let Err(error) = fs::write(&path, PREFS) {
            log::warn!("Thunderbird defaults could not be installed: {error}");
            return;
        }
    }
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o644));
}

fn sync_crash_handler(fs_root: &Path) -> anyhow::Result<()> {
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

/// The explicit Anland migration deliberately avoids the broad normal-launch
/// repair routine. It refreshes only root-owned session assets and graphics
/// integration; Debian package state and all user home/configuration files
/// remain untouched.
fn sync_anland_required_session_files(fs_root: &Path, ui_scale: i32) -> anyhow::Result<()> {
    sync_guest_session_directories(fs_root)?;
    browser::sync_firefox_config(fs_root);
    sync_portal_runtime_assets(fs_root, ui_scale);
    // Normal launch keeps size-gated overlay checks cheap. An explicit repair
    // is the point where same-size corruption must also be replaced.
    if crate::core::config::active_distro().uses_apk_binary_overlays() {
        sync_kwin_anland_overlay_for_repair(fs_root)?;
    }
    let drmshim = fs_root.join("usr/local/lib/portal/drmshim.so");
    if !fs::read(&drmshim)
        .map(|bytes| bytes == DRMSHIM_BINARY)
        .unwrap_or(false)
    {
        write_guest_binary_result(&drmshim, DRMSHIM_BINARY)?;
    }
    sync_crash_handler(fs_root)?;
    validate_required_session_files(fs_root)
}

fn setup_firefox_config(_: &SetupOptions) -> StageOutput {
    let active_runtime = crate::android::runtime::guest::GuestRuntime::active();
    browser::sync_firefox_config(active_runtime.rootfs_path());
    None
}

#[derive(Debug)]
enum KvLine {
    Entry {
        key: String,
        value: String,
        prefix: String,
        delimiter: char,
    },
    Other(String),
}

fn parse_kv_lines(content: &str, delimiter: char) -> Vec<KvLine> {
    content
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                return KvLine::Other(line.to_string());
            }
            if let Some((left, right)) = line.split_once(delimiter) {
                let key = left.trim().to_string();
                if key.is_empty() {
                    return KvLine::Other(line.to_string());
                }
                let prefix_len = line.len() - trimmed.len();
                let prefix = line[..prefix_len].to_string();
                let value = right.trim().to_string();
                KvLine::Entry {
                    key,
                    value,
                    prefix,
                    delimiter,
                }
            } else {
                KvLine::Other(line.to_string())
            }
        })
        .collect()
}

fn set_kv_value(lines: &mut Vec<KvLine>, key: &str, value: &str, delimiter: char) {
    let mut updated = false;
    for line in lines.iter_mut() {
        if let KvLine::Entry {
            key: entry_key,
            value: entry_value,
            ..
        } = line
        {
            if entry_key == key {
                *entry_value = value.to_string();
                updated = true;
            }
        }
    }
    if !updated {
        lines.push(KvLine::Entry {
            key: key.to_string(),
            value: value.to_string(),
            prefix: String::new(),
            delimiter,
        });
    }
}

fn render_kv_lines(lines: &[KvLine]) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        match line {
            KvLine::Entry {
                key,
                value,
                prefix,
                delimiter,
            } => out.push(format!("{}{}{} {}", prefix, key, delimiter, value)),
            KvLine::Other(raw) => out.push(raw.to_string()),
        }
    }
    let mut content = out.join("\n");
    content.push('\n');
    content
}

fn setup_fake_bwrap(_: &SetupOptions) -> StageOutput {
    sync_bwrap_shim(&rootfs());
    None
}

/// Also run at every session start (`sync_portal_runtime_assets`), so
/// existing installs pick up a changed shim.
fn sync_bwrap_shim(fs_root: &Path) {
    let wrapper_path = fs_root.join("usr/local/bin/bwrap");

    // Replace old pass-through shims on upgrade. Never strip requested isolation.
    let wrapper = include_str!("../../../assets/portal-bwrap.sh");
    write_executable(&wrapper_path, wrapper);
}

/// Lets the `sudo` or `wheel` group (the desktop user) administer the system
/// without a password, as `/etc/sudoers.d/portal-desktop` already does for sudo.
const POLKIT_ADMIN_RULE: &str =
    "// Managed by Portal: the desktop account has no password, as with sudo.\n\
polkit.addRule(function(action, subject) {\n    \
if (subject.isInGroup(\"sudo\") || subject.isInGroup(\"wheel\"))\n        \
return polkit.Result.YES;\n});\n";

/// Flatpak's system helper hands downloads over through revokefs-fuse,
/// and Android gives apps no /dev/fuse: have it pull them itself.
fn flatpak_system_helper_service(fs_root: &Path) -> String {
    let helper = if fs_root.join("usr/lib/flatpak-system-helper").is_file() {
        "/usr/lib/flatpak-system-helper"
    } else {
        "/usr/libexec/flatpak-system-helper"
    };
    format!(
        "[D-BUS Service]\n\
Name=org.freedesktop.Flatpak.SystemHelper\n\
Exec=/usr/bin/env FLATPAK_DISABLE_REVOKEFS=yes {helper}\n\
SystemdService=flatpak-system-helper.service\n\
User=root\n"
    )
}

/// The system bus and what it starts (polkit, PackageKit, Flatpak's
/// helper), run by the desktop session's engine before the user's session
/// (see `ProcessSpec::system_services`).
fn setup_system_services(_: &SetupOptions) -> StageOutput {
    sync_system_services(&rootfs());
    None
}

/// Stage Portal's Arch desktop shell setup scripts and direct-Anland Hyprland
/// runtime files into the guest rootfs so both first-run setup and live veil
/// shell switches always run the latest version.
pub(crate) fn sync_arch_shell_setup_scripts(fs_root: &Path) {
    let distro = crate::core::config::active_distro();
    if distro == crate::core::distro::GuestDistro::Omarchy {
        sync_omarchy_session_files(fs_root);
    } else if distro == crate::core::distro::GuestDistro::ArchArm {
        sync_arch_hyprland_session_files(fs_root);
    }
    let base = fs_root.join("usr/local/lib/portal");
    for (name, script) in [
        (
            "portal-setup-console",
            include_str!("../../../assets/portal-setup-console.sh"),
        ),
        (
            "portal-console",
            include_str!("../../../assets/portal-console.sh"),
        ),
        (
            "portal-run-shell",
            include_str!("../../../assets/portal-run-shell.sh"),
        ),
        (
            "portal-setup-caelestia-hypr",
            include_str!("../../../assets/portal-setup-caelestia-hypr.sh"),
        ),
        ("portal-setup-plasma", PORTAL_SETUP_PLASMA),
        ("portal-setup-caelestia", PORTAL_SETUP_CAELESTIA),
        ("portal-setup-noctalia", PORTAL_SETUP_NOCTALIA),
        ("portal-setup-nextkde", PORTAL_SETUP_NEXTKDE),
        (
            "portal-setup-vanilla",
            include_str!("../../../assets/portal-setup-vanilla.sh"),
        ),
        ("portal-setup-dms", PORTAL_SETUP_DMS),
        (
            "portal-setup-illogical-impulse",
            PORTAL_SETUP_ILLOGICAL_IMPULSE,
        ),
        ("portal-setup-ambxst", PORTAL_SETUP_AMBXST),
        ("portal-setup-noctalia-hypr", PORTAL_SETUP_NOCTALIA_HYPR),
    ] {
        write_executable(&base.join(name), script);
    }
}

/// The private Aquamarine backend is shared by Arch and Omarchy. Its display
/// ABI must survive a rolling distro upgrade to a different libdisplay-info
/// SONAME, without replacing anything in the package manager's /usr/lib.
fn sync_anland_backend(base: &Path) {
    sync_guest_asset(
        &base.join("anland/libaquamarine.so.15"),
        include_bytes!("../../../assets/guest-arm64/portal-aquamarine.so"),
        0o755,
    )
    .expect("Failed to install the Anland backend");
    sync_guest_asset(
        &base.join("anland/LICENSE"),
        include_bytes!("../../../patches/aquamarine/LICENSE"),
        0o644,
    )
    .expect("Failed to install the Anland backend license");
    sync_guest_asset(
        &base.join("anland/libdisplay-info.so.3"),
        include_bytes!("../../../assets/guest-arm64/portal-libdisplay-info.so"),
        0o755,
    )
    .expect("Failed to install the Anland display library");
    sync_guest_asset(
        &base.join("anland/libdisplay-info.LICENSE"),
        include_bytes!("../../../patches/aquamarine/libdisplay-info.LICENSE"),
        0o644,
    )
    .expect("Failed to install the Anland display library license");
}

/// What every Hyprland session needs, with the systemd stand-ins in `bin`.
fn sync_hyprland_session_files(fs_root: &Path, base: &Path, bin: &str) {
    write_systemctl(fs_root, &format!("usr/local/lib/portal/{bin}/systemctl"));
    for (name, script) in [
        (
            "portal-environment.sh",
            include_str!("../../../assets/portal-environment.sh"),
        ),
        (
            "portal-hyprland-kept.sh",
            include_str!("../../../assets/portal-hyprland-kept.sh"),
        ),
    ] {
        write_executable(&base.join(name), script);
    }
    sync_guest_asset(
        &base.join("portal-hyprland-windows.lua"),
        normalize_guest_text(include_str!("../../../assets/portal-hyprland-windows.lua"))
            .as_bytes(),
        0o644,
    )
    .expect("Failed to install the Hyprland window placement");
    for (name, script) in [
        (
            "loginctl",
            include_str!("../../../assets/portal-loginctl.sh"),
        ),
        ("uwsm", include_str!("../../../assets/portal-uwsm.sh")),
    ] {
        write_executable(&base.join(bin).join(name), script);
    }
    sync_anland_backend(base);
}

/// Shared direct-Anland Hyprland runtime files for Arch Linux ARM workspaces:
/// Portal's private Aquamarine Anland backend, `systemctl --user` stand-in,
/// and the thin Hyprland session launcher + Lua entry config.
fn sync_arch_hyprland_session_files(fs_root: &Path) {
    let base = fs_root.join("usr/local/lib/portal");
    write_executable(
        &base.join("portal-hyprland-session"),
        include_str!("../../../assets/portal-hyprland-session.sh"),
    );
    sync_guest_asset(
        &base.join("portal-hyprland.lua"),
        normalize_guest_text(include_str!("../../../assets/portal-hyprland.lua")).as_bytes(),
        0o644,
    )
    .expect("Failed to install the Arch Hyprland session configuration");
    sync_hyprland_session_files(fs_root, &base, "hypr-bin");
}

/// What an Omarchy workspace needs from Portal on every launch: the Anland
/// session (Hyprland's private Anland backend, the GPU overlay helper and a
/// `systemctl --user` stand-in for the user units Omarchy starts), and the
/// pacman option Android's kernels need. Everything else is Omarchy's own.
fn sync_omarchy_session_files(fs_root: &Path) {
    use crate::core::omarchy;
    let base = fs_root.join("usr/local/lib/portal");
    write_executable(
        &base.join("portal-omarchy-session"),
        include_str!("../../../assets/portal-omarchy-session.sh"),
    );
    write_executable(
        &base.join("portal-omarchy-gpu"),
        include_str!("../../../assets/portal-omarchy-gpu.sh"),
    );
    write_executable(
        &base.join("portal-pacman-sandbox"),
        &omarchy::pacman_sandbox_helper(),
    );
    sync_guest_asset(
        &base.join("portal-omarchy.lua"),
        normalize_guest_text(include_str!("../../../assets/portal-omarchy.lua")).as_bytes(),
        0o644,
    )
    .expect("Failed to install the Omarchy session configuration");
    sync_hyprland_session_files(fs_root, &base, "omarchy-bin");

    let conf = fs_root.join("etc/pacman.conf");
    if let Some(updated) = fs::read_to_string(&conf)
        .ok()
        .and_then(|text| omarchy::pacman_conf_without_filesystem_sandbox(&text))
    {
        if let Err(error) = sync_guest_asset(&conf, updated.as_bytes(), 0o644) {
            log::warn!("pacman's filesystem sandbox left on: {error:#}");
        }
    }
    let user = crate::core::desktop_account::active_desktop_user(fs_root);
    let hooks = chroot_home_dir(fs_root, &user).join(omarchy::PRE_REFRESH_PACMAN_HOOK_DIR);
    if let Err(error) = sync_guest_asset(
        &hooks.join(omarchy::PRE_REFRESH_PACMAN_HOOK),
        omarchy::pre_refresh_pacman_hook().as_bytes(),
        0o755,
    ) {
        log::warn!("Omarchy pacman hook not installed: {error:#}");
    }
}

/// Apps now install with their developers' own installers: drop Portal's
/// old .deb-to-pacman packager and its ChatGPT update stamp.
fn remove_retired_app_installers(fs_root: &Path) {
    for path in [
        "usr/local/lib/portal/portal-arch-deb-install.py",
        crate::core::update_sources::LEGACY_CHATGPT_STAMP_REL,
    ] {
        let _ = fs::remove_file(fs_root.join(path));
    }
}

/// Lets `portal-bus` (started by portal-system-services) own UPower's and
/// NetworkManager's names on the system bus. The packages ship the same rules.
const PORTAL_UPOWER_BUS_POLICY: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <policy user="root">
    <allow own="org.freedesktop.UPower"/>
    <allow own="org.freedesktop.NetworkManager"/>
  </policy>
  <policy context="default">
    <allow send_destination="org.freedesktop.UPower"/>
    <allow send_destination="org.freedesktop.NetworkManager"/>
  </policy>
</busconfig>
"#;

const PORTAL_UPOWER_ACTIVATION: &str =
    "[D-BUS Service]\nName=org.freedesktop.UPower\nExec=/usr/local/lib/portal/portal-bus /usr/local/lib/portal/portal-upower.py\nUser=root\n";

/// Answers the desktop's clock settings and `timedatectl`. systemd's own
/// daemon is only ever started by systemd.
const PORTAL_TIMEDATE_ACTIVATION: &str =
    "[D-BUS Service]\nName=org.freedesktop.timedate1\nExec=/usr/local/bin/portal-timedate\nUser=root\n";

/// Also run at every session start, like `sync_bwrap_shim`.
fn sync_system_services(fs_root: &Path) {
    write_executable(
        &fs_root.join("usr/local/sbin/portal-system-services"),
        PORTAL_SYSTEM_SERVICES,
    );
    for (name, contents) in [
        ("portal-bus", include_str!("../../../assets/portal-bus.py")),
        (
            "portal-upower.py",
            include_str!("../../../assets/portal-upower.py"),
        ),
        (
            "portal-network.py",
            include_str!("../../../assets/portal-network.py"),
        ),
        (
            "portal-scheduling.py",
            include_str!("../../../assets/portal-scheduling.py"),
        ),
        (
            "portal-login.py",
            include_str!("../../../assets/portal-login.py"),
        ),
    ] {
        write_executable(&fs_root.join("usr/local/lib/portal").join(name), contents);
    }
    // Each was a program of its own until portal-bus.
    for retired in ["portal-upower", "portal-scheduling", "portal-login"] {
        let _ = fs::remove_file(fs_root.join("usr/local/bin").join(retired));
    }
    for command in ["portal-timedate", "timedatectl"] {
        write_executable(
            &fs_root.join("usr/local/bin").join(command),
            include_str!("../../../assets/portal-timedate.py"),
        );
    }
    let flatpak_service = flatpak_system_helper_service(fs_root);
    for (relative, contents) in [
        (
            "etc/polkit-1/rules.d/49-portal-admin.rules",
            POLKIT_ADMIN_RULE,
        ),
        (
            "usr/local/share/dbus-1/system-services/org.freedesktop.Flatpak.SystemHelper.service",
            flatpak_service.as_str(),
        ),
        (
            "usr/share/dbus-1/system.d/portal-upower.conf",
            PORTAL_UPOWER_BUS_POLICY,
        ),
        // Takes precedence over an installed upower package's activation
        // file, so the bus never starts upowerd, which finds no battery here.
        (
            "usr/local/share/dbus-1/system-services/org.freedesktop.UPower.service",
            PORTAL_UPOWER_ACTIVATION,
        ),
        (
            "usr/local/share/dbus-1/system-services/org.freedesktop.timedate1.service",
            PORTAL_TIMEDATE_ACTIVATION,
        ),
    ] {
        let path = fs_root.join(relative);
        if fs::read_to_string(&path).ok().as_deref() != Some(contents) {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(error) = fs::write(&path, contents) {
                log::warn!("{relative} could not be written: {error}");
                continue;
            }
        }
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o644));
    }
}

fn setup_chromium_no_sandbox(_: &SetupOptions) -> StageOutput {
    let fs_root = &rootfs();

    // Chromium's sandbox needs user and PID namespaces, which the kernel lacks;
    // both guest engines emulate them, so it only runs without one where
    // /proc/self/ns/user is missing.  Electron also initializes Node against
    // inherited descriptors that PRoot cannot faithfully expose, and Xwayland
    // authentication is not a reliable boundary for guest-launched clients.
    // Keep an opt-in helper for Chromium/Electron desktop entries. Never run it
    // from session startup or apt: those hooks recreated user-removed entries.
    // Only its `--refresh` mode, which cannot create one, runs on its own
    // (see `refresh_chromium_entries`).
    write_executable(
        &fs_root.join("usr/local/bin/localdesktop-no-sandbox-entries"),
        CHROMIUM_ENTRIES_HELPER,
    );

    // Same check for terminal launches, following the /usr/local/bin PATH-priority pattern.
    write_executable(
        &fs_root.join("usr/local/bin/chromium"),
        r#"#!/bin/sh
[ -x /usr/bin/chromium ] || { echo "chromium is not installed" >&2; exit 127; }
[ -L /proc/self/ns/user ] || set -- --no-sandbox "$@"
exec /usr/bin/chromium "$@"
"#,
    );

    None
}

fn chroot_home_dir(fs_root: &Path, username: &str) -> PathBuf {
    if username == "root" {
        fs_root.join("root")
    } else {
        fs_root.join(format!("home/{username}"))
    }
}

fn normalize_guest_text(contents: &str) -> String {
    // The Android build often runs from a Windows checkout. Keep generated
    // guest text deterministic even when Git has materialized an asset with
    // CRLF line endings.
    contents.replace("\r\n", "\n").replace('\r', "\n")
}

/// Keep current Portal-owned assets in place across restarts. A mode mismatch,
/// incomplete write or change in the APK still restages the file atomically.
fn sync_guest_asset(path: &Path, contents: &[u8], mode: u32) -> anyhow::Result<bool> {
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

fn write_systemctl(fs_root: &Path, command: &str) {
    write_python(fs_root, command, "portal_systemctl", PORTAL_SYSTEMCTL);
}

/// Install a Python command: a stub that imports the program, so Python keeps
/// its bytecode instead of compiling the source at every start. For the
/// `systemctl` stand-in that is a third of a call's time and 6 MB a process.
fn write_python(fs_root: &Path, command: &str, module: &str, source: &str) {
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

const PYTHON_MODULES: &str = "usr/local/lib/portal/python";

fn write_executable(path: &Path, contents: &str) {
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

/// The Portal cameras for apps that read /dev/videoN or use GStreamer's
/// pipewiresrc. The cameras themselves are PipeWire nodes published by the
/// Android-side capture helper; these pieces only let guest apps reach them.
/// libpw-v4l2 and libgstpipewire are Debian 1.4.2-1 builds, ABI-matched to
/// the guest's libpipewire (scripts/build_pipewire_camera_bridge.py), and
/// step aside when the user installs the packages themselves. The session
/// preloads portal-v4l2.so, which loads libpw-v4l2 only on a /dev/videoN
/// open (recipe: assets/guest-arm64/portal-v4l2-recipe.txt). Optional: a
/// failure here only costs camera access.
fn install_camera_bridge(fs_root: &Path) {
    let portal_v4l2 = fs_root.join("usr/local/lib/portal/portal-v4l2.so");
    let portal_v4l2_bytes = include_bytes!("../../../assets/guest-arm64/portal-v4l2.so");
    if !fs::read(&portal_v4l2).is_ok_and(|current| current == portal_v4l2_bytes) {
        if let Err(error) = write_guest_binary_result(&portal_v4l2, portal_v4l2_bytes.as_slice()) {
            log::warn!("camera bridge piece portal-v4l2.so not installed: {error:#}");
        }
    }
    if !crate::core::config::active_distro().uses_apk_binary_overlays() {
        // Arch ships native pipewire-v4l2 and gst-plugin-pipewire under /usr/lib.
        // Point portal-v4l2.so's fallback path directly at Arch's native libpw-v4l2.so.
        let arch_pw_v4l2 = "/usr/lib/pipewire-0.3/v4l2/libpw-v4l2.so";
        if fs_root.join(arch_pw_v4l2.trim_start_matches('/')).is_file() {
            let link = fs_root.join("usr/local/lib/portal/libpw-v4l2.so");
            if fs::read_link(&link).ok().as_deref() != Some(Path::new(arch_pw_v4l2)) {
                let tmp = link.with_extension("so.portal-tmp");
                let _ = fs::remove_file(&tmp);
                if symlink(arch_pw_v4l2, &tmp).is_ok() {
                    let _ = fs::rename(&tmp, &link);
                }
            }
        }
        return;
    }
    let dpkg_info = fs_root.join("var/lib/dpkg/info");
    let pieces: [(&str, Option<&str>, &[u8]); 2] = [
        (
            "usr/lib/aarch64-linux-gnu/pipewire-0.3/v4l2/libpw-v4l2.so",
            Some("pipewire-v4l2:arm64.list"),
            include_bytes!("../../../assets/guest-arm64/libpw-v4l2.so"),
        ),
        (
            "usr/lib/aarch64-linux-gnu/gstreamer-1.0/libgstpipewire.so",
            Some("gstreamer1.0-pipewire:arm64.list"),
            include_bytes!("../../../assets/guest-arm64/libgstpipewire.so"),
        ),
    ];
    for (guest_path, owner, contents) in pieces {
        if owner.is_some_and(|list| dpkg_info.join(list).exists()) {
            continue;
        }
        let path = fs_root.join(guest_path);
        if fs::read(&path).is_ok_and(|current| current == contents) {
            continue;
        }
        if let Err(error) = write_guest_binary_result(&path, contents) {
            log::warn!("camera bridge piece {guest_path} not installed: {error:#}");
        }
    }
    let notice = fs_root.join("usr/share/doc/portal-pipewire-camera");
    if fs::create_dir_all(&notice).is_ok() {
        let _ = fs::write(
            notice.join("copyright"),
            include_bytes!("../../../assets/guest-arm64/pipewire-copyright"),
        );
    }
}

/// Guest paths Portal writes. Until the host process set umask 022
/// (`android_main`), they were created owner-only under Android's 077, so the
/// guest saw `/` and these as 0700/0600 where a Linux install has 0755/0644.
const PORTAL_WRITTEN_TREES: &[&str] = &[
    "usr/local/lib/portal",
    "usr/local/share/portal",
    "usr/local/share/dbus-1",
    "usr/share/kwin/scripts/portal-borderless-fullscreen",
    "usr/lib/firefox-esr",
    "usr/lib/firefox/defaults",
    "run/portal",
    "etc/mpv",
    "etc/chromium.d",
];
const PORTAL_BIND_SOURCES: &[&str] = &[
    "fake-drm",
    "fake-input",
    "fake-pci",
    "fake-proc",
    "fake-sys",
    "game-settings",
];
const PORTAL_WRITTEN_FILES: &[&str] = &[
    "usr/lib/firefox/localdesktop.cfg",
    "usr/share/glib-2.0/schemas/90_portal-media.gschema.override",
    "etc/resolv.conf",
    "etc/timezone",
    "etc/pacman.d/mirrorlist",
    "etc/xdg/mimeapps.list",
];

/// Re-open the owner-only modes the old umask left on Portal-written guest
/// paths. Only exact 0700/0600 change, so anything made private on purpose
/// (a 0640 or 0750, or a path outside these lists such as /etc/shadow) is
/// left alone. Symlinks are never followed. Idempotent and cheap: it runs on
/// every launch so existing installs heal without a stamp.
fn repair_owner_only_portal_paths(fs_root: &Path) {
    fn open_up(path: &Path, meta: &fs::Metadata) {
        if !(meta.is_dir() || meta.is_file()) {
            return;
        }
        let mode = meta.permissions().mode() & 0o7777;
        let wanted = match (meta.is_dir(), mode) {
            (true, 0o700) => 0o755,
            (false, 0o600) => 0o644,
            (false, 0o700) => 0o755,
            _ => return,
        };
        if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(wanted)) {
            log::debug!("mode repair skipped {}: {error}", path.display());
        }
    }
    fn walk(path: &Path, depth: usize) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if meta.file_type().is_symlink() {
            return;
        }
        open_up(path, &meta);
        if meta.is_dir() && depth < 32 {
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    walk(&entry.path(), depth + 1);
                }
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(fs_root) {
        if meta.is_dir() {
            open_up(fs_root, &meta);
        }
    }
    for tree in PORTAL_WRITTEN_TREES {
        walk(&fs_root.join(tree), 0);
    }
    // Sources of the synthetic /dev, /sys and /proc entries and the game
    // settings bind: the guest sees their modes at the bind destinations.
    let app_files = Path::new(crate::core::config::APP_FILES_ROOT);
    for source in PORTAL_BIND_SOURCES {
        walk(&app_files.join(source), 0);
    }
    for file in PORTAL_WRITTEN_FILES {
        let path = fs_root.join(file);
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.is_file() {
                open_up(&path, &meta);
            }
        }
    }
}

fn write_guest_binary(path: &Path, contents: &[u8]) {
    if sync_guest_asset(path, contents, 0o755).expect("Failed to install guest binary") {
        if let Some(parent) = path.parent() {
            crate::core::mesa_layer::sync_dir_best_effort(parent);
        }
    }
}

fn sync_screen_inhibition(fs_root: &Path) {
    if crate::core::config::active_distro().uses_apk_binary_overlays() {
        let path = fs_root.join("usr/local/lib/portal/kwin-idle-inhibit.so");
        let binary = include_bytes!("../../../assets/guest-arm64/kwin-idle-inhibit.so");
        if !fs::read(&path).is_ok_and(|current| current == binary.as_slice()) {
            if let Err(error) = write_guest_binary_result(&path, binary.as_slice()) {
                log::warn!("KWin display inhibition bridge not installed: {error:#}");
            }
        }
    }
    write_python(
        fs_root,
        "usr/local/bin/portal-screen-inhibit",
        "portal_screen_inhibit",
        include_str!("../../../assets/portal-screen-inhibit.py"),
    );
    // Started by portal-logout, inside the session.
    write_python(
        fs_root,
        "usr/local/bin/portal-desktop-bridge",
        "portal_desktop_bridge",
        include_str!("../../../assets/portal-desktop-bridge.py"),
    );
    let services = fs_root.join("usr/local/share/dbus-1/services");
    for name in [
        "org.freedesktop.ScreenSaver",
        "org.kde.Solid.PowerManagement",
        "org.kde.Solid.PowerManagement.PolicyAgent",
    ] {
        write_default_file(
            &services.join(format!("{name}.service")),
            &format!("[D-BUS Service]\nName={name}\nExec=/usr/local/bin/portal-screen-inhibit\n"),
        );
    }
}

/// Qt animation timer at the display rate for every Qt Widgets app (Qt's
/// fixed 16 ms tick judders on 120/144 Hz outputs); the session preloads it.
/// Source: `assets/guest-arm64/qt-anim-rate.c`. Optional: a failure here only
/// leaves Qt animations at 60 Hz.
fn sync_qt_anim_rate(fs_root: &Path) {
    const QT_ANIM_RATE_BINARY: &[u8] =
        include_bytes!("../../../assets/guest-arm64/qt-anim-rate.so");
    let path = fs_root.join("usr/local/lib/portal/qt-anim-rate.so");
    if fs::read(&path).is_ok_and(|current| current == QT_ANIM_RATE_BINARY) {
        return;
    }
    if let Err(error) = write_guest_binary_result(&path, QT_ANIM_RATE_BINARY) {
        log::warn!("qt-anim-rate preload not installed: {error:#}");
    }
}

/// Zeroes the loader's leftovers below `main()` in every process (the session
/// preloads it first). Steam's `steam-launch-wrapper` reads an uninitialised
/// path buffer and exits 255 once three libraries are preloaded, so no game
/// started. Source: `assets/guest-arm64/portal-stackclean.c`.
fn sync_stackclean(fs_root: &Path) {
    const STACKCLEAN_BINARY: &[u8] =
        include_bytes!("../../../assets/guest-arm64/portal-stackclean.so");
    let path = fs_root.join("usr/local/lib/portal/portal-stackclean.so");
    if fs::read(&path).is_ok_and(|current| current == STACKCLEAN_BINARY) {
        return;
    }
    if let Err(error) = write_guest_binary_result(&path, STACKCLEAN_BINARY) {
        log::warn!("stackclean preload not installed: {error:#}");
    }
}

fn write_guest_binary_result(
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
fn write_default_file(path: &Path, contents: &str) {
    if path.exists() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, normalize_guest_text(contents))
        .expect("Failed to write default guest configuration");
}

/// Update one KConfig key while preserving unrelated groups, comments and
/// user preferences. Plasma's classic-session switch is an upgrade-sensitive
/// setting, so unlike an initial default it must be repaired on every setup.
fn upsert_kconfig_value(path: &Path, group: &str, key: &str, value: &str) {
    try_upsert_kconfig_value(path, group, key, value).expect("Failed to update KConfig value");
}

/// [`upsert_kconfig_value`] for launch-time repairs, where a failed write must not stop the
/// session from starting.
fn try_upsert_kconfig_value(
    path: &Path,
    group: &str,
    key: &str,
    value: &str,
) -> std::io::Result<()> {
    crate::core::user_file::edit(path, |content| {
        Some(kconfig_with_value(content, group, key, value))
    })
    .map(|_| ())
}

fn kconfig_with_value(content: &str, group: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let group_header = format!("[{group}]");
    let group_start = lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case(&group_header));

    let Some(group_start) = group_start else {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(group_header);
        lines.push(format!("{key}={value}"));
        let mut output = lines.join("\n");
        output.push('\n');
        return output;
    };

    let group_end = lines
        .iter()
        .enumerate()
        .skip(group_start + 1)
        .find(|(_, line)| {
            let trimmed = line.trim();
            trimmed.starts_with('[') && trimmed.ends_with(']')
        })
        .map(|(index, _)| index)
        .unwrap_or(lines.len());
    let mut key_index = None;
    for (index, line) in lines
        .iter()
        .enumerate()
        .take(group_end)
        .skip(group_start + 1)
    {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let Some((existing_key, _)) = trimmed.split_once('=').or_else(|| trimmed.split_once(':'))
        else {
            continue;
        };
        if existing_key.trim().eq_ignore_ascii_case(key) {
            key_index = Some(index);
            break;
        }
    }
    if let Some(index) = key_index {
        let prefix_len = lines[index].len() - lines[index].trim_start().len();
        let prefix = &lines[index][..prefix_len];
        lines[index] = format!("{prefix}{key}={value}");
    } else {
        lines.insert(group_start + 1, format!("{key}={value}"));
    }
    let mut output = lines.join("\n");
    output.push('\n');
    output
}

/// Map Android density to a whole-number UI scale factor (same baseline as the old LXQt setup).
#[allow(dead_code)]
fn android_ui_scale(density_dpi: i32) -> i32 {
    ((density_dpi as f32) / 160.0 * 1.1).max(1.0).round() as i32
}

/// Copy a Debian-owned startup file only when the guest has no user version.
/// `symlink_metadata` treats dangling links as user-owned state as well.
fn copy_guest_file_if_missing(source: &Path, destination: &Path) -> bool {
    if fs::symlink_metadata(destination).is_ok() {
        return true;
    }
    if !source.is_file() {
        log::error!("Debian startup source is unavailable: {}", source.display());
        return false;
    }
    let Some(parent) = destination.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let temporary = parent.join(format!(
        ".{}.portal-default-{}",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file"),
        process::id()
    ));
    if fs::copy(source, &temporary).is_err() {
        let _ = fs::remove_file(&temporary);
        return false;
    }
    if fs::set_permissions(&temporary, fs::Permissions::from_mode(0o644)).is_err() {
        let _ = fs::remove_file(&temporary);
        return false;
    }
    if fs::symlink_metadata(destination).is_ok() {
        let _ = fs::remove_file(&temporary);
        return true;
    }
    if fs::rename(&temporary, destination).is_err() {
        let _ = fs::remove_file(&temporary);
        return false;
    }
    true
}

/// base-files normally creates these files from its maintainer script.  The
/// release image is assembled without executing ARM64 maintainer scripts, so
/// seed only missing files from Debian's packaged defaults and never replace
/// user shell configuration.
fn sync_base_files_defaults(fs_root: &Path, home_dir: &Path) -> bool {
    let mut complete = copy_guest_file_if_missing(
        &fs_root.join("usr/share/base-files/profile"),
        &fs_root.join("etc/profile"),
    );
    let skeleton = fs_root.join("etc/skel");
    let base_files = fs_root.join("usr/share/base-files");
    for home in [fs_root.join("root"), home_dir.to_path_buf()] {
        for (name, fallback) in [(".profile", "dot.profile"), (".bashrc", "dot.bashrc")] {
            let skeleton_source = skeleton.join(name);
            let source = if skeleton_source.is_file() {
                skeleton_source
            } else {
                base_files.join(fallback)
            };
            complete &= copy_guest_file_if_missing(&source, &home.join(name));
        }
    }
    complete
}

/// base-files normally owns these compatibility links.  Package extraction
/// skipped its maintainer script, so repair only an empty real directory. A
/// non-empty directory or a different file/link is user/package state and is
/// reported without deletion.
fn repair_base_files_runtime_links(fs_root: &Path) -> bool {
    if fs::create_dir_all(fs_root.join("run/lock")).is_err() {
        return false;
    }
    let mut complete = true;
    for (relative, target) in [("var/run", "/run"), ("var/lock", "/run/lock")] {
        let path = fs_root.join(relative);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if symlink(target, &path).is_err() {
                    complete = false;
                }
                continue;
            }
            Err(_) => {
                complete = false;
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            if fs::read_link(&path).ok().as_deref() != Some(Path::new(target)) {
                log::error!(
                    "Refusing to replace non-standard guest link {}",
                    path.display()
                );
                complete = false;
            }
            continue;
        }
        if !metadata.is_dir() {
            log::error!("Refusing to replace guest path {}", path.display());
            complete = false;
            continue;
        }
        let empty = fs::read_dir(&path)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty {
            log::error!(
                "Refusing to replace non-empty guest directory {}",
                path.display()
            );
            complete = false;
            continue;
        }
        let backup = path.with_extension(format!("portal-old-{}", process::id()));
        if fs::symlink_metadata(&backup).is_ok() || fs::rename(&path, &backup).is_err() {
            complete = false;
            continue;
        }
        if symlink(target, &path).is_err() {
            let _ = fs::rename(&backup, &path);
            complete = false;
        } else if fs::remove_dir(&backup).is_err() {
            complete = false;
        }
    }
    complete
}

const DPKG_INFO_MIGRATION_MARKER: &str = "var/lib/localdesktop/dpkg-info-multiarch-v1";
fn dpkg_multiarch_same_packages(status: &str) -> Vec<(String, String)> {
    let mut packages = Vec::new();
    for stanza in status.split("\n\n") {
        let mut package = None;
        let mut architecture = None;
        let mut multi_arch_same = false;
        for line in stanza.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key {
                "Package" => package = Some(value.to_string()),
                "Architecture" => architecture = Some(value.to_string()),
                "Multi-Arch" => multi_arch_same = value == "same",
                _ => {}
            }
        }
        let Some(package) = package else { continue };
        let Some(architecture) = architecture else {
            continue;
        };
        if multi_arch_same
            && !package.is_empty()
            && !package.contains('/')
            && !package.contains(':')
            && !architecture.is_empty()
            && architecture != "all"
            && !architecture.contains('/')
            && !architecture.contains(':')
        {
            packages.push((package, architecture));
        }
    }
    packages
}

/// Repair the package-info names emitted by old Portal images.  dpkg expects
/// every sidecar of Multi-Arch:same packages to use `pkg:arch.*`; moving the
/// unqualified files makes `dpkg --audit` and future maintainer scripts work.
/// Each rename stays within the guest filesystem and is atomic.  A qualified
/// destination is never overwritten: apt may already have upgraded that
/// package and created authoritative `pkg:arch.*` metadata.  In that case the
/// obsolete unqualified image metadata is retained in Portal-owned quarantine
/// rather than being allowed to confuse dpkg or being destroyed.
fn migrate_multiarch_dpkg_info(fs_root: &Path) -> bool {
    let marker = fs_root.join(DPKG_INFO_MIGRATION_MARKER);
    if fs::symlink_metadata(&marker).is_ok() {
        return true;
    }
    let status_path = fs_root.join("var/lib/dpkg/status");
    let info_dir = fs_root.join("var/lib/dpkg/info");
    let Ok(status) = fs::read_to_string(&status_path) else {
        log::error!(
            "Cannot migrate dpkg info: {} is unreadable",
            status_path.display()
        );
        return false;
    };
    if !info_dir.is_dir() {
        log::error!(
            "Cannot migrate dpkg info: {} is missing",
            info_dir.display()
        );
        return false;
    }
    let quarantine_dir = fs_root.join("var/lib/localdesktop/dpkg-info-unqualified-v1");
    if let Err(error) = fs::create_dir_all(&quarantine_dir) {
        log::error!(
            "Cannot create dpkg metadata quarantine {}: {}",
            quarantine_dir.display(),
            error
        );
        return false;
    }

    let mut complete = true;
    for (package, architecture) in dpkg_multiarch_same_packages(&status) {
        let unqualified_prefix = format!("{package}.");
        let qualified_prefix = format!("{package}:{architecture}.");
        let entries = match fs::read_dir(&info_dir) {
            Ok(entries) => entries,
            Err(error) => {
                log::error!("Cannot read {}: {}", info_dir.display(), error);
                return false;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let source = entry.path();
            let Some(name) = source.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !name.starts_with(&unqualified_prefix) {
                continue;
            }
            let suffix = &name[unqualified_prefix.len()..];
            if suffix.is_empty() {
                continue;
            }
            let destination = info_dir.join(format!("{qualified_prefix}{suffix}"));
            if fs::symlink_metadata(&destination).is_ok() {
                let quarantine = quarantine_dir.join(name);
                if fs::symlink_metadata(&quarantine).is_ok() {
                    let same = match (fs::read(&source), fs::read(&quarantine)) {
                        (Ok(source_bytes), Ok(quarantine_bytes)) => {
                            source_bytes == quarantine_bytes
                        }
                        _ => false,
                    };
                    if same {
                        if let Err(error) = fs::remove_file(&source) {
                            log::error!(
                                "Cannot remove already-quarantined dpkg metadata {}: {}",
                                source.display(),
                                error
                            );
                            complete = false;
                        }
                    } else {
                        log::error!(
                            "Refusing conflicting dpkg metadata quarantine {} -> {}",
                            source.display(),
                            quarantine.display()
                        );
                        complete = false;
                    }
                } else if let Err(error) = fs::rename(&source, &quarantine) {
                    log::error!(
                        "Cannot quarantine obsolete dpkg metadata {} -> {}: {}",
                        source.display(),
                        quarantine.display(),
                        error
                    );
                    complete = false;
                }
                continue;
            }
            // No apt/dpkg process is started during this setup pass, so the
            // checked-absent destination cannot be a normal concurrent writer.
            // Rename preserves metadata and is atomic on the same filesystem.
            if let Err(error) = fs::rename(&source, &destination) {
                log::error!(
                    "Cannot migrate dpkg metadata {} -> {}: {}",
                    source.display(),
                    destination.display(),
                    error
                );
                complete = false;
            }
        }
    }
    if !complete {
        return false;
    }
    let Some(parent) = marker.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let temporary = parent.join(format!(".dpkg-info-multiarch-v1-{}", process::id()));
    if fs::write(&temporary, b"completed\n").is_err() {
        let _ = fs::remove_file(&temporary);
        return false;
    }
    if let Err(error) = fs::rename(&temporary, &marker) {
        log::error!("Cannot commit dpkg metadata migration marker: {}", error);
        let _ = fs::remove_file(&temporary);
        return false;
    }
    true
}

/// Run Debian's own PAM generator only when no common stack exists.  If a
/// user has already supplied any common stack file, do not let the package
/// helper rewrite it; an incomplete custom PAM setup is reported instead.
fn sync_pam_defaults(fs_root: &Path) -> bool {
    let common = [
        "etc/pam.d/common-auth",
        "etc/pam.d/common-account",
        "etc/pam.d/common-session",
        "etc/pam.d/common-session-noninteractive",
        "etc/pam.d/common-password",
    ];
    let present = common
        .iter()
        .filter(|path| fs::symlink_metadata(fs_root.join(path)).is_ok())
        .count();
    if present == common.len() {
        return true;
    }
    if present != 0 {
        log::warn!(
            "Guest PAM common stack is incomplete; preserving existing files and refusing to overwrite it"
        );
        return false;
    }
    if !fs_root.join("usr/sbin/pam-auth-update").is_file() {
        log::warn!("Guest libpam-runtime is missing pam-auth-update; PAM defaults unavailable");
        return false;
    }
    let output = GuestRuntime::active().execute(
        ProcessSpec::new(
            "DEBIAN_FRONTEND=noninteractive /usr/sbin/pam-auth-update --package --force",
        )
        .with_time_limit(std::time::Duration::from_secs(60)),
        None,
        None,
    );
    let complete = output.status.success()
        && common
            .iter()
            .all(|path| fs::symlink_metadata(fs_root.join(path)).is_ok());
    if !complete {
        log::error!(
            "Debian PAM configuration failed (status {:?}); package authentication may be unavailable",
            output.status.code()
        );
    }
    complete
}

/// Ensure guest package-management files are durable across slot switches and clean installs.
fn sync_debian_package_management(fs_root: &Path) {
    if !repair_base_files_runtime_links(fs_root) {
        panic!("Debian /var/run and /var/lock integration is unsafe; refusing package operations");
    }
    if !migrate_multiarch_dpkg_info(fs_root) {
        panic!("Debian package metadata migration did not complete; refusing package operations");
    }
    if !sync_pam_defaults(fs_root) {
        panic!("Debian PAM configuration did not complete; refusing package operations");
    }
    let apt_conf_d = fs_root.join("etc/apt/apt.conf.d");
    fs::create_dir_all(&apt_conf_d).expect("Failed to create guest apt configuration directory");
    let no_sandbox_path = apt_conf_d.join("01no-sandbox");
    if !no_sandbox_path.exists() {
        fs::write(&no_sandbox_path, "APT::Sandbox::User \"root\";\n")
            .expect("Failed to install the apt sandbox policy");
    }
    let sbin_dir = fs_root.join("usr/sbin");
    fs::create_dir_all(&sbin_dir).expect("Failed to create guest sbin directory");
    let policy_rc_d = sbin_dir.join("policy-rc.d");
    if !policy_rc_d.exists() {
        fs::write(&policy_rc_d, "#!/bin/sh\nexit 101\n")
            .expect("Failed to install the service-start policy");
        fs::set_permissions(&policy_rc_d, fs::Permissions::from_mode(0o755))
            .expect("Failed to mark the service-start policy executable");
    }

    let dpkg_dir = fs_root.join("var/lib/dpkg");
    fs::create_dir_all(&dpkg_dir).expect("Failed to create guest dpkg directory");
    let arch_path = dpkg_dir.join("arch");
    if !arch_path.exists() {
        fs::write(&arch_path, "arm64\n").expect("Failed to seed the guest dpkg architecture");
    }

    let dpkg_info_dir = fs_root.join("var/lib/dpkg/info");
    fs::create_dir_all(&dpkg_info_dir).expect("Failed to create guest dpkg info directory");
    let format_path = dpkg_info_dir.join("format");
    if !format_path.exists() {
        fs::write(&format_path, "1\n").expect("Failed to seed the guest dpkg info format");
    }

    let sources_list = fs_root.join("etc/apt/sources.list");
    if !sources_list.exists() {
        if let Some(parent) = sources_list.parent() {
            fs::create_dir_all(parent).expect("Failed to create guest apt directory");
        }
        fs::write(
            &sources_list,
            "deb http://deb.debian.org/debian trixie main\n\
             deb http://deb.debian.org/debian trixie-updates main\n\
             deb http://security.debian.org/debian-security trixie-security main\n",
        )
        .expect("Failed to seed Debian package sources");
    }
    super::system_updates::sync_apt_policy(fs_root)
        .expect("Failed to pin Portal's platform packages away from Debian");
}

fn sync_initial_desktop_defaults(fs_root: &Path) {
    let distro = crate::core::config::active_distro();
    let username = get_application_context().local_config.user.username;
    let home_dir = chroot_home_dir(fs_root, &username);

    if distro.supports_apt_updates() {
        // Small, verified Debian tools needed for triggers skipped by image extraction.
        // Embedded in the APK so the published base image also works after uninstall.
        tar::Archive::new(std::io::Cursor::new(include_bytes!(
            "../../../assets/daily-use-tools.tar"
        )))
        .unpack(fs_root)
        .expect("Failed to install desktop cache tools");
    }
    browser::sync_firefox_config(fs_root);
    // Repair Portal's own launcher to use Debian's installed browser/icon name.
    // `firefox` itself stays: it is Mozilla's Firefox once setup installs it,
    // and Debian's firefox-esr wrapper until then.
    let docs_entry = home_dir.join("Desktop/localdesktop-online-docs.desktop");
    if fs_root.join("usr/bin/firefox-esr").exists() {
        if let Ok(text) = fs::read_to_string(&docs_entry) {
            let text = text.replace("Icon=firefox\n", "Icon=firefox-esr\n");
            let _ = fs::write(&docs_entry, text);
            let _ = fs::set_permissions(&docs_entry, fs::Permissions::from_mode(0o755));
        }
    }
    if distro.supports_apt_updates() {
        if !sync_base_files_defaults(fs_root, &home_dir) {
            panic!("Debian shell startup defaults could not be repaired; refusing guest launch");
        }
        sync_debian_package_management(fs_root);
    }
    sync_initial_plasma_defaults(fs_root);
}

/// Portal's defaults for a Plasma that hasn't started yet: in a workspace
/// still being set up, or one where a shell switch has just added Plasma.
pub(super) fn sync_initial_plasma_defaults(fs_root: &Path) {
    let username = crate::core::desktop_account::active_desktop_user(fs_root);
    let home_dir = chroot_home_dir(fs_root, &username);

    seed_plasma_locale(fs_root);
    // Configure the stock defaults before the first panel exists. Editing only
    // desktop-appletsrc cannot repair a clean install's initial default value.
    // Discover keeps its stock places when the image has it.
    let discover_installed = fs_root.join("usr/bin/plasma-discover").is_file();
    for (relative, old, new) in [
        (
            "usr/share/plasma/plasmoids/org.kde.plasma.taskmanager/contents/config/main.xml",
            "applications:org.kde.discover.desktop,",
            "",
        ),
        (
            "usr/share/plasma/plasmoids/org.kde.plasma.kickoff/contents/config/main.xml",
            "org.kde.kontact.desktop,",
            "",
        ),
        (
            "usr/share/plasma/plasmoids/org.kde.plasma.kickoff/contents/config/main.xml",
            ",org.kde.discover.desktop",
            "",
        ),
    ] {
        if discover_installed && old.contains("org.kde.discover.desktop") {
            continue;
        }
        let path = fs_root.join(relative);
        if let Ok(text) = fs::read_to_string(&path) {
            if text.contains(old) {
                let _ = fs::write(path, text.replace(old, new));
            }
        }
    }

    // Newer Plasma compiles those defaults into its applets, so set the
    // panel's launchers with its own layout update hook as well.
    let updates = fs_root.join("usr/share/plasma/shells/org.kde.plasma.desktop/contents/updates");
    if updates.is_dir() {
        let script = updates.join("portal_panel_launchers.js");
        if let Err(error) = fs::write(
            &script,
            include_str!("../../../assets/portal-panel-launchers.js"),
        ) {
            log::warn!("Could not install {}: {error}", script.display());
        }
    }

    // Disable screen locking completely: Android/OxygenOS owns device security.
    let config_dir = home_dir.join(".config");
    let _ = fs::create_dir_all(&config_dir);
    let kdeglobals = config_dir.join("kdeglobals");
    upsert_kconfig_value(
        &kdeglobals,
        "KDE Action Restrictions][$i",
        "action/lock_screen",
        "false",
    );

    // Plasma's stock panel pins Discover even when this deliberately minimal
    // image has no package-management backend. Migrate that one dead launcher
    // to Dolphin once, then leave subsequent user panel customisation alone.
    let panel_marker = home_dir.join(".local/state/portal/panel-launchers-v2");
    if !panel_marker.exists()
        && config_dir
            .join("plasma-org.kde.plasma.desktop-appletsrc")
            .is_file()
    {
        let appletsrc = config_dir.join("plasma-org.kde.plasma.desktop-appletsrc");
        if let Ok(content) = fs::read_to_string(&appletsrc) {
            let discover_available = fs_root.join("usr/bin/plasma-discover").is_file();
            let dolphin_available = fs_root.join("usr/bin/dolphin").is_file();
            let mut changed = false;
            let mut lines = Vec::new();
            for line in content.lines() {
                if let Some(value) = line.strip_prefix("launchers=") {
                    let mut launchers: Vec<&str> = value
                        .split(',')
                        .filter(|entry| {
                            discover_available || *entry != "applications:org.kde.discover.desktop"
                        })
                        .collect();
                    if dolphin_available
                        && !launchers.contains(&"applications:org.kde.dolphin.desktop")
                        && !launchers.contains(&"preferred://filemanager")
                    {
                        let at = launchers
                            .iter()
                            .position(|entry| entry.starts_with("preferred://"))
                            .unwrap_or(launchers.len());
                        launchers.insert(at, "applications:org.kde.dolphin.desktop");
                    }
                    let replacement = format!("launchers={}", launchers.join(","));
                    changed |= replacement != line;
                    lines.push(replacement);
                } else {
                    lines.push(line.to_string());
                }
            }
            if changed {
                fs::write(&appletsrc, format!("{}\n", lines.join("\n")))
                    .expect("Failed to repair the default panel launchers");
            }
        }
        if let Some(parent) = panel_marker.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(panel_marker, "migrated\n");
    }
    let kscreenlockerrc = config_dir.join("kscreenlockerrc");
    upsert_kconfig_value(&kscreenlockerrc, "Daemon][$i", "Autolock", "false");
    upsert_kconfig_value(&kscreenlockerrc, "Daemon][$i", "LockOnResume", "false");
    upsert_kconfig_value(&kscreenlockerrc, "Daemon][$i", "Timeout", "0");
}

/// Give the guest's `/etc/fstab` the root entry an installed system has,
/// naming the block device the rootfs really lives on (the same one the
/// guest's mount table shows).
fn sync_root_fstab_entry(fs_root: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::metadata(fs_root) else {
        return;
    };
    let (maj, min) = crate::core::drm_nodes::dev_major_minor(meta.dev());
    let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") else {
        return;
    };
    let Some((source, fstype)) =
        crate::core::guest_procfs::parse_mount_block_source(&mountinfo, maj, min)
    else {
        return;
    };
    let path = fs_root.join("etc/fstab");
    if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
        return;
    }
    if let Err(error) = crate::core::user_file::edit(&path, |existing| {
        crate::core::guest_procfs::render_fstab_root(existing, &source, &fstype)
    }) {
        log::warn!("guest /etc/fstab root entry could not be written: {error}");
    }
}

pub fn sync_session_runtime_files(fs_root: &Path, ui_scale: i32) {
    sync_guest_session_directories(fs_root).expect("Failed to create guest session directories");
    // A committed desktop is user-owned. Only the still-uncommitted first-run
    // image may receive defaults, panel migration, or home/config repairs.
    if !crate::core::provisioning::RuntimeArtifact::is_installed(fs_root) {
        sync_initial_desktop_defaults(fs_root);
    }
    sync_portal_runtime_assets(fs_root, ui_scale);
    sync_plasma_settings_modules(fs_root);
    repair_owner_only_portal_paths(fs_root);
    sync_root_fstab_entry(fs_root);
    if crate::core::config::active_distro().supports_apt_updates() {
        if let Err(error) = super::system_updates::sync_apt_policy(fs_root) {
            log::error!("Could not pin Portal's platform packages: {error:#}");
        }
    }
    // A pacman killed with the last session (or by Android) leaves its lock,
    // and then every pacman in a terminal refuses to start.
    if crate::core::config::active_distro().uses_pacman() {
        if let Err(error) = super::system_updates::clear_stale_pacman_lock(fs_root) {
            log::warn!("Left pacman's lock in place: {error:#}");
        }
    }

    sync_guest_network_config(fs_root);
    sync_android_timezone(fs_root);
    browser::repair_mozilla_profiles(fs_root);
    browser::sync_gecko_profiles(fs_root);
    if crate::android::anland::active_renderer() == crate::android::anland::RendererKind::Anland {
        browser::sync_chromium_webgpu(fs_root);
    }
}

/// Run Portal-owned session support behind the same recoverable boundary used
/// by first setup. User desktop defaults are applied only before commitment.
pub fn try_sync_session_runtime_files(fs_root: &Path, ui_scale: i32) -> anyhow::Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        sync_session_runtime_files(fs_root, ui_scale);
    }))
    .map_err(|payload| {
        anyhow::anyhow!(
            "guest session integration failed: {}",
            panic_text(payload.as_ref())
        )
    })
    .and_then(|()| match validate_required_session_files(fs_root) {
        // Setup must leave a complete system. Afterwards the user may remove
        // packages and an update may be cut off: start what is there, as any
        // Linux does, and let the session say what it can't do without.
        Err(missing) if crate::core::provisioning::RuntimeArtifact::is_installed(fs_root) => {
            log::warn!("launch: {missing:#}");
            diagnostics::host_event("launch", &format!("session-files {missing:#}"));
            Ok(())
        }
        checked => checked,
    })
}

/// The only privileged boundary for the graphical login.  The helper owns
/// account validation, one-time non-destructive root-profile import, and
/// private runtime/session directories; Plasma itself is never run as root.
///
/// `stop` ends it early: a cache rebuild or a package server that doesn't
/// answer must not hold up a retry or another workspace.
pub fn prepare_desktop_login(migrate_legacy: bool, stop: Arc<Signal>) -> anyhow::Result<()> {
    super::desktop_account::restore_renamed_login(&rootfs())?;
    let distro = crate::core::config::active_distro();
    let mode = if migrate_legacy {
        "--migrate"
    } else {
        "--prepare"
    };
    let command = if distro.supports_apt_updates() {
        ensure_apt_lock_wait(&rootfs());
        ensure_desktop_services(&rootfs(), stop.clone())?;
        sync_firefox_esr_diversion(&rootfs());
        // The cache script owns its versioned marker. Check it in the same guest
        // invocation as account preparation so warm logins avoid a second engine start.
        format!(
            "/usr/local/bin/localdesktop-system-caches && exec /usr/local/bin/localdesktop-prepare-login {mode}"
        )
    } else {
        format!("exec /usr/local/bin/localdesktop-prepare-login {mode}")
    };
    // The caches take a slow tablet a while after an upgrade.
    let spec = ProcessSpec::new(command).with_time_limit(std::time::Duration::from_secs(300));
    let output = GuestRuntime::active().execute(spec, None, Some(stop));
    anyhow::ensure!(
        output.status.success(),
        "{} desktop cache or account preparation failed: {}",
        distro.short_name(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

const DESKTOP_SERVICE_PACKAGES: &[&str] = &[
    "xdg-desktop-portal",
    "xdg-desktop-portal-kde",
    "xdg-desktop-portal-gtk",
    "xdg-utils",
];

/// Install the freedesktop/KDE session integration once at the privileged
/// boundary. A later user removal is respected: the marker prevents cold
/// launches from reinstalling packages or rewriting desktop preferences.
fn ensure_desktop_services(root: &Path, stop: Arc<Signal>) -> anyhow::Result<()> {
    let marker = root.join("var/lib/localdesktop/desktop-services-v1");
    if marker.is_file() {
        return Ok(());
    }
    let installed = installed_dpkg_packages(root)?;
    if DESKTOP_SERVICE_PACKAGES
        .iter()
        .any(|package| !installed.contains(*package))
    {
        if !root.join(DPKG_INFO_MIGRATION_MARKER).is_file() {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                sync_debian_package_management(root)
            }))
            .map_err(|payload| {
                anyhow::anyhow!(
                    "existing Debian package state could not be prepared for desktop services: {}",
                    panic_text(payload.as_ref())
                )
            })?;
        }
        validate_optional_app_apt_setup(root)?;
        let command = "dpkg --configure -a && apt-get update && apt-get install -y --no-remove --no-install-recommends --fix-broken && apt-get install -y --no-remove --no-install-recommends xdg-desktop-portal xdg-desktop-portal-kde xdg-desktop-portal-gtk xdg-utils";
        let output = GuestRuntime::active().execute(
            // An interrupted run is finished by the next one's `dpkg --configure`.
            ProcessSpec::new(command)
                .with_env("DEBIAN_FRONTEND", "noninteractive")
                .with_time_limit(std::time::Duration::from_secs(1800)),
            None,
            Some(stop),
        );
        anyhow::ensure!(
            output.status.success(),
            "Debian portal/desktop service installation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let installed = installed_dpkg_packages(root)?;
    anyhow::ensure!(
        DESKTOP_SERVICE_PACKAGES
            .iter()
            .all(|package| installed.contains(*package)),
        "Debian desktop portal services are not fully installed"
    );
    let temporary = marker.with_extension("tmp");
    fs::write(&temporary, b"installed\n")?;
    fs::File::open(&temporary)?.sync_all()?;
    fs::rename(&temporary, &marker)?;
    fs::File::open(
        marker
            .parent()
            .context("Missing desktop service marker parent")?,
    )?
    .sync_all()?;
    Ok(())
}

/// `/usr/bin/firefox` laid out the way Debian's `firefox-esr` expects. ESR
/// ships a `/usr/bin/firefox` wrapper that runs `/usr/bin/firefox.real` when
/// it exists and ESR otherwise, and its preinst diverts every other package's
/// `/usr/bin/firefox` there, so Mozilla's `firefox` lands on `firefox.real`
/// and `firefox` starts it. The image unpacks ESR without running its preinst,
/// so the diversion is added here (`--no-rename`: the file in place is ESR's
/// own wrapper). Earlier Portal builds diverted on behalf of `firefox` to
/// `/usr/bin/firefox.debian-esr` instead, which made ESR's preinst fail on
/// every ESR upgrade; that layout is moved over.
const FIREFOX_ESR_DIVERSION: &str = r#"if dpkg-divert --list /usr/bin/firefox | grep -q ' by firefox$'; then
        mv -f /usr/bin/firefox /usr/bin/firefox.real &&
        dpkg-divert --package firefox --no-rename --remove /usr/bin/firefox &&
        mv -f /usr/bin/firefox.debian-esr /usr/bin/firefox
    fi &&
    if dpkg -s firefox-esr >/dev/null 2>&1 && ! dpkg-divert --list /usr/bin/firefox | grep -q .; then
        dpkg-divert --package firefox-esr --no-rename --divert /usr/bin/firefox.real --add /usr/bin/firefox
    fi"#;

/// Mozilla's Firefox from packages.mozilla.org, the browser Portal defaults
/// to (see `guest_browser::BROWSER_DESKTOP_IDS`); the image's Debian
/// `firefox-esr` stays as the fallback (see `FIREFOX_ESR_DIVERSION` for how
/// the two share `/usr/bin/firefox`). The signing key must be exactly
/// Mozilla's published one. Not fatal: the desktop starts with ESR and a later
/// launch retries; once installed, the marker keeps a user's removal from
/// being undone.
const MOZILLA_FIREFOX_INSTALL: &str = r#"curl --fail --location --retry 2 --proto '=https' --proto-redir '=https' --tlsv1.2 \
        --output /tmp/portal-mozilla-key.asc.part \
        https://packages.mozilla.org/apt/repo-signing-key.gpg &&
    gpg --batch --with-colons --show-keys /tmp/portal-mozilla-key.asc.part >/tmp/portal-mozilla-key.colons &&
    test "$(grep -c '^pub:' /tmp/portal-mozilla-key.colons)" = 1 &&
    test "$(grep '^fpr:' /tmp/portal-mozilla-key.colons | head -n 1 | cut -d: -f10)" = 35BAA0B33E9EB396F59CA838C0BA5CE6DC6315A3 &&
    rm -f /tmp/portal-mozilla-key.colons &&
    install -d -m 0755 /etc/apt/keyrings &&
    install -m 0644 /tmp/portal-mozilla-key.asc.part /etc/apt/keyrings/packages.mozilla.org.asc &&
    rm -f /tmp/portal-mozilla-key.asc.part &&
    printf '%s\n' 'deb [arch=arm64 signed-by=/etc/apt/keyrings/packages.mozilla.org.asc] https://packages.mozilla.org/apt mozilla main' \
        >/etc/apt/sources.list.d/mozilla.list &&
    apt-get update &&
    apt-get install -y --no-remove --no-install-recommends firefox"#;

/// Everyday tools the runtime image lacks, installed once.
///
/// `pipewire-alsa` routes ALSA-only programs (some games, Java and Wine
/// builds, `aplay`) to Portal's PipeWire; without it they find no default
/// sound device. `python3-tk` is what Python courses' turtle and GUI
/// exercises import. The rest are what terminal tutorials and scripts take
/// for granted. Not fatal: offline, the desktop starts and a later launch
/// retries.
const DESKTOP_EXTRA_PACKAGES: &[&str] = &[
    "pipewire-alsa",
    "pulseaudio-utils",
    "alsa-utils",
    "python3-tk",
    "iproute2",
    "iputils-ping",
    "man-db",
    "nano",
    "less",
    "htop",
    "file",
    "git",
    "libnotify-bin",
    "xclip",
];

/// man-db's trigger rebuilds the whole manual index after every package
/// change, which slows every install; `man` itself does not need it.
const MAN_DB_NO_AUTO_UPDATE: &str =
    "echo 'man-db man-db/auto-update boolean false' | debconf-set-selections";

/// The background installs run behind the desktop, so logging out (which
/// closes Portal), a crash or Android can stop one inside dpkg. dpkg then
/// refuses every later install, these jobs' retries and the user's own
/// `sudo apt install` included, until the interrupted work is finished.
fn finish_interrupted_package_work(root: &Path) {
    if !dpkg_work_pending(root) {
        return;
    }
    log::info!("dpkg was interrupted; finishing its work before installing");
    let command = format!(
        "{MAN_DB_NO_AUTO_UPDATE}; {}",
        crate::core::optional_apps::FINISH_INTERRUPTED_DPKG
    );
    let output = GuestRuntime::new(root).execute(
        ProcessSpec::new(command).with_env("DEBIAN_FRONTEND", "noninteractive"),
        None,
        None,
    );
    if !output.status.success() {
        log::warn!(
            "interrupted package work could not be finished: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Read from the host, so a normal launch starts no guest process for it.
fn dpkg_work_pending(root: &Path) -> bool {
    let database = root.join("var/lib/dpkg");
    // dpkg journals each step here and empties it once the step completes.
    let journaled =
        fs::read_dir(database.join("updates")).is_ok_and(|mut entries| entries.next().is_some());
    journaled
        || fs::symlink_metadata(root.join("usr/bin/awk")).is_err()
        || fs::read(database.join("status")).is_ok_and(|status| {
            crate::core::optional_apps::has_unfinished_packages(&String::from_utf8_lossy(&status))
        })
}

/// The image leaves out packages other installed packages depend on
/// (systemd, udev, libglib2.0-data; see EXCLUDE_PACKAGES in
/// scripts/build_debian_rootfs.py), so apt refuses every install until its
/// dependencies are repaired. First setup used to do that while installing
/// xdg-desktop-portal; with those packages in the image, a setup without
/// optional apps runs no apt at all, and the extras, Mozilla's Firefox and
/// the user's own `sudo apt install` all failed. Runs once, before them.
fn repair_package_dependencies(root: &Path, current: &dyn Fn() -> bool) {
    let marker = root.join("var/lib/localdesktop/package-dependencies-v1");
    if marker.is_file() {
        return;
    }
    if let Err(error) = validate_optional_app_apt_setup(root)
        .and_then(|()| super::system_updates::sync_apt_policy(root))
    {
        log::warn!("package dependencies: apt is not ready: {error:#}");
        return;
    }
    let command = format!(
        "{MAN_DB_NO_AUTO_UPDATE}; apt-get check >/dev/null 2>&1 || \
         (dpkg --configure -a && apt-get update && \
          apt-get install -y --no-remove --no-install-recommends --fix-broken)"
    );
    let output = GuestRuntime::new(root).execute(
        ProcessSpec::new(command).with_env("DEBIAN_FRONTEND", "noninteractive"),
        None,
        None,
    );
    if !output.status.success() {
        log::warn!(
            "package dependencies could not be repaired; a later launch retries: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    if !current() {
        return;
    }
    if let Err(error) = fs::write(&marker, b"repaired\n") {
        log::warn!("package dependency marker could not be written: {error}");
    }
}

/// Plasma's battery and brightness widgets. Debian ships them in
/// `powerdevil`, which plasma-workspace only recommends, so images built
/// without recommends lack them and the tray never shows the battery that
/// `portal-upower` publishes. Only the widgets are wanted: the PowerDevil
/// daemon stays off (its autostart entry is hidden in the desktop user's
/// config). Installed once; a later removal is respected. Not fatal:
/// offline, a later launch retries. Blocks its caller, like
/// `provision_ibus_packages`, so it never races another apt job.
fn ensure_battery_widget(root: &Path, current: &dyn Fn() -> bool) {
    if !crate::core::config::active_distro().supports_apt_updates() {
        return;
    }
    let marker = root.join("var/lib/localdesktop/battery-widget-v1");
    if marker.is_file() {
        return;
    }
    // The widget's QML is in powerdevil-data, which outlives a removed
    // powerdevil; its plugin is in powerdevil itself, so ask dpkg.
    let installed = |root: &Path| {
        installed_dpkg_packages(root).is_ok_and(|packages| packages.contains("powerdevil"))
    };
    if !installed(root) {
        let output = GuestRuntime::new(root).execute(
            ProcessSpec::new(format!(
                "{MAN_DB_NO_AUTO_UPDATE}; apt-get update && apt-get install -y --no-remove --no-install-recommends powerdevil"
            ))
            .with_env("DEBIAN_FRONTEND", "noninteractive"),
            None,
            None,
        );
        if !output.status.success() || !installed(root) {
            log::warn!(
                "battery widget (powerdevil) could not be installed; a later launch retries: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        log::info!("battery widget installed; Plasma shows it from its next start");
    }
    if !current() {
        return;
    }
    if let Err(error) = fs::write(&marker, b"installed\n") {
        log::warn!("battery widget marker could not be written: {error}");
    }
}

fn ensure_desktop_extras(root: &Path, current: &dyn Fn() -> bool) {
    let marker = root.join("var/lib/localdesktop/desktop-extras-v1");
    if marker.is_file() {
        return;
    }
    let missing: Vec<&str> = match installed_dpkg_packages(root) {
        Ok(installed) => DESKTOP_EXTRA_PACKAGES
            .iter()
            .copied()
            .filter(|package| !installed.contains(*package))
            .collect(),
        Err(error) => {
            log::warn!("desktop extras: package state unreadable: {error:#}");
            return;
        }
    };
    if !missing.is_empty() {
        let command = format!(
            "{MAN_DB_NO_AUTO_UPDATE}; apt-get update && apt-get install -y --no-remove --no-install-recommends {}",
            missing.join(" ")
        );
        let output = GuestRuntime::new(root).execute(
            ProcessSpec::new(command).with_env("DEBIAN_FRONTEND", "noninteractive"),
            None,
            None,
        );
        if !output.status.success() {
            log::warn!(
                "desktop extras ({}) could not be installed; a later launch retries: {}",
                missing.join(" "),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
    }
    // A later removal by the user is respected: the marker stops retries.
    if !current() {
        return;
    }
    if let Err(error) = fs::write(&marker, b"installed\n") {
        log::warn!("desktop extras marker could not be written: {error}");
    }
}

/// A versioned, retryable upgrade for common toolkit plugins. It runs with
/// the existing package jobs after Plasma starts, so an offline upgrade
/// retains the working Xwayland path. Respect later deliberate removals.
fn ensure_app_compatibility(root: &Path, current: &dyn Fn() -> bool) {
    use crate::core::guest_compat::{install_command, MARKER, PACKAGES};
    let marker = root.join(MARKER);
    if marker.is_file() {
        return;
    }
    let installed = match installed_dpkg_packages(root) {
        Ok(installed) => installed,
        Err(error) => {
            log::warn!("Desktop toolkit package state unavailable: {error:#}");
            return;
        }
    };
    if PACKAGES.iter().any(|package| !installed.contains(*package)) {
        let result = GuestRuntime::new(root).execute(
            ProcessSpec::new(install_command()).with_env("DEBIAN_FRONTEND", "noninteractive"),
            None,
            None,
        );
        if !result.status.success() {
            log::warn!(
                "Desktop toolkit upgrade deferred; retrying next launch: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
    }
    if !installed_dpkg_packages(root)
        .is_ok_and(|packages| PACKAGES.iter().all(|package| packages.contains(*package)))
    {
        return;
    }
    if !current() {
        return;
    }
    let temporary = marker.with_extension("tmp");
    if let Err(error) =
        fs::write(&temporary, b"installed\n").and_then(|()| fs::rename(&temporary, &marker))
    {
        log::warn!("Desktop toolkit upgrade marker unavailable: {error}");
    }
}

/// Every launch, so the old `.debian-esr` layout is moved over and an ESR
/// reinstalled since gets its diversion; a dpkg state file read skips the
/// guest call when nothing is to do. Returns whether the layout is right.
fn sync_firefox_esr_diversion(root: &Path) -> bool {
    let diversions = fs::read_to_string(root.join("var/lib/dpkg/diversions")).unwrap_or_default();
    let esr_diverted = diversions
        .lines()
        .any(|line| line == "/usr/bin/firefox.real");
    let esr_installed =
        installed_dpkg_packages(root).is_ok_and(|installed| installed.contains("firefox-esr"));
    if (esr_installed && !esr_diverted) || diversions.contains("/usr/bin/firefox.debian-esr") {
        let output =
            GuestRuntime::new(root).execute(ProcessSpec::new(FIREFOX_ESR_DIVERSION), None, None);
        if !output.status.success() {
            log::warn!(
                "/usr/bin/firefox diversion could not be set up: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return false;
        }
    }
    true
}

/// apt in the guest waits for a busy dpkg lock instead of failing at once:
/// Portal's background installs (IBus, extras, Firefox, deferred apps) and
/// the user's own apt can then overlap safely.
fn ensure_apt_lock_wait(root: &Path) {
    let path = root.join("etc/apt/apt.conf.d/50portal-lock-wait");
    if path.is_file() {
        return;
    }
    if let Err(error) = fs::write(&path, "DPkg::Lock::Timeout \"600\";\n") {
        log::warn!("apt lock wait could not be configured: {error}");
    }
}

/// Downloads the desktop can start without (everyday tools, Mozilla's
/// Firefox, optional apps first setup deferred) run here, behind the running
/// desktop instead of in front of it. Each keeps its own marker, so an
/// offline launch simply leaves it for the next one.
///
/// The launch guard joins this worker before releasing the active workspace.
/// Never cancel inside a package transaction. The switch and update gates
/// reject new shutdowns while the package mutex is held.
pub fn spawn_background_installs(cancel: Arc<Signal>) -> JoinHandle<()> {
    use crate::core::workspaces::{MaintenanceOwner, Registry};
    let files = Path::new(APP_FILES_ROOT);
    let owner = MaintenanceOwner::capture(files, Registry::load(files).active());
    thread::spawn(move || {
        let root = owner.root.clone();
        let started = std::time::Instant::now();
        let current = || {
            !crate::android::workspace_switch::in_progress()
                && !super::system_updates::update_in_progress()
                && Registry::read(files).is_ok_and(|registry| {
                    owner.ready(
                        registry.active(),
                        &rootfs(),
                        started.elapsed(),
                        cancel.is_raised(),
                    )
                })
        };
        let delay = MaintenanceOwner::DELAY;
        while started.elapsed() < delay {
            if cancel.is_raised() {
                return;
            }
            signal::wait(&[&cancel], &[], Some(delay.saturating_sub(started.elapsed())));
        }
        if !current() {
            return;
        }
        if owner.workspace.distro.supports_apt_updates() {
            let _apt = loop {
                if !current() {
                    return;
                }
                if let Some(lock) = super::system_updates::try_package_lock() {
                    break lock;
                }
                thread::park_timeout(Duration::from_millis(250));
            };
            let steps: &[fn(&Path, &dyn Fn() -> bool)] = &[
                |root, _| finish_interrupted_package_work(root),
                repair_package_dependencies,
                |root, _| provision_ibus_packages(root),
                ensure_app_compatibility,
                ensure_desktop_extras,
                ensure_battery_widget,
            ];
            for step in steps {
                if !current() {
                    return;
                }
                step(&root, &current);
            }
            if current() && sync_firefox_esr_diversion(&root) && current() {
                install_mozilla_firefox(&root, &current);
            }
        }
        if current() {
            refresh_chromium_entries(&root);
        }
        if current() {
            queue_deferred_optional_apps();
        }
    })
}

/// Mozilla's Firefox before the first desktop, so the first Firefox the
/// user opens is it rather than the image's ESR fallback. Not fatal: offline,
/// `spawn_background_installs` retries on a later launch.
fn setup_mozilla_firefox(_: &SetupOptions) -> StageOutput {
    if !crate::core::config::active_distro().supports_apt_updates() {
        return None;
    }
    Some(thread::spawn(|| {
        let root = &rootfs();
        // A resumed setup may follow one stopped inside dpkg.
        finish_interrupted_package_work(root);
        // The image's apt state has unmet dependencies until this repair.
        repair_package_dependencies(root, &|| true);
        if sync_firefox_esr_diversion(root) {
            install_mozilla_firefox(root, &|| true);
        }
        Ok(())
    }))
}

/// Shadows Debian's ESR menu entry while Mozilla's Firefox is installed, so
/// the menu and taskbar offer one Firefox. ESR itself stays installed as what
/// `/usr/bin/firefox` falls back to; removing Mozilla's build brings its entry
/// back on the next launch. The override is ESR's own entry plus `NoDisplay`:
/// KDE skips a `Hidden=true` override and falls back to `/usr/share`'s copy.
const FIREFOX_ESR_MENU_OVERRIDE: &str = "usr/local/share/applications/firefox-esr.desktop";
const FIREFOX_ESR_MENU_ENTRY: &str = "usr/share/applications/firefox-esr.desktop";

fn firefox_esr_menu_override(esr_entry: &str) -> String {
    let mut text = String::from(
        "# Managed by Portal: Mozilla's Firefox is installed; ESR stays as its fallback.\n",
    );
    for line in esr_entry
        .lines()
        .filter(|line| !line.starts_with("NoDisplay="))
    {
        text.push_str(line);
        text.push('\n');
        if line == "[Desktop Entry]" {
            text.push_str("NoDisplay=true\n");
        }
    }
    text
}

fn sync_firefox_esr_menu_entry(root: &Path) {
    let path = root.join(FIREFOX_ESR_MENU_OVERRIDE);
    let current = fs::read_to_string(&path).ok();
    let esr_entry = fs::read_to_string(root.join(FIREFOX_ESR_MENU_ENTRY)).ok();
    let result = if let (true, Some(esr_entry)) =
        (root.join("usr/lib/firefox/firefox").is_file(), esr_entry)
    {
        let wanted = firefox_esr_menu_override(&esr_entry);
        if current.as_deref() == Some(wanted.as_str()) {
            return;
        }
        fs::create_dir_all(path.parent().expect("override path has a parent"))
            .and_then(|()| fs::write(&path, wanted))
    } else if current.is_some_and(|text| text.contains("Managed by Portal")) {
        fs::remove_file(&path)
    } else {
        return;
    };
    if let Err(error) = result {
        log::warn!("Firefox ESR menu entry could not be synced: {error}");
    }
}

fn install_mozilla_firefox(root: &Path, current: &dyn Fn() -> bool) {
    install_mozilla_firefox_package(root, current);
    if current() {
        sync_firefox_esr_menu_entry(root);
    }
}

fn install_mozilla_firefox_package(root: &Path, current: &dyn Fn() -> bool) {
    let marker = root.join("var/lib/localdesktop/mozilla-firefox-v1");
    if marker.is_file() {
        return;
    }
    let installed = match installed_dpkg_packages(root) {
        Ok(installed) => installed.contains("firefox"),
        Err(error) => {
            log::warn!("Mozilla Firefox: package state unreadable: {error:#}");
            return;
        }
    };
    if !installed {
        let output = GuestRuntime::new(root).execute(
            ProcessSpec::new(MOZILLA_FIREFOX_INSTALL).with_env("DEBIAN_FRONTEND", "noninteractive"),
            None,
            None,
        );
        if !output.status.success() {
            log::warn!(
                "Mozilla Firefox install failed; Firefox ESR stays the browser until a later launch: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        browser::sync_firefox_config(root);
    }
    if !current() {
        return;
    }
    if let Err(error) = fs::write(&marker, b"installed\n") {
        log::warn!("Mozilla Firefox marker could not be written: {error}");
    }
}

fn setup_desktop_login(_: &SetupOptions) -> StageOutput {
    Some(thread::spawn(|| {
        prepare_desktop_login(false, Arc::new(Signal::new()))
    }))
}

fn validate_required_session_files(fs_root: &Path) -> anyhow::Result<()> {
    let distro = crate::core::config::active_distro();
    if distro == crate::core::distro::GuestDistro::ArchArm
        && crate::core::distro::arch_console_selected(fs_root)
    {
        for relative in [
            "usr/bin/foot",
            "usr/local/bin/portal-session",
            "usr/local/lib/portal/portal-console",
        ] {
            anyhow::ensure!(
                fs_root.join(relative).is_file(),
                "Missing console component: {relative}"
            );
        }
        return Ok(());
    }
    if distro == crate::core::distro::GuestDistro::ArchArm
        && super::optional_apps::arch_hyprland_selected(fs_root)
    {
        for relative in [
            "tmp/.X11-unix",
            "var/tmp",
            "usr/local/bin/portal-session",
            "usr/local/bin/portal-ime-bridge",
            "usr/local/lib/portal/portal-hyprland-session",
            "usr/local/lib/portal/portal-hyprland.lua",
            "usr/local/lib/portal/hypr-bin/systemctl",
            "usr/local/lib/portal/anland/libaquamarine.so.15",
            "usr/local/lib/portal/anland/libdisplay-info.so.3",
            "usr/bin/Hyprland",
            "usr/bin/start-hyprland",
            "usr/bin/Xwayland",
            "usr/bin/wl-copy",
            "usr/bin/wl-paste",
            PIPEWIRE_CLIENT_NO_RT_PATHS[0],
            PIPEWIRE_CLIENT_NO_RT_PATHS[1],
        ] {
            anyhow::ensure!(
                fs_root.join(relative).exists(),
                "Required Arch Hyprland session path is missing: {relative}"
            );
        }
        return Ok(());
    }
    if distro == crate::core::distro::GuestDistro::Omarchy {
        for relative in [
            "tmp/.X11-unix",
            "var/tmp",
            "usr/local/bin/startplasma-localdesktop",
            "usr/local/bin/portal-session",
            "usr/local/bin/portal-ime-bridge",
            "usr/local/lib/portal/portal-omarchy-session",
            "usr/local/lib/portal/portal-omarchy.lua",
            "usr/local/lib/portal/portal-omarchy-gpu",
            "usr/local/lib/portal/omarchy-bin/systemctl",
            "usr/local/lib/portal/anland/libaquamarine.so.15",
            "usr/local/lib/portal/anland/libdisplay-info.so.3",
            "usr/bin/Hyprland",
            "usr/bin/start-hyprland",
            PIPEWIRE_CLIENT_NO_RT_PATHS[0],
            PIPEWIRE_CLIENT_NO_RT_PATHS[1],
        ] {
            anyhow::ensure!(
                fs_root.join(relative).exists(),
                "Required Omarchy session path is missing: {relative}"
            );
        }
        return Ok(());
    }
    for relative in [
        "tmp/.X11-unix",
        "tmp/.ICE-unix",
        "var/tmp",
        "usr/local/bin/startplasma-localdesktop",
        "usr/local/bin/localdesktop-plasmashell-supervisor",
        "etc/xdg/autostart/org.kde.plasmashell.desktop",
        "usr/local/bin/kwin_wayland",
        "usr/local/bin/start-localdesktop-recovery",
        "usr/local/bin/localdesktop-retry-plasma",
        "usr/local/bin/portal-ime-bridge",
        PIPEWIRE_CLIENT_NO_RT_PATHS[0],
        PIPEWIRE_CLIENT_NO_RT_PATHS[1],
    ] {
        anyhow::ensure!(
            fs_root.join(relative).is_file() || fs_root.join(relative).is_dir(),
            "Required guest setup path is missing: {relative}"
        );
    }

    if !distro.uses_apk_binary_overlays() {
        for relative in [
            "usr/bin/wl-copy",
            "usr/bin/wl-paste",
            "usr/bin/kwin_wayland",
            "usr/lib/libkwin.so.6",
            "usr/bin/Xwayland",
        ] {
            anyhow::ensure!(
                fs_root.join(relative).exists(),
                "Required native guest binary is missing: {relative}"
            );
        }
        if crate::android::anland::is_anland_requested() {
            anyhow::ensure!(
                fs_root.join("usr/local/lib/portal/drmshim.so").is_file(),
                "Required Anland drmshim is missing"
            );
        }
        return Ok(());
    }

    for relative in ["usr/local/bin/wl-copy", "usr/local/bin/wl-paste"] {
        anyhow::ensure!(
            fs_root.join(relative).is_file(),
            "Required guest setup path is missing: {relative}"
        );
    }

    let kwin_dir = fs_root.join("usr/local/lib/portal");
    anyhow::ensure!(
        fs::metadata(kwin_dir.join("libkwin.so.6.3.6"))
            .map(|metadata| metadata.len() == KWIN_LIBRARY.len)
            .unwrap_or(false),
        "Required Portal KWin overlay is incomplete"
    );
    for (link, target) in [
        ("libkwin.so.6", "libkwin.so.6.3.6"),
        ("libkwin.so", "libkwin.so.6"),
    ] {
        anyhow::ensure!(
            fs::read_link(kwin_dir.join(link)).ok().as_deref() == Some(Path::new(target)),
            "Required Portal KWin symlink is incomplete: {link}"
        );
    }

    if crate::android::anland::is_anland_requested() {
        let anland_dir = fs_root.join("usr/local/lib/portal-anland");
        anyhow::ensure!(
            fs::metadata(anland_dir.join("libkwin.so.6.3.6"))
                .map(|metadata| metadata.len() == KWIN_ANLAND_LIBRARY.len)
                .unwrap_or(false),
            "Required Anland KWin library is incomplete"
        );
        for (link, target) in [
            ("libkwin.so.6", "libkwin.so.6.3.6"),
            ("libkwin.so", "libkwin.so.6"),
        ] {
            anyhow::ensure!(
                fs::read_link(anland_dir.join(link)).ok().as_deref() == Some(Path::new(target)),
                "Required Anland KWin symlink is incomplete: {link}"
            );
        }
    }
    Ok(())
}

fn validate_anland_repair_state(fs_root: &Path) -> anyhow::Result<()> {
    let distro = crate::core::config::active_distro();
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let classification = artifact.classify_runtime(fs_root);
    anyhow::ensure!(
        classification.is_trusted_recovery(),
        "Portal runtime lost its completion marker during Anland repair"
    );
    anyhow::ensure!(
        matches!(
            crate::android::anland::active_renderer(),
            crate::android::anland::RendererKind::Anland
        ),
        "Anland renderer selection is not active after repair"
    );
    if distro.uses_host_mesa_layer() {
        anyhow::ensure!(
            super::mesa_layer::is_provisioned(),
            "Mesa KGSL layer is not provisioned after Anland repair"
        );
    }
    crate::android::anland::validate_launch_contract()?;
    validate_required_session_files(fs_root)?;
    validate_firefox_anland_config(fs_root)?;

    if distro.uses_apk_binary_overlays() {
        let anland_library = fs_root.join("usr/local/lib/portal-anland/libkwin.so.6.3.6");
        anyhow::ensure!(
            KWIN_ANLAND_LIBRARY.matches_file(&anland_library),
            "Anland KWin overlay does not match the pinned Portal asset"
        );
    }
    let drmshim = fs_root.join("usr/local/lib/portal/drmshim.so");
    anyhow::ensure!(
        fs::read(&drmshim)
            .map(|bytes| bytes == DRMSHIM_BINARY)
            .unwrap_or(false),
        "Portal drmshim is missing or corrupt"
    );
    for relative in [
        "usr/local/lib/localdesktop-crash-handler.so",
        "usr/local/bin/portal-ibus-engine",
        "usr/local/lib/portal/input-method-env.sh",
        "usr/local/lib/portal/input-method-choice.sh",
        "usr/local/bin/portal-ibus-lazy",
        "usr/share/ibus/component/portal.xml",
        "usr/share/applications/portal-ime.desktop",
    ] {
        anyhow::ensure!(
            fs_root.join(relative).is_file(),
            "Required Anland session integration is missing: {relative}"
        );
    }
    Ok(())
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

fn payload_stamp_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.portal-stamp"))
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
fn sync_kwin_overlay(fs_root: &Path) {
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
pub fn library_overlay_binds(fs_root: &Path) -> Vec<crate::core::runtime::BindMount> {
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
fn sync_kwin_anland_overlay_for_repair(fs_root: &Path) -> anyhow::Result<()> {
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

/// Select Portal's profile once for runtimes that previously defaulted to the
/// extracted Debian `Profile 1.profile`.  After this migration the user's
/// selected profile is authoritative; later launches never rewrite `konsolerc`
/// or any profile launch keys.
fn migrate_konsole_profile(home_dir: &Path, guest_home: &str) {
    let config_dir = home_dir.join(".config");
    let config_path = config_dir.join("konsolerc");
    let profile_dir = home_dir.join(".local/share/konsole");
    let profile_path = profile_dir.join("LocalDesktop.profile");
    let marker = home_dir.join(".local/state/portal/konsole-profile-v2");

    write_default_file(&config_path, KONSOLE_CONFIG);
    write_default_file(
        &profile_path,
        &KONSOLE_PROFILE.replace("@HOME@", guest_home),
    );

    if marker.exists() {
        return;
    }

    let migrated = crate::core::user_file::edit(&config_path, |content| {
        let mut text = String::with_capacity(content.len());
        for line in content.lines() {
            let trimmed = line.trim_start();
            let is_legacy_default = trimmed.split_once('=').is_some_and(|(key, value)| {
                key.trim().eq_ignore_ascii_case("DefaultProfile")
                    && value.trim() == "Profile 1.profile"
            });
            if is_legacy_default {
                text.push_str(&line[..line.len() - trimmed.len()]);
                text.push_str("DefaultProfile=LocalDesktop.profile");
            } else {
                text.push_str(line);
            }
            text.push('\n');
        }
        Some(text)
    })
    .and_then(|_| {
        fs::create_dir_all(marker.parent().unwrap_or(home_dir))?;
        fs::write(&marker, "version=2\n")
    });
    // Without the marker the next launch tries again.
    if let Err(error) = migrated {
        log::warn!("Could not select Portal's Konsole profile: {error}");
    }
}

/// Start the desktop in Android's language. First install only, and only when the user has no
/// Region & Language settings yet: after that, Plasma's settings own it.
fn seed_plasma_locale(fs_root: &Path) {
    let active_user = crate::core::desktop_account::active_desktop_user(fs_root);
    let localerc = chroot_home_dir(fs_root, &active_user).join(".config/plasma-localerc");
    if localerc.exists() {
        return;
    }
    let Some(tag) = get_application_context().get_language_tag() else {
        return;
    };
    let Some(locale) = crate::core::guest_locale::plasma_locale_for(&tag) else {
        return;
    };
    if let Some(parent) = localerc.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::write(
        &localerc,
        crate::core::guest_locale::plasma_localerc(&locale),
    ) {
        Ok(()) => log::info!(
            "Seeded Plasma language {} from Android {tag}",
            locale.language
        ),
        Err(error) => log::warn!("Could not seed Plasma language from Android {tag}: {error}"),
    }
}

/// Follow Android's timezone on every launch (the APK is authoritative for it). A zone the
/// guest cannot represent, or an unexpected /etc/localtime, keeps the current guest timezone
/// rather than failing the launch.
pub(super) fn sync_android_timezone(fs_root: &Path) {
    use crate::core::guest_timezone::{sync_guest_timezone, TimezoneSync};

    let override_path = fs_root.join("var/lib/localdesktop/timezone");
    let Some(zone_id) = fs::read_to_string(override_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| get_application_context().get_timezone_id())
    else {
        log::warn!("Android timezone was unavailable; retaining the guest timezone");
        return;
    };
    match sync_guest_timezone(fs_root, &zone_id) {
        Ok(TimezoneSync::Updated) => {
            log::info!("Synchronized guest timezone from Android: {zone_id}");
        }
        Ok(TimezoneSync::Unchanged) => {}
        Err(error) => log::warn!("Retaining the guest timezone: {error}"),
    }
}

/// Keep guest network routes and configuration synchronized with Android.
pub fn sync_guest_network_config(fs_root: &Path) {
    let context = get_application_context();
    let (dns_servers, routes) = context.get_active_network();
    crate::android::guest_procfs::sync_network_routes(&routes);

    let etc_dir = fs_root.join("etc");
    let _ = fs::create_dir_all(&etc_dir);

    let resolv_conf = etc_dir.join("resolv.conf");
    // A link to a service the guest doesn't run (systemd-resolved) leaves it
    // without DNS. One whose target exists in the guest is the user's.
    if let Ok(target) = fs::read_link(&resolv_conf) {
        let in_guest = match target.strip_prefix("/") {
            Ok(relative) => fs_root.join(relative),
            Err(_) => etc_dir.join(&target),
        };
        if in_guest.is_file() {
            return finish_guest_network_config(fs_root, &etc_dir);
        }
        let _ = fs::remove_file(&resolv_conf);
    }
    let current_content = fs::read_to_string(&resolv_conf).unwrap_or_default();
    // No active resolver means offline or a network transition. Never
    // send a private lookup to a public fallback or a previous network.
    let mut resolv_content =
        String::from("# Generated by Portal from Android ConnectivityManager\n");
    for srv in &dns_servers {
        resolv_content.push_str(&format!("nameserver {srv}\n"));
    }
    // Follow Android network changes only while this file is still Portal-owned.
    // A manually replaced resolver configuration survives the next launch.
    // Upgrade the exact unmarked seed used by older unpackaged images.
    if (current_content.is_empty()
        || current_content == "nameserver 8.8.8.8\nnameserver 1.1.1.1\n"
        || current_content.starts_with("# Generated by Portal from Android ConnectivityManager\n"))
        && current_content != resolv_content
    {
        match fs::write(&resolv_conf, normalize_guest_text(&resolv_content)) {
            Ok(()) => log::info!(
                "Updated guest /etc/resolv.conf with active DNS: {:?}",
                dns_servers
            ),
            Err(error) => log::warn!("Could not update guest /etc/resolv.conf: {error}"),
        }
    }
    finish_guest_network_config(fs_root, &etc_dir);
}

fn finish_guest_network_config(fs_root: &Path, etc_dir: &Path) {
    // Ensure /etc/nsswitch.conf exists with standard host resolution
    let nsswitch = etc_dir.join("nsswitch.conf");
    if !nsswitch.exists() {
        let nsswitch_content = "passwd:         files\ngroup:          files\nshadow:         files\ngshadow:        files\n\nhosts:          files dns\nnetworks:       files\n\nprotocols:      db files\nservices:       db files\nethers:         db files\nrpc:            db files\n\nnetgroup:       nis\n";
        let _ = fs::write(&nsswitch, normalize_guest_text(nsswitch_content));
        log::info!("Seeded guest /etc/nsswitch.conf");
    }

    // Ensure /etc/hosts exists with localhost definitions
    let hosts = etc_dir.join("hosts");
    if !hosts.exists() {
        let hosts_content =
            "127.0.0.1       localhost\n::1             localhost ip6-localhost ip6-loopback\n";
        let _ = fs::write(&hosts, normalize_guest_text(hosts_content));
        log::info!("Seeded guest /etc/hosts");
    }

    // Ensure SSL CA certificates are present
    sync_guest_ssl_certificates(fs_root);
}

/// Ensure OpenSSL and standard Linux tools inside the guest have access to valid CA certificates.
pub fn sync_guest_ssl_certificates(fs_root: &Path) {
    let certs_dir = fs_root.join("etc/ssl/certs");
    let _ = fs::create_dir_all(&certs_dir);
    let ca_bundle = certs_dir.join("ca-certificates.crt");

    if !ca_bundle.exists() || fs::metadata(&ca_bundle).map(|m| m.len()).unwrap_or(0) == 0 {
        let mut bundle_data = Vec::new();
        for dir in [
            "/system/etc/security/cacerts",
            "/apex/com.android.conscrypt/cacerts",
        ] {
            let path = Path::new(dir);
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    if let Ok(content) = fs::read(entry.path()) {
                        bundle_data.extend_from_slice(&content);
                        if !content.ends_with(b"\n") {
                            bundle_data.push(b'\n');
                        }
                    }
                }
            }
        }
        if !bundle_data.is_empty() {
            let _ = fs::write(&ca_bundle, &bundle_data);
            log::info!(
                "Bundled Android system CA certificates into {}",
                ca_bundle.display()
            );
        }
    }

    // Symlink /etc/ssl/cert.pem -> certs/ca-certificates.crt
    let cert_pem = fs_root.join("etc/ssl/cert.pem");
    if !cert_pem.exists() {
        let _ = symlink("certs/ca-certificates.crt", &cert_pem);
    }

    // Symlink /usr/lib/ssl -> /etc/ssl
    let usr_lib = fs_root.join("usr/lib");
    let _ = fs::create_dir_all(&usr_lib);
    let usr_lib_ssl = usr_lib.join("ssl");
    if !usr_lib_ssl.exists() {
        let _ = symlink("/etc/ssl", &usr_lib_ssl);
    }
}

/// Repair the complete IBus bridge on older/partial images. Fresh images
/// include these dependencies. Check actual components rather than the old
/// completion marker or daemon alone, so a missing binding/client plugin is
/// repaired on the next launch too. Blocks its caller, a setup stage's thread
/// or the background installs, so no apt job here outlives its turn and races
/// the next one: the provisional first session starts those installs as well.
fn provision_ibus_packages(fs_root: &Path) {
    if !crate::core::config::active_distro().supports_apt_updates() {
        return;
    }
    const REQUIRED: &[&str] = &[
        "usr/bin/ibus-daemon",
        "usr/bin/ibus",
        "usr/lib/python3/dist-packages/gi/__init__.py",
        "usr/lib/aarch64-linux-gnu/girepository-1.0/IBus-1.0.typelib",
        "usr/lib/aarch64-linux-gnu/qt5/plugins/platforminputcontexts/libibusplatforminputcontextplugin.so",
        "usr/lib/aarch64-linux-gnu/qt6/plugins/platforminputcontexts/libibusplatforminputcontextplugin.so",
    ];
    if REQUIRED.iter().all(|path| fs_root.join(path).is_file()) {
        return;
    }
    let output = GuestRuntime::new(fs_root).execute(
        ProcessSpec::new("DEBIAN_FRONTEND=noninteractive apt-get update >>/tmp/portal-ibus-provision.log 2>&1 && DEBIAN_FRONTEND=noninteractive apt-get install -y ibus gir1.2-ibus-1.0 python3-gi libqt5gui5t64 qt6-qpa-plugins >>/tmp/portal-ibus-provision.log 2>&1"),
        None,
        None,
    );
    if output.status.success() && REQUIRED.iter().all(|path| fs_root.join(path).is_file()) {
        log::info!("IBus input-method bridge dependencies ready");
    } else {
        log::warn!(
            "IBus dependency repair deferred (status {:?}); retrying on a later launch",
            output.status.code()
        );
    }
}

fn setup_mesa_layer(options: &SetupOptions) -> StageOutput {
    // QPainter sessions and distros with native KGSL Mesa skip the host layer.
    if !crate::android::anland::is_anland_requested()
        || !crate::core::config::active_distro().uses_host_mesa_layer()
    {
        return None;
    }
    if super::mesa_layer::is_provisioned() {
        return None;
    }
    // Heavy work belongs in the spawned thread so the setup UI stays live
    // during the ~11 MB download/verify/extract/promote. The stage
    // completes (success or clearly reported failure) before Plasma setup
    // runs, so KWin can never launch while provisioning is unfinished.
    let report = options.progress.clone();
    let (at, _) = stage_span("mesa-kgsl-layer", options);
    Some(thread::spawn(move || {
        super::mesa_layer::provision_with_progress(|message| {
            diagnostics::host_event("mesa-provisioning", &message);
            // Mesa keeps detailed failure text in native diagnostics. Do not
            // let its low-level error string briefly become installer copy.
            let display_message = if message.starts_with("Mesa layer unavailable:") {
                "Preparing Portal graphics…".to_string()
            } else {
                message
            };
            report(ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                at,
                display_message,
            ));
        })
    }))
}

/// Portal's KGSL Mesa for Flatpak apps (the GL.portal extension, every
/// supported runtime branch), installed before the desktop first starts so
/// a Flatpak app the user installs later gets GPU GL from its first launch
/// instead of the runtime's CPU-bound llvmpipe. Never fails setup: each
/// session start repeats the install while it is incomplete (offline setup).
fn setup_flatpak_gl(_: &SetupOptions) -> StageOutput {
    if !crate::android::anland::is_anland_requested() {
        return None;
    }
    Some(thread::spawn(|| {
        // First setup reaches here before the session files (DNS among
        // them) are synced.
        sync_guest_network_config(&rootfs());
        let mut install = ProcessSpec::new("/usr/local/sbin/portal-system-services flatpak-gl");
        // The driver names the Flatpak build that belongs to it.
        if crate::core::config::active_distro().uses_host_mesa_layer() {
            install
                .extra_binds
                .extend(super::mesa_layer::release_bind());
        }
        let output = GuestRuntime::active().execute(install, None, None);
        if !output.status.success() {
            log::warn!(
                "Flatpak GL extension install failed; the next session start retries: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(())
    }))
}

/// The hardware video decode driver (VA layer). Never fails setup: launch
/// retries a failed download in the background.
fn setup_va_layer(_: &SetupOptions) -> StageOutput {
    Some(thread::spawn(|| {
        crate::android::backend::video_decode::install_for_setup();
        Ok(())
    }))
}

fn setup_plasma_wayland(_options: &SetupOptions) -> StageOutput {
    let fs_root = &rootfs();
    let username = get_application_context().local_config.user.username;
    let home_dir = chroot_home_dir(fs_root, &username);
    // The host Wayland compositor already establishes a logical viewport scaled by
    // guest_scale_factor; the guest Plasma session must run at 1:1 (scale 1) to prevent double scaling.
    let ui_scale = 1;
    if let Err(error) = try_sync_session_runtime_files(fs_root, ui_scale) {
        return Some(thread::spawn(move || Err(error)));
    }
    sync_kwin_overlay(fs_root);
    // Package installation remains in later setup stages; no detached apt
    // job may race desktop service or selected-application provisioning.
    // Mesa KGSL layer is provisioned by the dedicated `mesa-kgsl-layer`
    // setup stage (spawned thread with progress). Never download inline
    // here: Plasma setup only verifies presence and fails closed at GBM
    // setup with a diagnosable log when the layer is absent.
    if crate::android::anland::is_anland_requested()
        && crate::core::config::active_distro().uses_host_mesa_layer()
        && !super::mesa_layer::is_provisioned()
    {
        log::error!("mesa KGSL layer missing at Plasma setup; Anland GPU boot will fail at GBM setup (will retry on next launch)");
    }

    sync_crash_handler(fs_root).expect("Failed to install crash handler support files");

    // Recovery creates its labwc autostart at runtime, after writing the
    // actionable kdialog message. Do not pre-seed an autostart that launches
    // a terminal or bypasses that recovery flow.

    // Konsole reads this path after PRoot has switched into the guest.  Do
    // not leak the host-side `/data/.../archlinux-*` prefix into the profile;
    // that path is not meaningful inside the guest namespace.
    let guest_home = if username == "root" {
        "/root".to_owned()
    } else {
        format!("/home/{username}")
    };
    migrate_konsole_profile(&home_dir, &guest_home);

    let config_dir = home_dir.join(".config");
    let autostart_dir = config_dir.join("autostart");
    let _ = fs::create_dir_all(&autostart_dir);
    // Plasma 6's launcher reads this KConfig gate; the similarly named
    // environment variables are not sufficient on current Plasma releases.
    // Keep the setting in the user's config so startplasma-wayland takes the
    // classic dbus-run-session path and never asks a missing user systemd to
    // own the session bus.
    let startkde_config = config_dir.join("startkderc");
    write_default_file(&startkde_config, "[General]\nsystemdBoot=false\n");
    upsert_kconfig_value(&startkde_config, "General", "systemdBoot", "false");
    fs::write(
        config_dir.join("ksmserverrc"),
        "[General]\nloginMode=emptySession\nconfirmLogout=false\n",
    )
    .expect("Failed to write Plasma session defaults");
    fs::write(
        autostart_dir.join("portal-ibus-daemon.desktop"),
        "[Desktop Entry]\nName=Portal IBus Daemon\nType=Application\nExec=/usr/local/bin/portal-ibus-lazy\nX-GNOME-Autostart-enabled=true\nX-KDE-autostart-after=panel\nNoDisplay=true\n",
    )
    .expect("Failed to write first-run IBus autostart entry");
    fs::write(
        autostart_dir.join("powerdevil.desktop"),
        "[Desktop Entry]\nName=Power Management\nType=Application\nHidden=true\nOnlyShowIn=KDE;\n",
    )
    .expect("Failed to disable guest power management autostart");

    let kwinrc = config_dir.join("kwinrc");
    upsert_kconfig_value(&kwinrc, "Input", "TabletMode", "off");
    upsert_kconfig_value(
        &kwinrc,
        "Wayland",
        "InputMethod",
        "/usr/share/applications/portal-ime.desktop",
    );
    upsert_kconfig_value(&kwinrc, "Wayland", "VirtualKeyboardMode", "1");

    // First setup only (this stage does not run on an installed runtime), so
    // a file the user deletes stays deleted.
    let desktop_dir = home_dir.join("Desktop");
    if let Err(error) = seed_desktop_files(&desktop_dir) {
        log::warn!("Desktop link and note not created: {error:#}");
    }

    None
}

/// New installs start with a link to Portal's GitHub page and a short note.
const DESKTOP_FILES: [(&str, &str, u32); 2] = [
    (
        "Portal on GitHub.desktop",
        include_str!("../../../assets/desktop/Portal on GitHub.desktop"),
        // Plasma only opens a .desktop link that is executable.
        0o755,
    ),
    (
        "Thanks for trying Portal.txt",
        include_str!("../../../assets/desktop/Thanks for trying Portal.txt"),
        0o644,
    ),
];

fn seed_desktop_files(desktop_dir: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(desktop_dir)?;
    for (name, contents, mode) in DESKTOP_FILES {
        let path = desktop_dir.join(name);
        // A resumed stage keeps whatever is already there.
        if fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        fs::write(&path, normalize_guest_text(contents))
            .with_context(|| format!("write {}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Settings pages for hardware and services Android owns do nothing in the
/// guest. Hidden at every session start, because a Plasma update brings them
/// back. KWin's touchscreen gestures and Portal's touchpad page stay.
fn sync_plasma_settings_modules(fs_root: &Path) {
    let applications = fs_root.join("usr/share/applications");
    for (desktop_file, hidden) in [
        ("kcm_clock.desktop", "true"),
        ("kcm_tablet.desktop", "true"),
        ("kcm_mouse.desktop", "true"),
        ("kcm_touchpad.desktop", "false"),
    ] {
        let path = applications.join(desktop_file);
        if !path.is_file() {
            continue;
        }
        if let Err(error) = crate::core::user_file::edit(&path, |text| {
            let mut lines = parse_kv_lines(text, '=');
            for key in ["Hidden", "NoDisplay"] {
                set_kv_value(&mut lines, key, hidden, '=');
            }
            Some(render_kv_lines(&lines))
        }) {
            log::warn!("Could not update {}: {error}", path.display());
        }
    }
    let plugins = fs_root
        .join(crate::core::config::active_distro().lib_dir())
        .join("qt6/plugins/plasma/kcms");
    for plugin in [
        "systemsettings/kcm_touchscreen.so",
        "systemsettings/kcm_tablet.so",
        "systemsettings/kcm_mouse.so",
        "systemsettings_qwidgets/kcm_clock.so",
    ] {
        let source = plugins.join(plugin);
        if source.is_file() {
            if let Err(error) = fs::rename(&source, source.with_extension("so.portal-disabled")) {
                log::warn!("Could not hide {}: {error}", source.display());
            }
        }
    }
    let touchpad = plugins.join("systemsettings/kcm_touchpad.so");
    let disabled = touchpad.with_extension("so.portal-disabled");
    if !touchpad.exists() && disabled.is_file() {
        if let Err(error) = fs::rename(&disabled, &touchpad) {
            log::warn!("Could not restore {}: {error}", touchpad.display());
        }
    }
}

/// 3.2.1 installed a Portal app in Linux (`portal-app`, `portal-menu`, a
/// menu entry and a Desktop shortcut). It is gone; remove what it left. The
/// Desktop shortcut goes only while it is still Portal's own symlink.
fn retire_portal_menu_app(fs_root: &Path) {
    // Releases up to 3.3.0 wrapped Onboard to work around a PRoot bug.
    let onboard = fs_root.join("usr/local/bin/onboard");
    if fs::read_to_string(&onboard).is_ok_and(|text| text.contains("# Onboard wrapper for proot")) {
        let _ = fs::remove_file(onboard);
    }
    const MENU_ENTRY: &str = "usr/local/share/applications/portal-menu.desktop";
    for relative in [
        "usr/local/bin/portal-app",
        "usr/local/bin/portal-menu",
        MENU_ENTRY,
        "usr/local/share/portal/portal.svg",
        "usr/local/lib/portal/control-socket",
        "var/lib/localdesktop/portal-desktop-icon",
    ] {
        let _ = fs::remove_file(fs_root.join(relative));
    }
    let user = crate::core::desktop_account::active_desktop_user(fs_root);
    let home = fs_root
        .join(crate::core::desktop_account::desktop_home_guest(&user).trim_start_matches('/'));
    let shortcut = home.join("Desktop/Portal.desktop");
    if fs::read_link(&shortcut).ok().as_deref() == Some(Path::new(&format!("/{MENU_ENTRY}"))) {
        let _ = fs::remove_file(shortcut);
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else {
        "unknown panic".to_string()
    }
}

/// Publish one native provisioning state to both the process coordinator and
/// the Compose installer. The native
/// coordinator owns this state; a screen disappearing cannot stop the worker.
fn publish_snapshot(registration: &SetupRegistration, snapshot: ProvisioningSnapshot) {
    if let Some(progress) = registration.progress() {
        if let Ok(mut progress) = progress.lock() {
            *progress = snapshot.progress;
        }
    }
    if let Ok(mut coordinator) = setup_coordinator().lock() {
        coordinator.snapshot = snapshot.clone();
    }
    if let Some(android_app) = registration.android_app() {
        crate::android::utils::compose_overlay::publish_install_state(&android_app, &snapshot);
    }
}

fn publish_failure(registration: &SetupRegistration, failure: &SetupFailure) {
    log::error!(
        "Portal setup stage {} failed ({:?}): {}",
        failure.stage,
        failure.kind,
        failure.diagnostic
    );
    let progress = registration
        .progress()
        .and_then(|progress| progress.lock().ok().map(|progress| *progress))
        .unwrap_or(0);
    let mut snapshot = ProvisioningSnapshot::failed(failure.user_message.clone());
    snapshot.progress = progress;
    let provisional_handoff_failed = if let Ok(mut coordinator) = setup_coordinator().lock() {
        let provisional = matches!(
            &coordinator.initial_preferences_handoff,
            InitialPreferencesHandoff::Pending(_)
                | InitialPreferencesHandoff::Launched(_)
                | InitialPreferencesHandoff::Proven(_)
        );
        if provisional {
            coordinator.initial_preferences_handoff =
                InitialPreferencesHandoff::Failed(failure.user_message.clone());
            coordinator.pending_initial_preferences_failure = Some(failure.user_message.clone());
        }
        coordinator.state = InstallOperationState::Failed;
        coordinator.snapshot = snapshot.clone();
        provisional
    } else {
        false
    };
    mark_active_plan_failed();
    if provisional_handoff_failed {
        crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
        crate::android::utils::webview_handoff::wake_event_loop();
    }
    if let Some(current) = registration.progress() {
        if let Ok(mut current) = current.lock() {
            *current = progress;
        }
    }
    if let Some(android_app) = registration.android_app() {
        crate::android::utils::compose_overlay::publish_install_state(&android_app, &snapshot);
    }
}

fn publish_repair_snapshot(registration: &SetupRegistration, snapshot: ProvisioningSnapshot) {
    if let Ok(mut coordinator) = anland_repair_coordinator().lock() {
        coordinator.snapshot = snapshot.clone();
    }
    if let Some(android_app) = registration.android_app() {
        let (status, _) = anland_repair_ui_snapshot();
        crate::android::utils::compose_overlay::publish_anland_repair_state(
            &android_app,
            status,
            &snapshot,
        );
    }
}

const ANLAND_REPAIR_ERROR_MESSAGE: &str =
    "Portal is installed, but Anland graphics repair could not complete. Tap Try again.";

fn publish_repair_failure(registration: &SetupRegistration, diagnostic: impl Into<String>) {
    PREPARED_ANLAND_LAUNCH.store(false, Ordering::Release);
    let diagnostic = diagnostic.into();
    log::error!("Anland graphics repair failed: {diagnostic}");
    diagnostics::host_event("anland-repair-failed", &diagnostic);
    if let Ok(mut coordinator) = anland_repair_coordinator().lock() {
        coordinator.state = AnlandRepairState::Failed;
        coordinator.result = Some(AnlandRepairResult::Failed(
            ANLAND_REPAIR_ERROR_MESSAGE.to_string(),
        ));
    }
    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::failed(ANLAND_REPAIR_ERROR_MESSAGE),
    );
    crate::android::utils::webview_handoff::wake_event_loop();
}

fn publish_repair_success(registration: &SetupRegistration) {
    PREPARED_ANLAND_LAUNCH.store(true, Ordering::Release);
    if let Ok(mut coordinator) = anland_repair_coordinator().lock() {
        coordinator.state = AnlandRepairState::Complete;
        coordinator.result = Some(AnlandRepairResult::Succeeded);
    }
    // Do not publish ProvisioningPhase::Complete here. The Debian install
    // marker is intentionally unchanged by modern-runtime repair; this is a
    // graphics-repair result, not a second installation commit.
    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Finalising,
            99,
            "Anland graphics ready. Restarting the desktop…",
        ),
    );
    diagnostics::host_event(
        "anland-repair-complete",
        "targeted graphics repair committed",
    );
    crate::android::utils::webview_handoff::wake_event_loop();
}

fn run_anland_repair_inner(registration: &SetupRegistration) -> anyhow::Result<()> {
    let distro = crate::core::config::active_distro();
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let root = &rootfs();
    let initial_classification = artifact.classify_runtime(root);
    anyhow::ensure!(
        initial_classification.is_trusted_recovery(),
        "explicit Anland repair requires an existing Portal completion marker (found {initial_classification:?})"
    );

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Preparing,
            70,
            "Preparing targeted Anland graphics repair…",
        ),
    );
    // The worker, rather than a JNI/UI caller, owns the bounded stop/reap so
    // an explicit repair action never blocks the Android main thread.
    crate::android::guest::launch::stop();

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            73,
            "Enabling the Anland renderer…",
        ),
    );
    crate::android::anland::force_anland_renderer()?;

    if distro.uses_host_mesa_layer() {
        publish_repair_snapshot(
            registration,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                76,
                "Checking Portal's Mesa/KGSL graphics layer…",
            ),
        );
        if super::mesa_layer::is_provisioned() {
            diagnostics::host_event("anland-repair", "Mesa KGSL layer already provisioned");
            publish_repair_snapshot(
                registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    82,
                    "Mesa/KGSL layer is already ready.",
                ),
            );
        } else {
            let progress_registration = registration.clone();
            super::mesa_layer::provision_with_progress(move |message| {
                diagnostics::host_event("mesa-provisioning", &message);
                let display_message = if message.starts_with("Mesa layer unavailable:")
                    || message.to_ascii_lowercase().contains("failed")
                {
                    "Preparing Portal graphics…".to_string()
                } else {
                    message
                };
                publish_repair_snapshot(
                    &progress_registration,
                    ProvisioningSnapshot::update(
                        ProvisioningPhase::Configuring,
                        82,
                        display_message,
                    ),
                );
            })?;
        }
    }

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            88,
            "Refreshing Anland session integration…",
        ),
    );
    // This scoped helper writes only Portal-owned runtime assets. In
    // particular it does not call the broad normal-launch sync that edits
    // Plasma defaults, package metadata, or files in the user's home.
    sync_anland_required_session_files(root, 1)?;

    publish_repair_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Finalising,
            96,
            "Verifying Anland graphics and Firefox acceleration…",
        ),
    );
    validate_anland_repair_state(root)?;

    // A legacy two-line Portal marker is already an installed runtime. Once
    // the targeted repair has succeeded, upgrade only that marker to the
    // modern durable form so the normal committed handoff can use it. The
    // Debian tree itself is never reprovisioned or replaced.
    if initial_classification == crate::core::provisioning::RuntimeClassification::LegacyPortal {
        artifact.mark_installation_complete(root)?;
        anyhow::ensure!(
            artifact.is_bootable(root),
            "legacy Portal marker did not migrate after Anland repair"
        );
    } else {
        artifact.validate_compatible(root)?;
    }
    validate_anland_repair_state(root)?;
    Ok(())
}

fn run_anland_repair(registration: SetupRegistration) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_anland_repair_inner(&registration)
    }));
    match result {
        Ok(Ok(())) => publish_repair_success(&registration),
        Ok(Err(error)) => publish_repair_failure(&registration, format!("{error:#}")),
        Err(payload) => publish_repair_failure(&registration, panic_text(payload.as_ref())),
    }
}

/// Invoke a stage behind a panic boundary. Remaining legacy helper functions
/// use `expect` for invariant-like guest writes; this boundary converts any
/// environmental failure into a retryable structured error and keeps panic
/// diagnostics native-only.
fn invoke_stage(
    index: usize,
    name: &'static str,
    stage: &SetupStage,
    options: &SetupOptions,
) -> Result<StageOutput, SetupFailure> {
    diagnostics::setup_stage(index, name, "start");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stage(options)));
    match result {
        Ok(output) => Ok(output),
        Err(payload) => {
            diagnostics::setup_stage(index, name, "failed");
            Err(SetupFailure::from_panic(index, name, payload.as_ref()))
        }
    }
}

fn complete_stage(index: usize, name: &'static str) {
    diagnostics::setup_stage(index, name, "complete");
}

fn stage_progress(done: usize, total: usize) -> u16 {
    // Debian image work occupies 0..70; setup stages occupy 70..99. The
    // final marker write owns 100, so no stage can visually finish early.
    70 + ((done * 29) / total.max(1)).min(28) as u16
}

/// Share of the 70..99 band a stage gets. Every stage takes about the same
/// few seconds except optional apps, which can take minutes: each selected
/// app gets room to move the bar instead of all of them sharing one notch.
fn stage_weight(name: &str, options: &SetupOptions) -> usize {
    // Alternate Arch desktops include a full system upgrade and a second
    // payload or build. Their packages aren't in the optional app catalog.
    if name == "optional-apps" && crate::core::config::active_distro().supports_pacman_updates() {
        let workspace = crate::core::config::workspace_dir();
        if super::optional_apps::ArchDesktopShell::ALL
            .iter()
            .filter_map(|shell| shell.setup_marker())
            .any(|marker| workspace.join(marker).is_file())
        {
            return 36;
        }
    }
    match (
        name,
        options.install_optional_apps,
        options.install_plan.as_ref(),
    ) {
        ("optional-apps", true, Some(plan)) => 1 + 2 * plan.selected_apps().len(),
        ("mozilla-firefox", _, _) => 2,
        ("flatpak-gl", _, _) => 2,
        ("omarchy-gpu", _, _) => 2,
        _ => 1,
    }
}

/// The progress a stage starts and ends at.
fn stage_span(name: &str, options: &SetupOptions) -> (u16, u16) {
    let weights = stages()
        .iter()
        .map(|(stage, _)| (*stage, stage_weight(stage, options)))
        .collect::<Vec<_>>();
    let total = weights.iter().map(|(_, weight)| weight).sum::<usize>();
    let before = weights
        .iter()
        .take_while(|(stage, _)| *stage != name)
        .map(|(_, weight)| weight)
        .sum::<usize>();
    let own = stage_weight(name, options);
    (
        stage_progress(before, total),
        stage_progress(before + own, total),
    )
}

fn join_stage(
    index: usize,
    name: &'static str,
    handle: JoinHandle<anyhow::Result<()>>,
) -> Result<(), SetupFailure> {
    match handle.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(SetupFailure::from_detail(index, name, format!("{error:#}"))),
        Err(payload) => Err(SetupFailure::from_panic(index, name, payload.as_ref())),
    }
}

fn stages() -> Vec<NamedSetupStage> {
    let distro = crate::core::config::active_distro();
    let mut list: Vec<NamedSetupStage> = vec![
        ("debian-runtime", Box::new(setup_debian_runtime)),
        ("renderer-mode", Box::new(setup_renderer_mode)),
        ("linux-sysdata", Box::new(simulate_linux_sysdata_stage)),
        ("machine-id", Box::new(setup_machine_id)),
        ("firefox-config", Box::new(setup_firefox_config)),
        ("bwrap-shim", Box::new(setup_fake_bwrap)),
        ("system-services", Box::new(setup_system_services)),
        ("chromium-no-sandbox", Box::new(setup_chromium_no_sandbox)),
        ("mesa-kgsl-layer", Box::new(setup_mesa_layer)),
        ("flatpak-gl", Box::new(setup_flatpak_gl)),
        ("va-layer", Box::new(setup_va_layer)),
        ("plasma-wayland", Box::new(setup_plasma_wayland)),
        ("desktop-login", Box::new(setup_desktop_login)),
        ("mozilla-firefox", Box::new(setup_mozilla_firefox)),
        ("optional-apps", Box::new(setup_optional_apps)),
    ];
    if !distro.uses_host_mesa_layer() {
        list.retain(|(name, _)| *name != "mesa-kgsl-layer");
    }
    if !distro.uses_host_va_layer() {
        list.retain(|(name, _)| *name != "va-layer");
    }
    if !distro.supports_apt_updates() {
        list.retain(|(name, _)| *name != "mozilla-firefox");
    }
    if distro == crate::core::distro::GuestDistro::ArchArm {
        // The base has no compositor. Resolve the selected packages before
        // session validation or any stage that configures desktop programs.
        list.retain(|(name, _)| *name != "optional-apps");
        let index = list
            .iter()
            .position(|(name, _)| *name == "firefox-config")
            .unwrap();
        list.insert(index, ("arch-keyring", Box::new(setup_arch_keyring)));
        list.insert(index + 1, ("optional-apps", Box::new(setup_optional_apps)));
    }
    if distro == crate::core::distro::GuestDistro::Omarchy {
        // Omarchy's image is installed the way its ISO installs a laptop;
        // its apps come from Omarchy's own installers, not Portal's catalog.
        list.retain(|(name, _)| *name != "optional-apps");
        for (name, stage) in list.iter_mut() {
            if *name == "plasma-wayland" {
                *name = "omarchy-session";
                *stage = Box::new(setup_omarchy_session);
            }
        }
        let login = list
            .iter()
            .position(|(name, _)| *name == "desktop-login")
            .map_or(list.len(), |index| index + 1);
        list.insert(login, ("omarchy-gpu", Box::new(setup_omarchy_gpu)));
        list.insert(login, ("omarchy-keyring", Box::new(setup_omarchy_keyring)));
    }
    list
}

/// Portal's session files for an Omarchy root (see `sync_omarchy_session_files`).
fn setup_omarchy_session(_: &SetupOptions) -> StageOutput {
    if let Err(error) = try_sync_session_runtime_files(&rootfs(), 1) {
        return Some(thread::spawn(move || Err(error)));
    }
    None
}

fn setup_arch_keyring(_: &SetupOptions) -> StageOutput {
    if !crate::core::distro::arch_is_base(&rootfs()) {
        return None;
    }
    Some(thread::spawn(|| {
        let output = GuestRuntime::active().execute(ProcessSpec::new(
            "pacman-key --init && pacman-key --populate archlinuxarm; status=$?; gpgconf --homedir /etc/pacman.d/gnupg --kill all 2>/dev/null; exit $status"
        ), None, None);
        anyhow::ensure!(
            output.status.success(),
            "Arch keyring setup failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }))
}

/// The image ships no pacman keyring, as Omarchy's own image doesn't: a
/// master key built into it would be the same on every device. Make this
/// device's own and trust the keyrings the image installed (Arch Linux ARM's
/// and Omarchy's), as Omarchy's installer does on a laptop.
fn setup_omarchy_keyring(_: &SetupOptions) -> StageOutput {
    if rootfs().join("etc/pacman.d/gnupg/trustdb.gpg").is_file() {
        return None;
    }
    Some(thread::spawn(|| {
        let output = GuestRuntime::active().execute(
            ProcessSpec::new(
                "pacman-key --init && pacman-key --populate; status=$?; gpgconf --homedir /etc/pacman.d/gnupg --kill all 2>/dev/null; exit $status",
            ),
            None,
            None,
        );
        anyhow::ensure!(
            output.status.success(),
            "Omarchy's package keyring could not be set up: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }))
}

/// Portal's KGSL Mesa and Xwayland for Omarchy's Hyprland, unpacked beside
/// Omarchy's own packages (assets/portal-omarchy-gpu.sh) so pacman never
/// sees them. The session repairs a missing overlay; this only fetches it
/// while setup is already online.
fn setup_omarchy_gpu(_: &SetupOptions) -> StageOutput {
    Some(thread::spawn(|| {
        let output = GuestRuntime::active().execute(
            ProcessSpec::new("exec /usr/local/lib/portal/portal-omarchy-gpu --install"),
            None,
            None,
        );
        anyhow::ensure!(
            output.status.success(),
            "Portal's graphics drivers for Omarchy could not be installed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }))
}

fn run_all_stages(
    stages: Vec<NamedSetupStage>,
    options: &SetupOptions,
    registration: &SetupRegistration,
) -> Result<(), SetupFailure> {
    let mut dns_follower = None;
    // Completing a stage can consume its selection marker. Keep the
    // original spans through the last stage so progress never regresses.
    let spans: Vec<_> = stages
        .iter()
        .map(|(name, _)| stage_span(name, options))
        .collect();
    for (index, (name, stage)) in stages.into_iter().enumerate() {
        // The first stage creates the root filesystem; nothing may write
        // into it before that stage has committed it.
        if index == 1 {
            dns_follower = Some(GuestDnsFollower::start());
        }
        let (start, end) = spans[index];
        publish_snapshot(
            registration,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                start,
                format!("Configuring Portal ({name})…"),
            ),
        );
        let output = invoke_stage(index + 1, name, &stage, options)?;
        if let Some(handle) = output {
            join_stage(index + 1, name, handle)?;
        }
        complete_stage(index + 1, name);
        publish_snapshot(
            registration,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Configuring,
                end,
                format!("Portal setup stage complete: {name}"),
            ),
        );
    }
    drop(dns_follower);
    Ok(())
}

/// Keeps the guest's DNS servers on Android's active network while the setup
/// stages run. Each download stage used to take one snapshot when it began,
/// so a network that changed under it (mobile data giving way to Wi-Fi or a
/// VPN after a restart) left the guest asking servers it could no longer
/// reach, and the stage sat in resolver timeouts. A desktop session follows
/// the network the same way from its watch thread.
struct GuestDnsFollower {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl GuestDnsFollower {
    const INTERVAL: Duration = Duration::from_secs(3);

    fn start() -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("setup-dns".to_owned())
            .spawn(move || {
                let root = &rootfs();
                sync_guest_network_config(root);
                while stopped.recv_timeout(Self::INTERVAL) == Err(mpsc::RecvTimeoutError::Timeout) {
                    sync_guest_network_config(root);
                }
            })
            .ok();
        Self {
            stop: Some(stop),
            thread,
        }
    }
}

impl Drop for GuestDnsFollower {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn finalise_installation(registration: &SetupRegistration) -> Result<(), SetupFailure> {
    publish_snapshot(
        registration,
        ProvisioningSnapshot::update(
            ProvisioningPhase::Finalising,
            99,
            "Finalising Portal installation…",
        ),
    );
    let renderer = crate::android::anland::ensure_renderer_mode()
        .map_err(|error| SetupFailure::from_detail(2, "renderer-mode", format!("{error:#}")))?;
    if matches!(renderer, crate::android::anland::RendererKind::Anland)
        && crate::core::config::active_distro().uses_host_mesa_layer()
        && !super::mesa_layer::is_provisioned()
    {
        return Err(SetupFailure::from_detail(
            8,
            "mesa-kgsl-layer",
            "Mesa KGSL layer is not provisioned after the setup stage",
        ));
    }
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    artifact
        .mark_installation_complete(&rootfs())
        .map_err(|error| {
            SetupFailure::from_detail(11, "installation-marker", format!("{error:#}"))
        })?;
    if !artifact.is_bootable(&rootfs()) {
        return Err(SetupFailure::from_detail(
            11,
            "installation-marker",
            "final installation marker did not validate after being written",
        ));
    }
    if crate::core::config::active_distro() == crate::core::distro::GuestDistro::ArchArm {
        use crate::core::workspaces::{ARCH_APPS_SETUP_FILE, ARCH_AUR_SETUP_FILE};
        let workspace = crate::core::config::workspace_dir();
        for marker in super::optional_apps::ArchDesktopShell::ALL
            .into_iter()
            .filter_map(|s| s.setup_marker())
            .chain([ARCH_APPS_SETUP_FILE, ARCH_AUR_SETUP_FILE])
        {
            let _ = fs::remove_file(workspace.join(marker));
        }
    }
    Ok(())
}

fn atomic_write_guest_file(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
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

fn remove_guest_file(path: &Path, required: bool) -> anyhow::Result<()> {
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

fn initial_appearance_proof_path(root: &Path) -> PathBuf {
    let username = get_application_context().local_config.user.username;
    chroot_home_dir(root, &username).join(INITIAL_APPEARANCE_PROOF)
}

/// The selected apps the first session pins to the panel. One setup handed
/// to the app manager, or one without its desktop entry, has no launcher to
/// pin yet and must not hold up the handoff.
fn initial_launcher_apps(root: &Path, plan: &InstallPlan) -> Vec<OptionalApp> {
    let distro = crate::core::config::active_distro();
    let deferred = deferred_optional_app_ids();
    let applications = root.join("usr/share/applications");
    plan.selected_apps()
        .iter()
        .copied()
        .filter(|app| {
            let skipped = if deferred.iter().any(|id| id == app.id()) {
                Some("deferred to the app manager")
            } else if fs::symlink_metadata(applications.join(app.desktop_file_id_for(distro)))
                .is_err()
            {
                Some("desktop entry missing")
            } else {
                None
            };
            if let Some(reason) = skipped {
                log::warn!("First-run panel launchers skip {}: {reason}", app.id());
            }
            skipped.is_none()
        })
        .collect()
}

fn prepare_initial_preferences_handoff(
    root: &Path,
    android_app: &AndroidApp,
    plan: &InstallPlan,
) -> anyhow::Result<(AppliedAppearance, String, Vec<OptionalApp>)> {
    let appearance = resolve_initial_appearance(android_app, plan)?;
    let fingerprint = plan.fingerprint()?;
    let scale = plan.initial_output_scale_string();
    anyhow::ensure!(
        plan.initial_output_scale().is_finite()
            && plan.initial_output_scale() > 0.0
            && plan.initial_output_scale() <= 5.0,
        "Accepted initial output scale is outside KWin's supported range"
    );
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let attempt_id = format!("{}-{nonce}", process::id());
    let proof_path = initial_appearance_proof_path(root);
    remove_guest_file(&proof_path, false)?;
    let launcher_apps = initial_launcher_apps(root, plan);
    let app_ids = launcher_apps
        .iter()
        .map(|app| app.id())
        .collect::<Vec<_>>()
        .join(",");
    let payload = format!(
        "version=2\nfingerprint={fingerprint}\nattempt_id={attempt_id}\nappearance={}\nscale={scale}\napp_ids={app_ids}\n",
        match appearance {
            AppliedAppearance::Dark => "dark",
            AppliedAppearance::Light => "light",
        }
    );
    atomic_write_guest_file(&root.join(INITIAL_APPEARANCE_PLAN), payload.as_bytes())?;
    Ok((appearance, attempt_id, launcher_apps))
}

fn read_appearance_proof(path: &Path) -> anyhow::Result<Option<String>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("Could not inspect initial appearance proof"),
    };
    anyhow::ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Initial appearance proof is not a regular file"
    );
    let file = fs::File::open(path).context("Could not read initial appearance proof")?;
    let mut bytes = Vec::new();
    file.take(8 * 1024 + 1)
        .read_to_end(&mut bytes)
        .context("Could not read initial appearance proof")?;
    anyhow::ensure!(
        bytes.len() <= 8 * 1024,
        "Initial appearance proof exceeds the supported size"
    );
    let contents = String::from_utf8(bytes).context("Initial appearance proof is not UTF-8")?;
    Ok(Some(contents))
}

fn is_alternate_desktop_shell(root: &Path) -> bool {
    if crate::core::distro::os_release_is_omarchy(root) {
        return true;
    }
    let choice = fs::read_to_string(root.join("var/lib/localdesktop/desktop-shell"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    super::optional_apps::ArchDesktopShell::from_id(&choice).is_some_and(|shell| {
        shell != super::optional_apps::ArchDesktopShell::Plasma && shell.is_installed(root)
    })
}

fn verify_initial_preferences_proof(
    root: &Path,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
) -> anyhow::Result<bool> {
    let Some(contents) = read_appearance_proof(&initial_appearance_proof_path(root))? else {
        return Ok(false);
    };
    validate_initial_setup_proof_for_shell(
        &contents,
        plan,
        launcher_apps,
        appearance,
        attempt_id,
        crate::core::config::active_distro(),
        !is_alternate_desktop_shell(root),
    )?;
    Ok(true)
}

fn wait_for_initial_preferences_proof(
    root: &Path,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
) -> anyhow::Result<()> {
    // The clock runs only once Plasma has actually been launched: while the
    // user is away there is no window to launch it in, and the handoff simply
    // waits for them to come back.
    let mut launched_at: Option<Instant> = None;
    loop {
        let handoff = setup_coordinator()
            .lock()
            .map(|coordinator| coordinator.initial_preferences_handoff.clone())
            .map_err(|_| anyhow::anyhow!("Initial-preferences handoff state is unavailable"))?;
        match &handoff {
            InitialPreferencesHandoff::Failed(reason) => {
                anyhow::bail!("The first desktop start failed: {reason}");
            }
            InitialPreferencesHandoff::Pending(active)
            | InitialPreferencesHandoff::Launched(active)
                if active == plan => {}
            InitialPreferencesHandoff::Proven(active) if active == plan => return Ok(()),
            _ => anyhow::bail!("Initial-preferences handoff ended before proof was accepted"),
        }
        if matches!(&handoff, InitialPreferencesHandoff::Launched(_))
            && verify_initial_preferences_proof(root, plan, launcher_apps, appearance, attempt_id)?
        {
            let mut coordinator = setup_coordinator()
                .lock()
                .map_err(|_| anyhow::anyhow!("Initial-preferences handoff state is unavailable"))?;
            match &coordinator.initial_preferences_handoff {
                InitialPreferencesHandoff::Launched(active) if active == plan => {
                    coordinator.initial_preferences_handoff =
                        InitialPreferencesHandoff::Proven(plan.clone());
                    return Ok(());
                }
                InitialPreferencesHandoff::Failed(reason) => {
                    anyhow::bail!("The first desktop start failed: {reason}");
                }
                _ => anyhow::bail!("Initial-preferences proof arrived for an inactive plan"),
            }
        }
        if matches!(&handoff, InitialPreferencesHandoff::Launched(_)) {
            launched_at.get_or_insert_with(Instant::now);
        }
        if launched_at.is_some_and(|at| at.elapsed() >= INITIAL_APPEARANCE_HANDOFF_TIMEOUT) {
            anyhow::bail!("Timed out waiting for verified KScreen appearance and scale state");
        }
        thread::sleep(INITIAL_APPEARANCE_POLL_INTERVAL);
    }
}

fn apply_initial_preferences_before_commit(
    registration: &SetupRegistration,
    android_app: &AndroidApp,
    plan: &InstallPlan,
) -> Result<(), SetupFailure> {
    let failure = |error: anyhow::Error| {
        SetupFailure::from_detail(12, "initial-preferences", format!("{error:#}"))
    };
    let root = &rootfs();
    stage_initial_appearance_helper(root).map_err(failure)?;
    if let Err(error) = run_provisional_handoff(
        registration,
        android_app,
        plan,
        "Applying the selected appearance, display size, and panel shortcuts…",
    ) {
        // The accelerated renderer is the part of the first session that
        // depends on this device's GPU and drivers. When it was in use, the
        // session gets one more try on the QPainter compatibility renderer,
        // which runs on any device, before setup asks the user for help.
        if !prepare_compatibility_renderer_retry(registration, plan, &error) {
            return Err(failure(error));
        }
        if let Err(retry_error) = run_provisional_handoff(
            registration,
            android_app,
            plan,
            "Starting the desktop with compatibility graphics…",
        ) {
            // The renderer was not what stopped setup, so the next try
            // starts accelerated again.
            if retire_provisional_session(&format!("{retry_error:#}")) {
                restore_accelerated_renderer();
            }
            return Err(failure(retry_error));
        }
        diagnostics::host_event(
            "setup-renderer-fallback",
            "first session proven on the QPainter compatibility renderer",
        );
    }
    // The helper remains installed but has nothing to apply after this point.
    // Remove both staged files before the durable runtime marker is written.
    remove_guest_file(&root.join(INITIAL_APPEARANCE_PLAN), true)
        .and_then(|()| remove_guest_file(&initial_appearance_proof_path(root), true))
        .map_err(failure)?;
    Ok(())
}

/// One provisional Plasma session: stage this attempt's plan for the guest
/// helper, hand the window to Plasma and wait for the helper's proof.
fn run_provisional_handoff(
    registration: &SetupRegistration,
    android_app: &AndroidApp,
    plan: &InstallPlan,
    message: &str,
) -> anyhow::Result<()> {
    let root = &rootfs();
    let (appearance, attempt_id, launcher_apps) =
        prepare_initial_preferences_handoff(root, android_app, plan)?;
    {
        let mut coordinator = setup_coordinator()
            .lock()
            .map_err(|_| anyhow::anyhow!("setup coordinator lock is poisoned"))?;
        anyhow::ensure!(
            coordinator.state == InstallOperationState::Running
                && coordinator.install_plan.as_ref() == Some(plan),
            "Accepted install plan changed before provisional Plasma handoff"
        );
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Pending(plan.clone());
        coordinator.pending_initial_preferences_failure = None;
    }
    publish_snapshot(
        registration,
        ProvisioningSnapshot::update(ProvisioningPhase::Finalising, 99, message),
    );
    let android_app = registration
        .android_app()
        .context("Android activity binding is unavailable")?;
    crate::android::utils::webview_handoff::request_initial_preferences_handoff(android_app);
    wait_for_initial_preferences_proof(root, plan, &launcher_apps, appearance, &attempt_id)
}

/// How long the event loop gets to stop a failed provisional session.
const PROVISIONAL_RETIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// After a failed accelerated first session: stop it, select QPainter and
/// re-arm the accepted plan for one more try. False when that does not
/// apply: no session was started, it already ran on QPainter, the
/// distribution's KWin has no QPainter compositor, or the failed one would
/// not stop. The Return screen offers acceleration again later, so the
/// fallback is never silent.
fn prepare_compatibility_renderer_retry(
    registration: &SetupRegistration,
    plan: &InstallPlan,
    error: &anyhow::Error,
) -> bool {
    let started = setup_coordinator().lock().is_ok_and(|coordinator| {
        matches!(
            coordinator.initial_preferences_handoff,
            InitialPreferencesHandoff::Launched(_) | InitialPreferencesHandoff::Failed(_)
        )
    });
    // A KWin without QPainter (Arch) would only fail again there.
    if !started
        || !crate::core::config::active_distro().has_qpainter_compositor()
        || crate::android::anland::active_renderer() != crate::android::anland::RendererKind::Anland
    {
        return false;
    }
    log::warn!("Accelerated first session failed; retrying with compatibility graphics: {error:#}");
    diagnostics::host_event("setup-renderer-fallback", &format!("{error:#}"));
    if !retire_provisional_session(&format!("{error:#}")) {
        log::error!("The failed accelerated session did not stop; not retrying it");
        return false;
    }
    if let Err(error) = crate::android::anland::select_compatibility_renderer() {
        log::error!("Could not select the compatibility renderer: {error:#}");
        return false;
    }
    match registration.android_app() {
        Some(android_app) if recycle_native_surface(&android_app) => {}
        _ => log::warn!(
            "The native surface was not replaced; the compatibility retry may not get a window"
        ),
    }
    if let Err(error) = persist_install_plan_state(plan, InstallPlanState::InProgress) {
        log::error!("Could not re-arm the accepted plan for the compatibility retry: {error:#}");
        restore_accelerated_renderer();
        return false;
    }
    true
}

/// How long Android gets to take the old surface away.
const SURFACE_RECYCLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Anland connects Portal's window to the CPU buffer API and Android has no
/// public call that disconnects it, so QPainter's EGL surface cannot be made
/// on it. Ask the activity for a fresh surface and wait until the old one is
/// released and, unless Portal went to the background meanwhile, the new one
/// is attached. A surface that comes back later is fresh either way.
fn recycle_native_surface(android_app: &AndroidApp) -> bool {
    crate::android::utils::ndk::recycle_native_surface(android_app);
    let deadline = Instant::now() + SURFACE_RECYCLE_TIMEOUT;
    let mut released = false;
    while Instant::now() < deadline {
        match android_app.native_window() {
            None => released = true,
            Some(_) if released => return true,
            Some(_) => {}
        }
        thread::sleep(Duration::from_millis(20));
    }
    released
}

/// Stop a failed provisional session the way a failed launch is stopped,
/// then wait for the event loop to put the setup screen back. A failed
/// launch has already been reported; a proof that never came has not, and
/// its session is still running.
fn retire_provisional_session(reason: &str) -> bool {
    fail_initial_preferences_handoff(reason);
    let deadline = Instant::now() + PROVISIONAL_RETIRE_TIMEOUT;
    loop {
        let consumed = setup_coordinator()
            .lock()
            .is_ok_and(|coordinator| coordinator.pending_initial_preferences_failure.is_none());
        if consumed && !crate::android::guest::launch::is_running() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(INITIAL_APPEARANCE_POLL_INTERVAL);
    }
}

fn restore_accelerated_renderer() {
    if let Err(error) = crate::android::anland::force_anland_renderer() {
        log::error!("Could not select the accelerated renderer again: {error:#}");
    }
}

/// Whether a failed attempt may be re-run in place, with no user action:
/// only before the provisional Plasma handoff, for the same running plan, on
/// a runtime that is still a plain image (exactly what Retry would accept).
fn can_rerun_in_place(failure: &SetupFailure) -> bool {
    if matches!(
        failure.kind,
        SetupFailureKind::Unsupported | SetupFailureKind::Storage
    ) {
        return false;
    }
    let idle = setup_coordinator().lock().is_ok_and(|coordinator| {
        coordinator.state == InstallOperationState::Running
            && matches!(
                coordinator.initial_preferences_handoff,
                InitialPreferencesHandoff::Idle
            )
    });
    idle && matches!(
        crate::core::provisioning::RuntimeArtifact::for_active_workspace()
            .classify_runtime(&rootfs()),
        crate::core::provisioning::RuntimeClassification::Absent
            | crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
    )
}

fn run_installation(registration: SetupRegistration) {
    // Setup heals itself before it asks for help: a lost connection is waited
    // out for as long as it lasts, and any other failure gets one automatic
    // re-run (stages are idempotent and resume where they stopped).
    let mut automatic_retries = 0;
    let mut offline_waits = 0;
    let result = loop {
        let result = run_installation_attempt(&registration);
        let Ok(Err(failure)) = &result else {
            break result;
        };
        if !can_rerun_in_place(failure) {
            break result;
        }
        let progress = registration
            .progress()
            .and_then(|progress| progress.lock().ok().map(|progress| *progress))
            .unwrap_or(0);
        let offline = failure
            .diagnostic
            .to_ascii_lowercase()
            .contains("waiting for a network connection");
        let delay = if offline {
            offline_waits += 1;
            log::warn!(
                "Portal setup is offline at stage {}; waiting",
                failure.stage
            );
            publish_snapshot(
                &registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    progress,
                    "Waiting for an internet connection…",
                ),
            );
            crate::core::provisioning::offline_backoff(offline_waits)
        } else if automatic_retries < 1 {
            automatic_retries += 1;
            log::warn!(
                "Portal setup stage {} failed ({:?}), re-running once: {}",
                failure.stage,
                failure.kind,
                failure.diagnostic
            );
            diagnostics::host_event("setup-auto-retry", &failure.diagnostic);
            publish_snapshot(
                &registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    progress,
                    "Something went wrong; trying again…",
                ),
            );
            Duration::from_secs(3)
        } else {
            break result;
        };
        thread::sleep(delay);
    };
    finish_installation(&registration, result);
}

fn run_installation_attempt(
    registration: &SetupRegistration,
) -> std::thread::Result<Result<(), SetupFailure>> {
    let registration = registration.clone();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let progress_registration = registration.clone();
        let progress: Arc<dyn Fn(ProvisioningSnapshot) + Send + Sync> = Arc::new(move |snapshot| {
            publish_snapshot(&progress_registration, snapshot);
        });
        let Some(android_app) = registration.android_app() else {
            return Err(SetupFailure::from_detail(
                0,
                "setup-coordinator",
                "setup UI binding is unavailable",
            ));
        };
        let install_plan = setup_coordinator()
            .lock()
            .ok()
            .and_then(|coordinator| coordinator.install_plan.clone())
            .context("Accepted install plan is unavailable to the worker")
            .map_err(|error| {
                SetupFailure::from_detail(0, "setup-coordinator", format!("{error:#}"))
            })?;
        let preferences_app = android_app.clone();
        let options = SetupOptions {
            android_app,
            progress,
            install_plan: Some(install_plan.clone()),
            install_optional_apps: true,
        };
        run_all_stages(stages(), &options, &registration)
            .and_then(|()| {
                apply_initial_preferences_before_commit(
                    &registration,
                    &preferences_app,
                    &install_plan,
                )
            })
            .and_then(|()| finalise_installation(&registration))
    }))
}

fn finish_installation(
    registration: &SetupRegistration,
    result: std::thread::Result<Result<(), SetupFailure>>,
) {
    let registration = registration.clone();
    match result {
        Ok(Ok(())) => {
            mark_active_plan_complete();
            queue_deferred_optional_apps();
            crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
            let snapshot =
                ProvisioningSnapshot::complete("Portal installed. Starting the desktop…");
            if let Ok(mut coordinator) = setup_coordinator().lock() {
                coordinator.state = InstallOperationState::Complete;
                coordinator.snapshot = snapshot.clone();
            }
            publish_snapshot(&registration, snapshot);
            diagnostics::host_event("setup-complete", "all guest provisioning stages completed");
            // A first-run plan already closed the fallback popup and is now
            // running through the provisional Wayland backend. Calling the
            // ordinary marker-backed completion callback here would publish a
            // second, semantically different handoff edge.
            let initial_plan = setup_coordinator()
                .lock()
                .ok()
                .is_some_and(|coordinator| coordinator.install_plan.is_some());
            if !initial_plan {
                if let Some(on_complete) = registration.completion_callback() {
                    if let Err(payload) =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            on_complete();
                        }))
                    {
                        log::error!(
                            "Portal setup handoff callback panicked after installation commit: {}",
                            panic_text(payload.as_ref())
                        );
                    }
                }
            }
        }
        Ok(Err(failure)) => publish_failure(&registration, &failure),
        Err(payload) => {
            let failure = SetupFailure::from_panic(0, "setup-coordinator", payload.as_ref());
            publish_failure(&registration, &failure);
        }
    }
}

fn set_registration(
    registration: SetupRegistration,
    state: InstallOperationState,
    snapshot: ProvisioningSnapshot,
) {
    let (active_registration, active_snapshot) =
        if let Ok(mut coordinator) = setup_coordinator().lock() {
            if coordinator.state == InstallOperationState::Running {
                if let Some(active_registration) = coordinator.registration.clone() {
                    active_registration.rebind_from(&registration);
                    (active_registration, coordinator.snapshot.clone())
                } else {
                    coordinator.registration = Some(registration.clone());
                    coordinator.state = state;
                    coordinator.snapshot = snapshot.clone();
                    (registration, snapshot)
                }
            } else {
                coordinator.registration = Some(registration.clone());
                coordinator.state = state;
                coordinator.snapshot = snapshot.clone();
                (registration, snapshot)
            }
        } else {
            (registration, snapshot)
        };
    publish_snapshot(&active_registration, active_snapshot);
}

fn set_operation_complete(registration: &SetupRegistration) {
    let snapshot = ProvisioningSnapshot::complete("Portal installation is complete.");
    if let Ok(mut coordinator) = setup_coordinator().lock() {
        coordinator.state = InstallOperationState::Complete;
        coordinator.snapshot = snapshot.clone();
    }
    publish_snapshot(registration, snapshot);
}

fn start_installation_worker(registration: SetupRegistration, plan: InstallPlan) -> bool {
    let snapshot = ProvisioningSnapshot::update(
        ProvisioningPhase::Preparing,
        0,
        "Preparing Portal installation…",
    );
    {
        let Ok(mut coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            return coordinator.install_plan.as_ref() == Some(&plan);
        }
        if coordinator.state == InstallOperationState::Complete
            || coordinator
                .install_plan
                .as_ref()
                .is_some_and(|current| current != &plan)
        {
            return false;
        }
        coordinator.registration = Some(registration.clone());
        coordinator.state = InstallOperationState::Running;
        coordinator.snapshot = snapshot.clone();
        coordinator.install_plan = Some(plan);
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Idle;
        coordinator.pending_initial_preferences_failure = None;
    }
    publish_snapshot(&registration, snapshot);
    let worker_registration = registration.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        thread::spawn(move || run_installation(worker_registration))
    })) {
        Ok(_) => true,
        Err(payload) => {
            let failure = SetupFailure::from_panic(0, "setup-coordinator", payload.as_ref());
            publish_failure(&registration, &failure);
            false
        }
    }
}

/// Whether the installer may be left: it hasn't started, or it stopped on a
/// failure. A running install owns the workspace's files.
pub fn installation_idle_or_failed() -> bool {
    setup_coordinator().lock().is_ok_and(|coordinator| {
        matches!(
            coordinator.state,
            InstallOperationState::Idle | InstallOperationState::Failed
        )
    })
}

/// Persist the exact proposal before process state changes or guest work
/// begins. Duplicate calls attach only when they match the already accepted
/// native plan.
pub fn begin_install(plan_json: &str) -> bool {
    let proposed = match InstallPlan::from_json(plan_json) {
        Ok(plan) => plan,
        Err(error) => {
            log::error!("Rejected first-run install plan: {error:#}");
            return false;
        }
    };
    let registration = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        let Some(registration) = coordinator.registration.clone() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            let matches = coordinator.install_plan.as_ref() == Some(&proposed);
            if !matches {
                log::error!("Rejected a different plan while first-run installation is active");
            }
            return matches;
        }
        if coordinator.state == InstallOperationState::Complete
            || coordinator
                .install_plan
                .as_ref()
                .is_some_and(|current| current != &proposed)
        {
            return false;
        }
        registration
    };
    let accepted = match persist_plan_before_start(Some(proposed), false) {
        Ok(plan) => plan,
        Err(error) => {
            log::error!("Could not persist first-run install plan: {error:#}");
            return false;
        }
    };
    start_installation_worker(registration, accepted)
}

/// Retry only the immutable app-private plan. This call has no plan argument
/// by design, so recreated UI defaults and changed display metrics cannot
/// replace the choices already accepted by the user.
pub fn retry_install() -> bool {
    let registration = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            return true;
        }
        if coordinator.state == InstallOperationState::Complete {
            return false;
        }
        let Some(registration) = coordinator.registration.clone() else {
            return false;
        };
        registration
    };
    let record = match load_persisted_install_plan() {
        Ok(Some(record)) => record,
        Ok(None) => {
            log::error!("Retry rejected because no accepted install plan is persisted");
            return false;
        }
        Err(error) => {
            log::error!("Retry rejected because the persisted install plan is invalid: {error:#}");
            return false;
        }
    };
    // A full disk can have kept the failure itself from being recorded. No
    // worker runs here, so a plan still in progress is the one that failed.
    if record.state() == InstallPlanState::Complete {
        log::error!("Retry rejected because the accepted plan is complete");
        return false;
    }
    let root = &rootfs();
    let classification =
        crate::core::provisioning::RuntimeArtifact::for_active_workspace().classify_runtime(root);
    if !matches!(
        classification,
        crate::core::provisioning::RuntimeClassification::Absent
            | crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
    ) {
        log::error!("Retry rejected to preserve unclassified runtime state: {classification:?}");
        return false;
    }
    let plan = match persist_plan_before_start(None, true) {
        Ok(plan) => plan,
        Err(error) => {
            log::error!("Could not re-arm accepted install plan for retry: {error:#}");
            return false;
        }
    };
    start_installation_worker(registration, plan)
}

/// Start or attach to the one explicit existing-install Anland repair.
///
/// This is intentionally a native action rather than a Compose coroutine.
/// It is accepted only for a currently marked Portal runtime, never invokes
/// Debian provisioning/extraction, and leaves the installation coordinator
/// and completion marker alone. A caller may invoke it again after a consumed
/// failure/result; while the worker is active all callers attach to it.
/// Whether the explicit Anland repair owns the guest right now.
pub fn anland_repair_running() -> bool {
    anland_repair_coordinator()
        .lock()
        .map(|coordinator| {
            coordinator.state == AnlandRepairState::Running || coordinator.result.is_some()
        })
        .unwrap_or(true)
}

pub fn repair_enable_anland() -> bool {
    if crate::android::workspace_switch::in_progress() {
        log::warn!("Ignoring Anland repair while a workspace switch runs");
        return false;
    }
    let registration = {
        let Ok(coordinator) = setup_coordinator().lock() else {
            return false;
        };
        if coordinator.state == InstallOperationState::Running {
            log::warn!("Ignoring Anland repair while Portal installation is running");
            return false;
        }
        let Some(registration) = coordinator.registration.clone() else {
            log::warn!("Ignoring Anland repair because native setup registration is unavailable");
            return false;
        };
        let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
        let classification = artifact.classify_runtime(&rootfs());
        if !classification.is_trusted_recovery() {
            log::warn!(
                "Ignoring Anland repair because the runtime is not a completed Portal install: {classification:?}"
            );
            return false;
        }
        registration
    };

    let (start, snapshot) = {
        let Ok(mut coordinator) = anland_repair_coordinator().lock() else {
            return false;
        };
        if coordinator.state == AnlandRepairState::Running || coordinator.result.is_some() {
            (false, coordinator.snapshot.clone())
        } else {
            coordinator.state = AnlandRepairState::Running;
            coordinator.snapshot = ProvisioningSnapshot::update(
                ProvisioningPhase::Preparing,
                70,
                "Preparing targeted Anland graphics repair…",
            );
            (true, coordinator.snapshot.clone())
        }
    };

    publish_repair_snapshot(&registration, snapshot);
    if !start {
        return true;
    }

    let worker_registration = registration.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        thread::spawn(move || run_anland_repair(worker_registration))
    })) {
        Ok(_) => true,
        Err(payload) => {
            publish_repair_failure(&registration, panic_text(payload.as_ref()));
            false
        }
    }
}

/// Consume the completion edge of the explicit repair operation. The result
/// is consumed only by the event-loop owner; the coordinator state remains
/// Complete/Failed so a later explicit request can retry after this edge.
pub fn take_anland_repair_result() -> Option<AnlandRepairResult> {
    anland_repair_coordinator()
        .lock()
        .ok()
        .and_then(|mut coordinator| coordinator.result.take())
}

/// Rebind a recreated Activity to an existing repair worker before the normal
/// completed-runtime path can synchronously replay setup. The worker keeps its
/// original registration handle, so the handle is rebound in place rather than
/// replaced underneath it. A pending result is included too: the event-loop
/// owner still consumes that result and performs the single Wayland handoff.
fn attach_to_anland_repair(
    registration: &SetupRegistration,
    progress: &Arc<Mutex<u16>>,
) -> Option<ProvisioningSnapshot> {
    let snapshot = anland_repair_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| {
            if coordinator.state == AnlandRepairState::Running || coordinator.result.is_some() {
                Some(coordinator.snapshot.clone())
            } else {
                None
            }
        })?;
    let active_registration = setup_coordinator()
        .lock()
        .ok()
        .and_then(|coordinator| coordinator.registration.clone())?;
    active_registration.rebind_from(registration);
    if let Ok(mut current) = progress.lock() {
        *current = snapshot.progress;
    }
    publish_repair_snapshot(&active_registration, snapshot.clone());
    Some(snapshot)
}

/// Re-publish the process-lifetime snapshot after an Activity/Compose
/// recreation. Compose also retains the value itself, but this native replay
/// makes a late overlay show deterministic.
pub fn publish_current_install_state(android_app: &AndroidApp) {
    let snapshot = setup_coordinator()
        .lock()
        .ok()
        .map(|coordinator| coordinator.snapshot.clone());
    if let Some(snapshot) = snapshot {
        crate::android::utils::compose_overlay::publish_install_state(android_app, &snapshot);
    }
}

/// Whether the setup worker has finished all guest stages and is waiting for
/// the provisional Plasma session to prove this exact persisted plan.
pub fn can_launch_pending_initial_preferences(root: &Path) -> bool {
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    if crate::core::provisioning::RuntimeArtifact::is_installed(root)
        || artifact.classify_runtime(root)
            != crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
    {
        return false;
    }
    let Ok(Some(record)) = load_persisted_install_plan() else {
        return false;
    };
    if record.state() != InstallPlanState::InProgress {
        return false;
    }
    setup_coordinator()
        .lock()
        .map(|coordinator| {
            coordinator.state == InstallOperationState::Running
                && coordinator.install_plan.as_ref() == Some(record.plan())
                && matches!(
                    &coordinator.initial_preferences_handoff,
                    InitialPreferencesHandoff::Pending(plan)
                        | InitialPreferencesHandoff::Launched(plan)
                        if plan == record.plan()
                )
        })
        .unwrap_or(false)
}

/// Build the temporary Wayland backend used only to run first-session
/// appearance/scale provisioning. The runtime marker remains absent until the
/// setup worker validates the helper's readback proof.
pub fn build_pending_wayland_backend(android_app: AndroidApp) -> anyhow::Result<PolarBearBackend> {
    let root = &rootfs();
    anyhow::ensure!(
        can_launch_pending_initial_preferences(root),
        "No validated first-run preferences handoff is pending"
    );
    {
        let mut coordinator = setup_coordinator()
            .lock()
            .map_err(|_| anyhow::anyhow!("Setup coordinator state is unavailable"))?;
        match &coordinator.initial_preferences_handoff {
            InitialPreferencesHandoff::Pending(plan) => {
                coordinator.initial_preferences_handoff =
                    InitialPreferencesHandoff::Launched(plan.clone());
            }
            InitialPreferencesHandoff::Launched(_) => {}
            _ => anyhow::bail!("Initial-preferences handoff is no longer pending"),
        }
    }
    build_wayland_backend(android_app)
}

/// Record a failed provisional Plasma launch and wake the lifecycle owner so
/// it can stop the temporary guest and return to setup under the same plan.
pub fn fail_initial_preferences_handoff(reason: &str) -> bool {
    if crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()) {
        return false;
    }
    let reason = reason.chars().take(512).collect::<String>();
    let accepted = if let Ok(mut coordinator) = setup_coordinator().lock() {
        let active_plan = match &coordinator.initial_preferences_handoff {
            InitialPreferencesHandoff::Pending(plan)
            | InitialPreferencesHandoff::Launched(plan) => Some(plan.clone()),
            InitialPreferencesHandoff::Failed(_) => return true,
            InitialPreferencesHandoff::Idle | InitialPreferencesHandoff::Proven(_) => None,
        };
        let Some(plan) = active_plan else {
            return false;
        };
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Failed(reason.clone());
        coordinator.pending_initial_preferences_failure = Some(
            "Portal couldn’t apply your appearance and display size. Tap Try again.".to_string(),
        );
        Some(plan)
    } else {
        None
    };
    let Some(_plan) = accepted else { return false };
    log::error!("Initial-preferences Plasma handoff failed: {reason}");
    diagnostics::host_event("initial-preferences-failed", &reason);
    mark_active_plan_failed();
    crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
    crate::android::utils::webview_handoff::wake_event_loop();
    true
}

/// Consume the one pending provisional failure event. The worker owns durable
/// plan failure publication; the event-loop owner uses this edge to swap away
/// from the temporary Wayland backend.
pub fn take_initial_preferences_failure() -> Option<String> {
    setup_coordinator()
        .lock()
        .ok()
        .and_then(|mut coordinator| coordinator.pending_initial_preferences_failure.take())
}

fn build_wayland_backend(android_app: AndroidApp) -> anyhow::Result<PolarBearBackend> {
    let size = android_app
        .native_window()
        .map(|nw| (nw.width(), nw.height()))
        .unwrap_or((1920, 1080));
    let guest_scale_factor = scale_factor(&android_app);
    let mut compositor = Compositor::new(size, guest_scale_factor)
        .map_err(|error| anyhow::anyhow!("Failed to build compositor: {error}"))?;
    compositor.enable_android_clipboard(android_app.clone());
    Ok(PolarBearBackend::Wayland(WaylandBackend {
        compositor,
        graphic_renderer: None,
        clock: Clock::new(),
        key_counter: 0,
        guest_scale_factor,
        touch_points: std::collections::HashMap::new(),
        scroll_centroid: None,
        touch_scroll_started: false,
        native_touch_active: false,
        native_touch_preferred: std::fs::read_to_string(format!(
            "{}/touch-mode",
            crate::core::config::APP_FILES_ROOT
        ))
        .map(|value| !value.trim().eq_ignore_ascii_case("pointer"))
        .unwrap_or(true),
        touch_mode: TouchMode::Undecided,
        touch_down_position: None,
        touch_down_time: None,
        touch_down_generation: None,
        touch_slop_px: touch_slop_px(&android_app),
        long_press_timeout_ms: long_press_timeout_ms(&android_app),
        pointer_pressed: false,
        finger_scroll_axes: Default::default(),
        continuous_scroll_axes: Default::default(),
        presentation_sequence: 0,
        // Nominal output mode is the stable preferred target resolved from
        // `Display.getSupportedModes()` (144 Hz on the OnePlus Pad 3,
        // otherwise the device maximum): never the transient cold-start VRR
        // reading. The live physical rate is tracked separately in
        // `physical_refresh_millihz` for diagnostics/pacing and never
        // rewrites `wl_output`.
        refresh_rate_millihz: crate::android::utils::ndk::preferred_high_refresh_millihz(
            &android_app,
        ),
        physical_refresh_millihz: active_refresh_millihz(&android_app),
        pressed_keys: std::collections::HashSet::new(),
        function_keys: Default::default(),
        button_tracker: crate::core::pointer_buttons::PointerButtonTracker::new(),
        suppressed_touch_ids: std::collections::HashSet::new(),
        last_plasma_poll_ms: None,
        last_refresh_poll_ms: None,
        frame_rate_requested: false,
        kwin_commit_gate: crate::core::presentation::KwinCommitGate::new(),
        socket_watcher: None,
        output_dirty: true,
        output_damage_tracker: None,
        output_damage_signature: None,
        frame_pacer: crate::android::accessibility::event_loop_proxy()
            .and_then(crate::android::utils::frame_pacing::AndroidFramePacer::new),
        frame_timeline: None,
        frame_timeline_stats: Default::default(),
        pipeline_stats: Default::default(),
        surface_control_cursor: None,
        frame_in_flight: false,
        anland: None,
        surface_convergence: crate::core::surface_geometry::SurfaceConvergence::new(),
        android_app,
    }))
}

/// Construct the Wayland backend after a provisioning worker has committed
/// and revalidated the durable installation marker. This deliberately does
/// not call any setup stage: the immediate first-install handoff must not
/// replay work that has just succeeded. Normal future launches use the
/// committed-runtime repair path, which leaves first-run stages behind.
pub fn build_committed_wayland_backend(
    android_app: AndroidApp,
) -> anyhow::Result<PolarBearBackend> {
    anyhow::ensure!(
        crate::core::provisioning::RuntimeArtifact::is_installed(&rootfs()),
        "Committed Portal runtime is no longer bootable"
    );
    // The completion marker is not enough to choose a renderer: a process
    // could have died after an older install committed but before this config
    // was initialized. Repair/validate the durable choice at the handoff
    // boundary so a fresh Anland-capable install can never silently take the
    // QPainter path because the flag is absent.
    crate::android::anland::ensure_renderer_mode()
        .map_err(|error| anyhow::anyhow!("renderer-mode is not durable: {error:#}"))?;
    build_wayland_backend(android_app)
}

/// Backwards-compatible setup entry point. Lifecycle owners that can dismiss
/// the provisioning popup in-process should use `setup_with_completion`.
pub fn setup(android_app: AndroidApp) -> PolarBearBackend {
    setup_with_completion(android_app, None)
}

fn setup_failure_backend(
    registration: &SetupRegistration,
    plan: Option<InstallPlan>,
    message: &str,
) -> PolarBearBackend {
    if let Some(plan) = plan.as_ref() {
        if let Ok(Some(record)) = load_persisted_install_plan() {
            if record.plan() == plan && record.state() == InstallPlanState::InProgress {
                if let Err(error) = persist_install_plan_state(plan, InstallPlanState::Failed) {
                    log::error!("Could not persist setup recovery failure: {error:#}");
                }
            }
        }
    }
    let snapshot = ProvisioningSnapshot::failed(message.to_string());
    if let Ok(mut coordinator) = setup_coordinator().lock() {
        coordinator.registration = Some(registration.clone());
        coordinator.state = InstallOperationState::Failed;
        coordinator.snapshot = snapshot.clone();
        coordinator.install_plan = plan;
        coordinator.initial_preferences_handoff = InitialPreferencesHandoff::Idle;
        coordinator.pending_initial_preferences_failure = None;
    }
    crate::android::utils::webview_handoff::cancel_initial_preferences_handoff();
    publish_snapshot(registration, snapshot);
    let mut backend = StatusBackend::build();
    backend.error = ErrorVariant::Setup(message.to_string());
    PolarBearBackend::Status(backend)
}

fn is_truly_fresh_runtime(root: &Path) -> bool {
    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    if artifact.classify_runtime(root) != crate::core::provisioning::RuntimeClassification::Absent {
        return false;
    }
    let Some(base) = root.parent() else {
        return false;
    };
    [
        "runtime-B.staging",
        "runtime-B.previous",
        "runtime-B.previous.pending",
    ]
    .iter()
    .all(|name| !base.join(name).exists())
}

/// A committed desktop retains its own Plasma and application settings.
/// Check the renderer and crash support here. Login migration and session
/// assets belong to the tracked launch worker.
fn prepare_committed_runtime(registration: &SetupRegistration) -> Result<(), SetupFailure> {
    let root = &rootfs();
    let renderer = crate::android::anland::ensure_renderer_mode()
        .map_err(|error| SetupFailure::from_detail(2, "renderer-mode", format!("{error:#}")))?;
    if matches!(renderer, crate::android::anland::RendererKind::Anland)
        && crate::core::config::active_distro().uses_host_mesa_layer()
        && !super::mesa_layer::is_provisioned()
    {
        super::mesa_layer::provision_with_progress(|message| {
            diagnostics::host_event("mesa-provisioning", &message);
            publish_snapshot(
                registration,
                ProvisioningSnapshot::update(
                    ProvisioningPhase::Configuring,
                    78,
                    "Preparing Portal graphics…",
                ),
            );
        })
        .map_err(|error| SetupFailure::from_detail(9, "mesa-kgsl-layer", format!("{error:#}")))?;
    }
    // The launch worker syncs and validates session assets and prepares
    // login immediately before Plasma. A retry always starts from scratch.
    sync_crash_handler(root)
        .map_err(|error| SetupFailure::from_detail(10, "crash-handler", format!("{error:#}")))?;

    Ok(())
}

/// Provision the guest and invoke `on_complete` after the final stage without
/// recreating the NativeActivity. The lifecycle owner can use that callback to
/// send an event through its event-loop proxy and construct the Wayland backend
/// in the current activity.
pub fn setup_with_completion(
    android_app: AndroidApp,
    on_complete: Option<SetupCompletionCallback>,
) -> PolarBearBackend {
    let progress = Arc::new(Mutex::new(0));

    // Before the engine probe, which would fail here too and blame the device.
    let files_dir = get_application_context().data_dir;
    if !crate::core::config::runs_in_primary_profile(&files_dir, Path::new(APP_FILES_ROOT)) {
        log::error!(
            "Portal runs outside the primary Android profile: files dir {}",
            files_dir.display()
        );
        diagnostics::host_event("setup-unsupported", "not the primary Android profile");
        return PolarBearBackend::Status(StatusBackend::unsupported(
            android_app,
            "Portal only runs in your device's main profile. Open it there instead of a work \
             profile, Private Space or another user.",
        ));
    }
    if !GuestRuntime::is_supported(&android_app) {
        log::info!("Guest engine support check failed, showing Device Unsupported page");
        diagnostics::host_event("setup-unsupported", "guest engine support probe failed");
        return PolarBearBackend::Status(StatusBackend::unsupported(
            android_app,
            "This device can't run Portal's Linux environment.",
        ));
    }
    let registration = SetupRegistration::new(android_app.clone(), progress.clone(), on_complete);

    // An explicit Anland migration is a separate process-lifetime operation.
    // Activity/Compose recreation must attach to it before the completed
    // runtime branch below has a chance to replay the broad setup pipeline.
    if attach_to_anland_repair(&registration, &progress).is_some() {
        return PolarBearBackend::Status(StatusBackend::build());
    }

    let artifact = crate::core::provisioning::RuntimeArtifact::for_active_workspace();
    let root = &rootfs();
    let existing_operation = setup_coordinator()
        .lock()
        .ok()
        .map(|coordinator| (coordinator.state, coordinator.snapshot.clone()));
    // A new NativeActivity/Compose instance may ask for setup while the
    // process-lifetime worker is still running. Rebind the existing sink and
    // return a receiver for the new UI; never reset the coordinator to Idle or
    // launch a second provisioning worker.
    if matches!(
        existing_operation,
        Some((InstallOperationState::Running, _))
    ) {
        set_registration(
            registration,
            InstallOperationState::Running,
            ProvisioningSnapshot::update(
                ProvisioningPhase::Preparing,
                0,
                "Reconnecting to Portal installation…",
            ),
        );
        return PolarBearBackend::Status(StatusBackend::build());
    }
    // A failed operation is also process-lifetime state. Rebinding after an
    // Activity recreation must keep the Retry screen visible; otherwise a
    // resume would silently turn a known failure back into Idle and the HTML
    // fallback could start an uncontrolled retry loop.
    if let Some((InstallOperationState::Failed, snapshot)) = existing_operation {
        set_registration(registration, InstallOperationState::Failed, snapshot);
        let mut backend = StatusBackend::build();
        backend.error = ErrorVariant::Setup(
            setup_coordinator()
                .lock()
                .ok()
                .and_then(|coordinator| coordinator.snapshot.error.clone())
                .unwrap_or_else(|| "Portal setup paused. Tap Try again.".to_string()),
        );
        return PolarBearBackend::Status(backend);
    }

    // The plan is the source of truth for a first-run transaction. A new
    // process resumes the immutable InProgress record; it never reconstructs
    // accepted selections from whatever defaults a recreated UI happens to
    // display. A malformed record is actionable unless a committed runtime
    // marker already makes that transaction redundant.
    let persisted_plan = match load_persisted_install_plan() {
        Ok(record) => record,
        Err(error)
            if crate::core::provisioning::RuntimeArtifact::is_installed(root)
                || artifact.is_legacy_complete(root) =>
        {
            log::error!("Ignoring invalid first-run plan beside trusted runtime marker: {error:#}");
            None
        }
        Err(error) => {
            let message = format!(
                "Portal found a damaged first-run plan and preserved the existing runtime. Export diagnostics or restore the accepted plan before retrying. ({error:#})"
            );
            return setup_failure_backend(&registration, None, &message);
        }
    };

    if crate::core::provisioning::RuntimeArtifact::is_installed(root)
        || artifact.is_legacy_complete(root)
    {
        // Permanent: an installed Arch workspace has no desktop without the GPU
        // renderer, so say so instead of offering a Retry that can't succeed.
        if let Some(reason) = crate::core::config::active_distro()
            .unavailable_reason(crate::android::anland::kgsl_available())
        {
            log::error!("Installed workspace can't start on this device: {reason}");
            diagnostics::host_event("setup-unsupported", reason);
            return PolarBearBackend::Status(StatusBackend::unsupported(android_app, reason));
        }
        if let Some(record) = persisted_plan.as_ref() {
            if record.state() == InstallPlanState::InProgress {
                // The installation marker is the durable commit point. This
                // repairs a crash between marker creation and Complete-record
                // persistence without re-running first-run-only work.
                if let Err(error) = record
                    .with_state(InstallPlanState::Complete)
                    .write_atomic(&persisted_install_plan_path())
                {
                    log::warn!("Could not reconcile completed install-plan record: {error:#}");
                }
            }
        }
        // A committed runtime has crossed the first-run transaction boundary.
        // Keep its marker and user configuration intact while refreshing only
        // Portal-owned support and migrating the login once.
        let initial = ProvisioningSnapshot::update(
            ProvisioningPhase::Configuring,
            70,
            "Checking the existing Portal installation…",
        );
        set_registration(
            registration.clone(),
            InstallOperationState::Running,
            initial,
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prepare_committed_runtime(&registration)
        }));
        let result = match result {
            Ok(result) => result,
            Err(payload) => Err(SetupFailure::from_panic(
                0,
                "setup-coordinator",
                payload.as_ref(),
            )),
        };
        match result {
            Ok(()) => {
                set_operation_complete(&registration);
                match build_wayland_backend(android_app) {
                    Ok(backend) => return backend,
                    Err(error) => {
                        let failure =
                            SetupFailure::from_detail(12, "wayland-backend", format!("{error:#}"));
                        publish_failure(&registration, &failure);
                        let mut backend = StatusBackend::build();
                        backend.error = ErrorVariant::Setup(failure.user_message);
                        return PolarBearBackend::Status(backend);
                    }
                }
            }
            Err(failure) => {
                publish_failure(&registration, &failure);
                let mut backend = StatusBackend::build();
                backend.error = ErrorVariant::Setup(failure.user_message);
                return PolarBearBackend::Status(backend);
            }
        }
    }

    if let Some(record) = persisted_plan {
        match record.state() {
            InstallPlanState::Complete => {
                return setup_failure_backend(
                    &registration,
                    Some(record.plan().clone()),
                    "Portal has a completed setup plan but its runtime marker is missing. The existing guest was preserved; export diagnostics before recovery.",
                );
            }
            InstallPlanState::Failed | InstallPlanState::InProgress => {
                // Reopening Portal continues setup, whether it was stopped
                // by Android or failed last time: that is what Retry would
                // do, and the user already said Begin.
                let retrying = record.state() == InstallPlanState::Failed;
                let classification = artifact.classify_runtime(root);
                if !matches!(
                    classification,
                    crate::core::provisioning::RuntimeClassification::Absent
                        | crate::core::provisioning::RuntimeClassification::ValidatedImageOnly
                ) {
                    let message = format!(
                        "Portal found a partial runtime for the accepted setup plan ({classification:?}) and preserved it. Export diagnostics before recovery."
                    );
                    return setup_failure_backend(
                        &registration,
                        Some(record.plan().clone()),
                        &message,
                    );
                }
                let plan = match persist_plan_before_start(None, retrying) {
                    Ok(plan) => plan,
                    Err(error) => {
                        let message = format!(
                            "Portal could not resume the accepted setup plan; the guest was preserved. Export diagnostics before recovery. ({error:#})"
                        );
                        return setup_failure_backend(
                            &registration,
                            Some(record.plan().clone()),
                            &message,
                        );
                    }
                };
                if !start_installation_worker(registration.clone(), plan) {
                    return setup_failure_backend(
                        &registration,
                        Some(record.plan().clone()),
                        "Portal could not restart its accepted setup worker. The guest and choices were preserved; tap Try again or export diagnostics.",
                    );
                }
                return PolarBearBackend::Status(StatusBackend::build());
            }
        }
    }

    if !is_truly_fresh_runtime(root) {
        return setup_failure_backend(
            &registration,
            None,
            "Portal found an existing or partial runtime without its accepted setup plan. It was preserved; export diagnostics or restore the plan before retrying.",
        );
    }
    let initial = ProvisioningSnapshot::update(
        ProvisioningPhase::Idle,
        0,
        "Portal setup is ready to begin.",
    );
    set_registration(registration, InstallOperationState::Idle, initial);
    PolarBearBackend::Status(StatusBackend::build())
}

#[cfg(test)]
mod tests {
    use super::{normalize_guest_text, supervise_plasmashell_autostart};

    #[test]
    fn guest_scripts_are_written_with_unix_line_endings() {
        assert_eq!(
            normalize_guest_text("#!/bin/bash\r\nready\r\n"),
            "#!/bin/bash\nready\n"
        );
        assert_eq!(normalize_guest_text("line\rnext\n"), "line\next\n");
    }

    #[test]
    fn plasma_shell_supervisor_preserves_distro_autostart_permissions() {
        let distro = "[Desktop Entry]\nExec=/usr/bin/plasmashell\nX-DBUS-ServiceName=org.kde.plasmashell\nX-KDE-autostart-phase=0\nX-KDE-Wayland-Interfaces=org_kde_plasma_window_management\n";
        let supervised = supervise_plasmashell_autostart(distro).unwrap();
        assert_eq!(
            supervised,
            distro.replace(
                "Exec=/usr/bin/plasmashell",
                "Exec=/usr/local/bin/localdesktop-plasmashell-supervisor"
            )
        );
        assert_eq!(
            supervise_plasmashell_autostart(&supervised).unwrap(),
            supervised
        );
        assert!(supervise_plasmashell_autostart("[Desktop Entry]\nExec=/tmp/other\n").is_err());
    }
}
