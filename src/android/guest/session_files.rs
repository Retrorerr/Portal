//! What a Linux system needs from Portal at every start: session scripts,
//! service stand-ins, preloads and their settings. Synced from the app, so
//! fixes reach existing systems without a new image.

use super::{
    assets::{
        normalize_guest_text, sync_guest_asset, write_default_file, write_executable,
        write_guest_binary, write_guest_binary_result, write_python, write_systemctl,
    },
    debian::{ensure_apt_lock_wait, ensure_desktop_services, sync_firefox_esr_diversion},
    network_files::{sync_android_timezone, sync_guest_network_config},
    overlays::{sync_kwin_overlay, KWIN_ANLAND_LIBRARY, KWIN_LIBRARY},
    setup::panic_text,
    user_config::{
        chroot_home_dir, parse_kv_lines, render_kv_lines, repair_virtual_keyboard_toggle,
        set_kv_value, skip_hidden_splash, sync_initial_desktop_defaults,
    },
};
use crate::{
    android::{diagnostics, runtime::guest::GuestRuntime},
    core::{
        config::rootfs, guest_browser as browser, guest_sudo, runtime::ProcessSpec, signal::Signal,
    },
};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    sync::Arc,
};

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
pub(super) const CHROMIUM_ENTRIES_HELPER: &str = r#"#!/bin/sh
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

/// Lets the `sudo` or `wheel` group (the desktop user) administer the system
/// without a password, as `/etc/sudoers.d/portal-desktop` already does for sudo.
const POLKIT_ADMIN_RULE: &str =
    "// Managed by Portal: the desktop account has no password, as with sudo.\n\
polkit.addRule(function(action, subject) {\n    \
if (subject.isInGroup(\"sudo\") || subject.isInGroup(\"wheel\"))\n        \
return polkit.Result.YES;\n});\n";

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

pub(super) fn sync_guest_session_directories(fs_root: &Path) -> anyhow::Result<()> {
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
pub(super) fn sync_portal_runtime_assets(fs_root: &Path, ui_scale: i32) {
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
        .and_then(|entry| {
            Ok((
                crate::core::plasma_panels::supervise_plasmashell_autostart(&entry)?,
                entry,
            ))
        }) {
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
    if let Err(error) =
        crate::core::guest_fonts::sync(fs_root, Path::new(crate::core::guest_fonts::ANDROID_FONTS))
    {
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
pub(super) fn sync_sudo_access(fs_root: &Path) {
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
pub(super) fn refresh_chromium_entries(fs_root: &Path) {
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

/// Also run at every session start (`sync_portal_runtime_assets`), so
/// existing installs pick up a changed shim.
pub(super) fn sync_bwrap_shim(fs_root: &Path) {
    let wrapper_path = fs_root.join("usr/local/bin/bwrap");

    // Replace old pass-through shims on upgrade. Never strip requested isolation.
    let wrapper = include_str!("../../../assets/portal-bwrap.sh");
    write_executable(&wrapper_path, wrapper);
}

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

/// Stage Portal's Arch desktop shell setup scripts and direct-Anland Hyprland
/// runtime files into the guest rootfs so both first-run setup and live veil
/// shell switches always run the latest version.
pub(super) fn sync_arch_shell_setup_scripts(fs_root: &Path) {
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

/// Also run at every session start, like `sync_bwrap_shim`.
pub(super) fn sync_system_services(fs_root: &Path) {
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

fn sync_session_runtime_files(fs_root: &Path, ui_scale: i32) {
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
pub(super) fn try_sync_session_runtime_files(fs_root: &Path, ui_scale: i32) -> anyhow::Result<()> {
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
pub(super) fn prepare_desktop_login(migrate_legacy: bool, stop: Arc<Signal>) -> anyhow::Result<()> {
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

pub(super) fn validate_required_session_files(fs_root: &Path) -> anyhow::Result<()> {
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
