//! The desktop user's configuration: first-setup defaults, and the few keys a
//! session needs that Plasma or its apps would otherwise lose.

use super::{
    assets::{normalize_guest_text, GuestAssets},
    debian::{sync_base_files_defaults, sync_debian_package_management},
    overlays::sync_crash_handler,
    session_files::try_sync_session_runtime_files,
    setup::{checked, SetupOptions, StageOutput},
};
use crate::{
    android::utils::application_context::get_application_context,
    core::{config::rootfs, guest_browser as browser},
};
use anyhow::Context;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

const KONSOLE_CONFIG: &str = include_str!("../../../assets/konsole/konsolerc");

const KONSOLE_PROFILE: &str = include_str!("../../../assets/konsole/LocalDesktop.profile");

/// New installs start with a link to Portal's GitHub page and a short note. The
/// link is an application, as `gio launch`, which some shells open desktop icons
/// with, takes no `Type=Link`.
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

/// `KWin` only drives Portal's input method (the Android keyboard bridge) while its virtual
/// keyboard is enabled. Plasma's Virtual Keyboard tray toggle turns that off in kwinrc for
/// good, after which no guest Wayland text field opens the Android keyboard again; Portal
/// has no other on-screen keyboard to offer, so a session never starts with it off.
pub(super) fn repair_virtual_keyboard_toggle(fs_root: &Path) {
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
            upsert_kconfig_value(&kwinrc, "Wayland", "VirtualKeyboardEnabled", "true")
        {
            log::warn!("Could not re-enable KWin's virtual keyboard: {error}");
        }
    }
}

/// Plasma's startup splash plays behind Portal's veil, which stays up until
/// the desktop itself shows, so nobody ever sees it. Its QML process only
/// competes with plasmashell while the workspace starts. Applying a global
/// theme (first-run appearance, or System Settings) turns it back on.
pub(super) fn skip_hidden_splash(fs_root: &Path) {
    let username = get_application_context().local_config.user.username;
    let ksplashrc = chroot_home_dir(fs_root, &username).join(".config/ksplashrc");
    let text = fs::read_to_string(&ksplashrc).unwrap_or_default();
    for (key, value) in [("Engine", "none"), ("Theme", "None")] {
        if kconfig_value(&text, "KSplash", key) == Some(value) {
            continue;
        }
        if let Err(error) = upsert_kconfig_value(&ksplashrc, "KSplash", key, value) {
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

#[derive(Debug)]
pub(super) enum KvLine {
    Entry {
        key: String,
        value: String,
        prefix: String,
        delimiter: char,
    },
    Other(String),
}

pub(super) fn parse_kv_lines(content: &str, delimiter: char) -> Vec<KvLine> {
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

pub(super) fn set_kv_value(lines: &mut Vec<KvLine>, key: &str, value: &str, delimiter: char) {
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

pub(super) fn render_kv_lines(lines: &[KvLine]) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        match line {
            KvLine::Entry {
                key,
                value,
                prefix,
                delimiter,
            } => out.push(format!("{prefix}{key}{delimiter} {value}")),
            KvLine::Other(raw) => out.push(raw.clone()),
        }
    }
    let mut content = out.join("\n");
    content.push('\n');
    content
}

pub(super) fn chroot_home_dir(fs_root: &Path, username: &str) -> PathBuf {
    if username == "root" {
        fs_root.join("root")
    } else {
        fs_root.join(format!("home/{username}"))
    }
}

/// Update one `KConfig` key while preserving unrelated groups, comments and
/// user preferences. Plasma's classic-session switch is an upgrade-sensitive
/// setting, so unlike an initial default it must be repaired on every setup.
fn upsert_kconfig_value(path: &Path, group: &str, key: &str, value: &str) -> std::io::Result<()> {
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
        .map_or(lines.len(), |(index, _)| index);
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

pub(super) fn sync_initial_desktop_defaults(fs_root: &Path) -> anyhow::Result<()> {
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
        .context("Could not install the desktop cache tools")?;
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
        anyhow::ensure!(
            sync_base_files_defaults(fs_root, &home_dir),
            "Debian shell startup defaults could not be repaired; refusing guest launch"
        );
        sync_debian_package_management(fs_root)?;
    }
    sync_initial_plasma_defaults(fs_root)
}

/// Portal's defaults for a Plasma that hasn't started yet: in a workspace
/// still being set up, or one where a shell switch has just added Plasma.
pub(super) fn sync_initial_plasma_defaults(fs_root: &Path) -> anyhow::Result<()> {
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
    )?;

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
                    .context("Could not repair the default panel launchers")?;
            }
        }
        if let Some(parent) = panel_marker.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(panel_marker, "migrated\n");
    }
    let kscreenlockerrc = config_dir.join("kscreenlockerrc");
    upsert_kconfig_value(&kscreenlockerrc, "Daemon][$i", "Autolock", "false")?;
    upsert_kconfig_value(&kscreenlockerrc, "Daemon][$i", "LockOnResume", "false")?;
    upsert_kconfig_value(&kscreenlockerrc, "Daemon][$i", "Timeout", "0")?;
    Ok(())
}

