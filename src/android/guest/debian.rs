//! Keeping a Debian system's packages in order: what Portal adds, what an
//! interrupted dpkg left behind, and what the packages can't do here.

use super::setup::{panic_text, validate_optional_app_apt_setup, SetupOptions, StageOutput};
use crate::{
    android::runtime::guest::GuestRuntime,
    core::{config::rootfs, guest_browser as browser, runtime::ProcessSpec, signal::Signal},
};
use anyhow::Context;
use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process,
    sync::Arc,
    thread,
};

pub(super) const DPKG_INFO_MIGRATION_MARKER: &str = "var/lib/localdesktop/dpkg-info-multiarch-v1";

const DESKTOP_SERVICE_PACKAGES: &[&str] = &[
    "xdg-desktop-portal",
    "xdg-desktop-portal-kde",
    "xdg-desktop-portal-gtk",
    "xdg-utils",
];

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

/// Shadows Debian's ESR menu entry while Mozilla's Firefox is installed, so
/// the menu and taskbar offer one Firefox. ESR itself stays installed as what
/// `/usr/bin/firefox` falls back to; removing Mozilla's build brings its entry
/// back on the next launch. The override is ESR's own entry plus `NoDisplay`:
/// KDE skips a `Hidden=true` override and falls back to `/usr/share`'s copy.
const FIREFOX_ESR_MENU_OVERRIDE: &str = "usr/local/share/applications/firefox-esr.desktop";

const FIREFOX_ESR_MENU_ENTRY: &str = "usr/share/applications/firefox-esr.desktop";

pub(super) fn installed_dpkg_packages(fs_root: &Path) -> anyhow::Result<HashSet<String>> {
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
pub(super) fn sync_base_files_defaults(fs_root: &Path, home_dir: &Path) -> bool {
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
pub(super) fn sync_debian_package_management(fs_root: &Path) {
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

/// Install the freedesktop/KDE session integration once at the privileged
/// boundary. A later user removal is respected: the marker prevents cold
/// launches from reinstalling packages or rewriting desktop preferences.
pub(super) fn ensure_desktop_services(root: &Path, stop: Arc<Signal>) -> anyhow::Result<()> {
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

/// Read from the host, so a normal launch starts no guest process for it.
pub(super) fn dpkg_work_pending(root: &Path) -> bool {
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
pub(super) fn repair_package_dependencies(root: &Path, current: &dyn Fn() -> bool) {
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
pub(super) fn ensure_battery_widget(root: &Path, current: &dyn Fn() -> bool) {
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

pub(super) fn ensure_desktop_extras(root: &Path, current: &dyn Fn() -> bool) {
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
pub(super) fn ensure_app_compatibility(root: &Path, current: &dyn Fn() -> bool) {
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
pub(super) fn sync_firefox_esr_diversion(root: &Path) -> bool {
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
pub(super) fn ensure_apt_lock_wait(root: &Path) {
    let path = root.join("etc/apt/apt.conf.d/50portal-lock-wait");
    if path.is_file() {
        return;
    }
    if let Err(error) = fs::write(&path, "DPkg::Lock::Timeout \"600\";\n") {
        log::warn!("apt lock wait could not be configured: {error}");
    }
}

/// Mozilla's Firefox before the first desktop, so the first Firefox the
/// user opens is it rather than the image's ESR fallback. Not fatal: offline,
/// `spawn_background_installs` retries on a later launch.
pub(super) fn setup_mozilla_firefox(_: &SetupOptions) -> StageOutput {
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

pub(super) fn install_mozilla_firefox(root: &Path, current: &dyn Fn() -> bool) {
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

/// Repair the complete IBus bridge on older/partial images. Fresh images
/// include these dependencies. Check actual components rather than the old
/// completion marker or daemon alone, so a missing binding/client plugin is
/// repaired on the next launch too. Blocks its caller, a setup stage's thread
/// or the background installs, so no apt job here outlives its turn and races
/// the next one: the provisional first session starts those installs as well.
pub(super) fn provision_ibus_packages(fs_root: &Path) {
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

/// The background installs run behind the desktop, so logging out (which
/// closes Portal), a crash or Android can stop one inside dpkg. dpkg then
/// refuses every later install, these jobs' retries and the user's own
/// `sudo apt install` included, until the interrupted work is finished.
pub(super) fn finish_interrupted_package_work(root: &Path) {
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