/// Select Portal's profile once for runtimes that previously defaulted to the
/// extracted Debian `Profile 1.profile`.  After this migration the user's
/// selected profile is authoritative; later launches never rewrite `konsolerc`
/// or any profile launch keys.
fn migrate_konsole_profile(assets: &GuestAssets<'_>, home_dir: &Path, guest_home: &str) {
    let config_dir = home_dir.join(".config");
    let config_path = config_dir.join("konsolerc");
    let profile_dir = home_dir.join(".local/share/konsole");
    let profile_path = profile_dir.join("LocalDesktop.profile");
    let marker = home_dir.join(".local/state/portal/konsole-profile-v2");

    assets.default_text(&config_path, KONSOLE_CONFIG);
    assets.default_text(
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

pub(super) fn setup_plasma_wayland(_options: &SetupOptions) -> StageOutput {
    checked(prepare_plasma())
}

fn prepare_plasma() -> anyhow::Result<()> {
    let fs_root = &rootfs();
    let username = get_application_context().local_config.user.username;
    let home_dir = chroot_home_dir(fs_root, &username);
    try_sync_session_runtime_files(fs_root)?;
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

    let assets = GuestAssets::new(fs_root);
    sync_crash_handler(&assets);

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
    migrate_konsole_profile(&assets, &home_dir, &guest_home);

    let config_dir = home_dir.join(".config");
    let autostart_dir = config_dir.join("autostart");
    // Plasma 6's launcher reads this KConfig gate; the similarly named
    // environment variables are not sufficient on current Plasma releases.
    // Keep the setting in the user's config so startplasma-wayland takes the
    // classic dbus-run-session path and never asks a missing user systemd to
    // own the session bus.
    let startkde_config = config_dir.join("startkderc");
    assets.default_text(&startkde_config, "[General]\nsystemdBoot=false\n");
    upsert_kconfig_value(&startkde_config, "General", "systemdBoot", "false")?;
    assets.text(
        config_dir.join("ksmserverrc"),
        "[General]\nloginMode=emptySession\nconfirmLogout=false\n",
    );
    assets.text(autostart_dir.join("portal-ibus-daemon.desktop"), "[Desktop Entry]\nName=Portal IBus Daemon\nType=Application\nExec=/usr/local/bin/portal-ibus-lazy\nX-GNOME-Autostart-enabled=true\nX-KDE-autostart-after=panel\nNoDisplay=true\n");
    assets.text(
        autostart_dir.join("powerdevil.desktop"),
        "[Desktop Entry]\nName=Power Management\nType=Application\nHidden=true\nOnlyShowIn=KDE;\n",
    );

    let kwinrc = config_dir.join("kwinrc");
    upsert_kconfig_value(&kwinrc, "Input", "TabletMode", "off")?;
    upsert_kconfig_value(
        &kwinrc,
        "Wayland",
        "InputMethod",
        "/usr/share/applications/portal-ime.desktop",
    )?;
    upsert_kconfig_value(&kwinrc, "Wayland", "VirtualKeyboardMode", "1")?;

    // First setup only (this stage does not run on an installed runtime), so
    // a file the user deletes stays deleted.
    let desktop_dir = home_dir.join("Desktop");
    if let Err(error) = seed_desktop_files(&desktop_dir) {
        log::warn!("Desktop link and note not created: {error:#}");
    }

    Ok(assets.finish()?)
}

/// The link as installs up to 3.5.0 got it, which only Plasma opens.
const OLD_DESKTOP_LINK: &str = "[Desktop Entry]\nType=Link\nName=Portal on GitHub\nComment=Portal's source, documentation and releases\nURL=https://github.com/Retrorerr/Portal\nIcon=internet-web-browser\n";

/// Replace the old link where it is still there as Portal wrote it.
pub(super) fn repair_desktop_link(fs_root: &Path) {
    let username = get_application_context().local_config.user.username;
    let (name, contents, _) = DESKTOP_FILES[0];
    let path = chroot_home_dir(fs_root, &username)
        .join("Desktop")
        .join(name);
    if !fs::symlink_metadata(&path).is_ok_and(|entry| entry.is_file())
        || !fs::read_to_string(&path).is_ok_and(|text| text == OLD_DESKTOP_LINK)
    {
        return;
    }
    // In place: the file keeps its owner and mode.
    if let Err(error) = fs::write(&path, normalize_guest_text(contents)) {
        log::warn!("Could not renew the desktop link: {error}");
    }
}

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
