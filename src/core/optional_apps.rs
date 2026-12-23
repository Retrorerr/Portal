//! Install, removal and availability policy for Portal's optional apps.
//!
//! The first-run installer and the Return screen's app manager share these
//! commands. Every shell fragment is fixed text chosen by the
//! [`OptionalApp`] allowlist; nothing from the UI is interpolated.

use crate::core::{
    distro::GuestDistro,
    install_plan::{AppRequirement, OptionalApp},
    update_sources::{CHATGPT_ARCH_INSTALLER_URL, CHATGPT_DEB_URL},
};
use std::{collections::HashSet, fs, path::Path};

/// Guest log for every optional-app apt run.
pub const OPTIONAL_APPS_LOG: &str = "/tmp/portal-optional-apps-v1.log";
/// Present while Steam is installed; Portal keeps its launcher, compat tool
/// and lsof shim in sync only then.
pub const STEAM_MARKER_REL: &str = "var/lib/localdesktop/steam-installed-v1";
/// Steam's data root for the desktop user, relative to their home.
pub const STEAM_ROOT_HOME_REL: &str = ".local/share/Steam";

/// apt with machine-readable progress on fd 3. Recommends are installed, as
/// apt does by default: they are part of how a package is meant to install.
const APT_INSTALL: &str = "apt-get install -y -o APT::Status-Fd=3";
const APT_PURGE: &str = "apt-get purge -y -o APT::Status-Fd=3";

/// What the device offers, read once per catalog request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceCapabilities {
    /// The Anland renderer (KWin on the Adreno GPU) is selected.
    pub anland: bool,
    /// `/dev/kgsl-3d0` exists, so Turnip has a GPU to drive.
    pub kgsl: bool,
    pub page_size: usize,
}

/// Why `app` cannot run on this device, or `None` when it can.
pub fn unavailable_reason(app: OptionalApp, caps: DeviceCapabilities) -> Option<&'static str> {
    unavailable_reason_for(app, caps, GuestDistro::Debian13)
}

/// Why `app` cannot run on this device for `distro`, or `None` when it can.
pub fn unavailable_reason_for(
    app: OptionalApp,
    caps: DeviceCapabilities,
    distro: GuestDistro,
) -> Option<&'static str> {
    if install_command_for(app, distro).is_none() {
        return Some(match distro {
            GuestDistro::Omarchy => "Install from Omarchy menu",
            _ => "Not published for this Linux",
        });
    }
    match app.requirement() {
        AppRequirement::None => None,
        // Proton, DXVK and VKD3D need hardware Vulkan, which Portal has only
        // through Turnip on KGSL. FEX supports only 4 KiB pages.
        AppRequirement::GpuGaming if !caps.kgsl => Some("Needs an Adreno GPU"),
        AppRequirement::GpuGaming if caps.page_size != 4096 => Some("Needs a 4 KB page kernel"),
        AppRequirement::GpuGaming if !caps.anland => Some("Needs GPU graphics mode"),
        AppRequirement::GpuGaming => None,
    }
}

/// Finishes Debian work an earlier run left half-done. A logout, a crash or
/// Android can end Portal while dpkg is unpacking or configuring, and from
/// then on every apt install fails with "dpkg was interrupted" until this
/// runs; with nothing to finish it returns at once. The image is extracted
/// without maintainer scripts, so gawk's awk alternative, which they call, is
/// restored first. Conffile questions keep the current file, as there is no
/// one to answer them.
pub const FINISH_INTERRUPTED_DPKG: &str = "(test -x /usr/bin/awk || \
     update-alternatives --quiet --install /usr/bin/awk awk /usr/bin/gawk 10) && \
     dpkg --force-confdef --force-confold --configure -a";

/// Whether dpkg's status file lists a package it has not finished unpacking,
/// configuring or running triggers for.
pub fn has_unfinished_packages(status: &str) -> bool {
    status
        .lines()
        .filter_map(|line| line.strip_prefix("Status: "))
        .any(|line| {
            !matches!(
                line.split(' ').nth(2),
                Some("installed" | "config-files" | "not-installed")
            )
        })
}

/// Bring dpkg/apt to a usable state before installing anything.
pub fn prepare_apt_command() -> String {
    format!(
        "{FINISH_INTERRUPTED_DPKG} && \
         apt-get -q update && \
         apt-get install -y --no-remove --no-install-recommends --fix-broken"
    )
}

/// Prepare the active distro's package manager before installing optional apps.
/// Arch refreshes and upgrades in one step: installing from a refreshed
/// database without upgrading is a partial upgrade, which Arch does not support.
pub fn prepare_package_manager_command(distro: GuestDistro) -> String {
    match distro {
        GuestDistro::Debian13 => prepare_apt_command(),
        GuestDistro::ArchArm => "pacman -Syu --noconfirm".to_owned(),
        // Omarchy installs apps through its own menu and `omarchy update`.
        GuestDistro::Omarchy => "true".to_owned(),
    }
}

/// Guest shell that installs `app` for `distro`, or `None` when the app has no
/// native package path on `distro`.
pub fn install_command_for(app: OptionalApp, distro: GuestDistro) -> Option<String> {
    match distro {
        GuestDistro::Debian13 => Some(install_command(app)),
        // Omarchy's own menu (Super + Alt + Space > Install) owns general apps;
        // Steam uses Omarchy's signed ARM64 `steam` package alongside Portal's
        // ARM64 Proton/Box64 runtime layer.
        GuestDistro::Omarchy => match app {
            OptionalApp::Steam => {
                let packages = app.required_packages_for(distro);
                Some(format!(
                    "(ls /var/lib/pacman/sync/*.db >/dev/null 2>&1 || pacman -Sy --noconfirm) && \
                     pacman -S --noconfirm --needed {}",
                    packages.join(" ")
                ))
            }
            _ => None,
        },
        GuestDistro::ArchArm => match app {
            OptionalApp::Chatgpt => Some(chatgpt_arch_install_command()),
            OptionalApp::Claude => Some(claude_arch_install_command()),
            _ => {
                let packages = app.required_packages_for(distro);
                if packages.is_empty() {
                    return None;
                }
                Some(format!(
                    "pacman -S --noconfirm --needed {}",
                    packages.join(" ")
                ))
            }
        },
    }
}

/// Use the community maintainer's signed aarch64 repository so the package
/// can be installed and updated by pacman on a workspace without an AUR helper.
fn claude_arch_install_command() -> String {
    r#"(key=$(mktemp) || exit 1
        trap 'rm -f "$key"' EXIT
        curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' --tlsv1.2 \
            --output "$key" https://patrickjaja.github.io/claude-desktop-extra/gpg-key.asc || exit 1
        fingerprint=825A7D15D78BABE45646D5DF382409F597908867
        test "$(gpg --batch --with-colons --show-keys "$key" |
            awk -F: '$1 == "pub" { keys++ } $1 == "fpr" && primary == "" { primary = $10 }
                END { if (keys == 1) print primary }')" = "$fingerprint" || exit 1
        pacman-key --init &&
        pacman-key --add "$key" &&
        pacman-key --lsign-key "$fingerprint" || exit 1
        repo=claude-desktop-extra-aarch64
        if ! pacman-conf --repo-list | grep -Fxq "$repo"; then
            printf '\n[%s]\n%s\n%s\n' "$repo" \
                'SigLevel = Required DatabaseRequired TrustedOnly' \
                'Server = https://github.com/patrickjaja/claude-desktop-extra/releases/latest/download' \
                >>/etc/pacman.conf || exit 1
        fi
        pacman -Syu --noconfirm --needed "$repo/claude-desktop-extra")"#
        .to_owned()
}

/// OpenAI's documented Arch install: its `install-arch.sh`, which verifies
/// OpenAI's signing key and release signatures, adds OpenAI's signed pacman
/// repository and installs `chatgpt-bin` with a full system upgrade, so
/// later builds arrive with `pacman -Syu`. The script keeps pacman's
/// confirmation prompts; every one gets an empty answer, which takes
/// pacman's default, as pressing Enter would.
///
/// Portal itself once built an unsigned `chatgpt` package from OpenAI's
/// .deb. That package conflicts with `chatgpt-bin` (whose default answer is
/// to keep it), so it is removed first; a `chatgpt` anyone else packaged is
/// left for pacman to refuse.
pub fn chatgpt_arch_install_command() -> String {
    format!(
        r#"(curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' --tlsv1.2 \
            --output /tmp/portal-chatgpt-install-arch.sh.part \
            {CHATGPT_ARCH_INSTALLER_URL} &&
        mv -f /tmp/portal-chatgpt-install-arch.sh.part /tmp/portal-chatgpt-install-arch.sh &&
        {{ ! LC_ALL=C pacman -Qi chatgpt 2>/dev/null | grep -q '^Packager *: Portal Local Packager$' ||
            pacman -Rdd --noconfirm chatgpt ; }} &&
        yes '' | bash /tmp/portal-chatgpt-install-arch.sh ;
        portal_status=$? ; rm -f /tmp/portal-chatgpt-install-arch.sh /tmp/portal-chatgpt-install-arch.sh.part ;
        exit $portal_status)"#
    )
}

/// Guest shell that installs `app`'s Debian side. apt status goes to fd 3,
/// which the caller must have opened.
pub fn install_command(app: OptionalApp) -> String {
    match app {
        // OpenAI's documented install: `apt install ./chatgpt_arm64.deb`.
        // The package registers OpenAI's signed apt repository, which
        // delivers later builds with ordinary Debian updates.
        OptionalApp::Chatgpt => format!(
            r#"({APT_INSTALL} curl &&
            echo 'dlstatus:0:0:Downloading chatgpt_arm64.deb' >&3 &&
            curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' --tlsv1.2 \
                --output /tmp/portal-chatgpt_arm64.deb.part \
                {CHATGPT_DEB_URL} &&
            mv -f /tmp/portal-chatgpt_arm64.deb.part /tmp/portal-chatgpt_arm64.deb &&
            {APT_INSTALL} /tmp/portal-chatgpt_arm64.deb ;
            portal_status=$? ; rm -f /tmp/portal-chatgpt_arm64.deb /tmp/portal-chatgpt_arm64.deb.part ;
            exit $portal_status)"#
        ),
        // Anthropic's signed apt repository, as its Linux install guide
        // describes, so apt resolves the newest release now and delivers
        // later ones with ordinary package updates. The whole key file
        // becomes apt's keyring for this source, so it is accepted only if
        // it holds exactly one key and that key has Anthropic's published
        // fingerprint.
        OptionalApp::Claude => format!(
            r#"({APT_INSTALL} curl gnupg ca-certificates &&
            curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' --tlsv1.2 \
                --output /tmp/portal-claude-desktop-key.asc.part \
                https://downloads.claude.ai/claude-desktop/key.asc &&
            test "$(gpg --batch --with-colons --show-keys /tmp/portal-claude-desktop-key.asc.part |
                awk -F: '$1 == "pub" {{ keys++ }} $1 == "fpr" && primary == "" {{ primary = $10 }}
                    END {{ if (keys == 1) print primary }}')" = 31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE &&
            install -m 0644 /tmp/portal-claude-desktop-key.asc.part \
                /usr/share/keyrings/claude-desktop-archive-keyring.asc &&
            rm -f /tmp/portal-claude-desktop-key.asc.part &&
            printf '%s\n' 'deb [arch=amd64,arm64 signed-by=/usr/share/keyrings/claude-desktop-archive-keyring.asc] https://downloads.claude.ai/claude-desktop/apt/stable stable main' \
                >/etc/apt/sources.list.d/claude-desktop.list &&
            apt-get update &&
            {APT_INSTALL} claude-desktop)"#
        ),
        _ => format!("{APT_INSTALL} {}", app.required_packages().join(" ")),
    }
}

/// Guest shell that removes `app`'s own packages, then whatever apt pulled
/// in only for them. Shared helpers listed in `required_packages` (git,
/// fonts, Python modules) stay: another app or the user may rely on them.
/// Steam has no Debian side to remove; its files are Portal's.
pub fn remove_command(app: OptionalApp) -> Option<String> {
    let packages = match app {
        OptionalApp::Steam => return None,
        // Every installed LibreOffice/VLC part, not just the metapackage.
        OptionalApp::Libreoffice => {
            "$(dpkg-query -W -f '${db:Status-Status} ${Package}\\n' 'libreoffice*' 2>/dev/null | awk '$1 == \"installed\" { print $2 }')"
        }
        OptionalApp::Vlc => {
            "$(dpkg-query -W -f '${db:Status-Status} ${Package}\\n' 'vlc*' 'libvlc*' 2>/dev/null | awk '$1 == \"installed\" { print $2 }')"
        }
        _ => app.package_name()?,
    };
    let cleanup = match app {
        OptionalApp::Claude => {
            " && rm -f /etc/apt/sources.list.d/claude-desktop.list \
             /usr/share/keyrings/claude-desktop-archive-keyring.asc"
        }
        _ => "",
    };
    Some(format!(
        "{APT_PURGE} {packages} && apt-get autoremove --purge -y -o APT::Status-Fd=3{cleanup}"
    ))
}

/// Guest shell that removes `app` for `distro`, or `None` for Steam (whose
/// files are Portal's) or unsupported apps.
pub fn remove_command_for(app: OptionalApp, distro: GuestDistro) -> Option<String> {
    match distro {
        GuestDistro::Debian13 => remove_command(app),
        GuestDistro::Omarchy => None,
        GuestDistro::ArchArm => match app {
            OptionalApp::Steam => None,
            OptionalApp::Claude => Some(
                "pkg=claude-desktop-extra; pacman -Qq \"$pkg\" >/dev/null 2>&1 || pkg=claude-desktop; pacman -Rs --noconfirm \"$pkg\""
                    .to_owned(),
            ),
            OptionalApp::Vlc => Some(
                "pkgs=$(pacman -Qq vlc vlc-plugins-all 2>/dev/null); [ -z \"$pkgs\" ] || pacman -Rs --noconfirm $pkgs"
                    .to_owned(),
            ),
            _ => {
                let package = app.package_name_for(distro)?;
                Some(format!("pacman -Rs --noconfirm {package}"))
            }
        },
    }
}

/// Whether `app` counts as installed. Debian apps need their own package;
/// Steam needs Portal's marker.
pub fn is_installed(
    app: OptionalApp,
    dpkg_installed: &HashSet<String>,
    steam_marker: bool,
) -> bool {
    is_installed_for(app, GuestDistro::Debian13, dpkg_installed, steam_marker)
}

/// Whether `app` counts as installed on `distro`.
pub fn is_installed_for(
    app: OptionalApp,
    distro: GuestDistro,
    installed: &HashSet<String>,
    steam_marker: bool,
) -> bool {
    if app == OptionalApp::Steam {
        return match distro {
            // Omarchy installs its own `steam` package (either via Portal or
            // `omarchy install gaming steam`), so pacman's record stays in sync
            // with both install and removal paths.
            GuestDistro::Omarchy => installed.contains("steam"),
            _ => steam_marker,
        };
    }
    if (app, distro) == (OptionalApp::Claude, GuestDistro::ArchArm)
        && installed.contains("claude-desktop")
    {
        return true;
    }
    app.package_name_for(distro)
        .is_some_and(|package| installed.contains(package))
}

/// Read `/var/lib/pacman/local/*/desc` into the set of installed Arch packages.
pub fn installed_pacman_packages(local_db_dir: &Path) -> HashSet<String> {
    let mut installed = HashSet::new();
    let Ok(entries) = fs::read_dir(local_db_dir) else {
        return installed;
    };
    for entry in entries.flatten() {
        let desc_path = entry.path().join("desc");
        let Ok(content) = fs::read_to_string(&desc_path) else {
            continue;
        };
        if let Some(name) = parse_pacman_desc_name(&content) {
            installed.insert(name.to_owned());
        }
    }
    installed
}

fn parse_pacman_desc_name(desc: &str) -> Option<&str> {
    let mut lines = desc.lines();
    while let Some(line) = lines.next() {
        if line.trim() == "%NAME%" {
            return lines
                .next()
                .map(str::trim)
                .filter(|value| !value.is_empty());
        }
    }
    None
}

/// Parse `/var/lib/dpkg/status` into the set of installed packages.
pub fn installed_packages(dpkg_status: &str) -> HashSet<String> {
    let mut installed = HashSet::new();
    for stanza in dpkg_status.split("\n\n") {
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
    installed
}

/// Progress line printed by `portal-steam-bootstrap.py`: `PROGRESS done total`.
pub fn parse_bootstrap_progress(line: &str) -> Option<(u64, u64)> {
    let mut fields = line.strip_prefix("PROGRESS ")?.split_whitespace();
    let done = fields.next()?.parse().ok()?;
    let total: u64 = fields.next()?.parse().ok()?;
    (total > 0 && done <= total).then_some((done, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: DeviceCapabilities = DeviceCapabilities {
        anland: true,
        kgsl: true,
        page_size: 4096,
    };

    #[test]
    fn steam_needs_the_gpu_path_and_4k_pages() {
        assert_eq!(unavailable_reason(OptionalApp::Steam, GOOD), None);
        assert_eq!(
            unavailable_reason(
                OptionalApp::Steam,
                DeviceCapabilities {
                    kgsl: false,
                    ..GOOD
                }
            ),
            Some("Needs an Adreno GPU")
        );
        assert_eq!(
            unavailable_reason(
                OptionalApp::Steam,
                DeviceCapabilities {
                    page_size: 16384,
                    ..GOOD
                }
            ),
            Some("Needs a 4 KB page kernel")
        );
        assert_eq!(
            unavailable_reason(
                OptionalApp::Steam,
                DeviceCapabilities {
                    anland: false,
                    ..GOOD
                }
            ),
            Some("Needs GPU graphics mode")
        );
        let nothing = DeviceCapabilities {
            anland: false,
            kgsl: false,
            page_size: 16384,
        };
        for app in OptionalApp::ALL {
            if app != OptionalApp::Steam {
                assert_eq!(unavailable_reason(app, nothing), None);
            }
        }
    }

    #[test]
    fn interrupted_dpkg_work_is_finished_before_apt_runs() {
        let awk = FINISH_INTERRUPTED_DPKG.find("update-alternatives").unwrap();
        let configure = FINISH_INTERRUPTED_DPKG
            .find("dpkg --force-confdef --force-confold --configure -a")
            .unwrap();
        assert!(awk < configure);
        let prepare = prepare_apt_command();
        assert!(prepare.starts_with(FINISH_INTERRUPTED_DPKG), "{prepare}");
        assert!(prepare.find("apt-get -q update").unwrap() > FINISH_INTERRUPTED_DPKG.len());
    }

    #[test]
    fn unfinished_packages_are_told_from_settled_ones() {
        let settled = "Package: a\nStatus: install ok installed\n\nPackage: b\nStatus: deinstall ok config-files\n\nPackage: c\nStatus: hold ok installed\n";
        assert!(!has_unfinished_packages(settled));
        for state in [
            "unpacked",
            "half-configured",
            "half-installed",
            "triggers-pending",
        ] {
            let status = format!("{settled}\nPackage: d\nStatus: install ok {state}\n");
            assert!(has_unfinished_packages(&status), "{state}");
        }
    }

    #[test]
    fn install_commands_use_only_allowlisted_packages_and_report_progress() {
        for app in OptionalApp::ALL {
            let command = install_command(app);
            assert!(command.contains("APT::Status-Fd=3"), "{command}");
            for package in app.required_packages() {
                assert!(command.contains(package), "{app:?} misses {package}");
            }
        }
        assert_eq!(
            install_command(OptionalApp::Vlc),
            "apt-get install -y -o APT::Status-Fd=3 vlc"
        );
        // Installs never add packages of Portal's choosing to an app.
        for app in [
            OptionalApp::Chatgpt,
            OptionalApp::Claude,
            OptionalApp::Gimp,
            OptionalApp::Inkscape,
            OptionalApp::Krita,
        ] {
            for extra in [
                "ripgrep",
                "python3-venv",
                "ghostscript",
                "python3-lxml",
                "python3-pyqt5",
            ] {
                assert!(
                    !install_command(app).contains(extra),
                    "{app:?} adds {extra}"
                );
            }
        }
        // OpenAI's documented Debian install is apt on its downloaded .deb.
        let chatgpt = install_command(OptionalApp::Chatgpt);
        assert!(chatgpt.contains(CHATGPT_DEB_URL));
        assert!(chatgpt.contains("APT::Status-Fd=3 /tmp/portal-chatgpt_arm64.deb ;"));
        assert!(!chatgpt.contains("stamp"));
        assert!(
            install_command(OptionalApp::Steam).contains("libnm0 libgtk2.0-0t64 lsof lsb-release")
        );
        assert!(install_command(OptionalApp::Claude)
            .contains("31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE"));
    }

    #[test]
    fn removal_keeps_shared_helpers_and_never_touches_steam_games() {
        assert_eq!(remove_command(OptionalApp::Steam), None);
        let chatgpt = remove_command(OptionalApp::Chatgpt).unwrap();
        assert!(chatgpt.starts_with("apt-get purge -y -o APT::Status-Fd=3 chatgpt && "));
        assert!(!chatgpt.contains("git"));
        assert!(remove_command(OptionalApp::Claude)
            .unwrap()
            .contains("claude-desktop.list"));
        assert!(remove_command(OptionalApp::Libreoffice)
            .unwrap()
            .contains("'libreoffice*'"));
        for app in OptionalApp::ALL {
            if let Some(command) = remove_command(app) {
                assert!(command.contains("autoremove --purge"));
                assert!(!command.contains("rm -rf"));
            }
        }
    }

    #[test]
    fn installed_state_comes_from_dpkg_or_the_steam_marker() {
        let status = "Package: vlc\nStatus: install ok installed\n\n\
                      Package: gimp\nStatus: deinstall ok config-files\n";
        let installed = installed_packages(status);
        assert!(is_installed(OptionalApp::Vlc, &installed, false));
        assert!(!is_installed(OptionalApp::Gimp, &installed, false));
        assert!(!is_installed(OptionalApp::Steam, &installed, false));
        assert!(is_installed(OptionalApp::Steam, &installed, true));
    }

    #[test]
    fn bootstrap_progress_lines_parse() {
        assert_eq!(parse_bootstrap_progress("PROGRESS 5 10"), Some((5, 10)));
        assert_eq!(parse_bootstrap_progress("PROGRESS 11 10"), None);
        assert_eq!(parse_bootstrap_progress("PROGRESS 1 0"), None);
        assert_eq!(parse_bootstrap_progress("DONE 1"), None);
    }

    #[test]
    fn arch_optional_apps_install_from_their_developers_or_arch() {
        for app in OptionalApp::ALL {
            let command = install_command_for(app, GuestDistro::ArchArm);
            assert_eq!(
                unavailable_reason_for(app, GOOD, GuestDistro::ArchArm).is_some(),
                command.is_none(),
                "{app:?}"
            );
        }
        let claude = install_command_for(OptionalApp::Claude, GuestDistro::ArchArm).unwrap();
        assert!(claude.contains("claude-desktop-extra-aarch64"));
        assert!(claude.contains("SigLevel = Required DatabaseRequired TrustedOnly"));
        assert!(claude.contains("pacman -Syu --noconfirm --needed"));
        assert_eq!(
            install_command_for(OptionalApp::Vlc, GuestDistro::ArchArm).as_deref(),
            Some("pacman -S --noconfirm --needed vlc vlc-plugins-all")
        );
        assert_eq!(
            install_command_for(OptionalApp::Krita, GuestDistro::ArchArm).as_deref(),
            Some("pacman -S --noconfirm --needed krita")
        );
        let arch_steam = install_command_for(OptionalApp::Steam, GuestDistro::ArchArm).unwrap();
        assert!(arch_steam.contains("gtk2 openal"));
        assert!(arch_steam.contains("libibus"));
        assert!(arch_steam.contains("bubblewrap"));
        let omarchy_steam = install_command_for(OptionalApp::Steam, GuestDistro::Omarchy).unwrap();
        assert!(omarchy_steam
            .contains("pacman -S --noconfirm --needed steam zenity bubblewrap lsb-release"));
        assert_eq!(
            unavailable_reason_for(OptionalApp::Steam, GOOD, GuestDistro::Omarchy),
            None
        );
        assert_eq!(
            unavailable_reason_for(OptionalApp::Vlc, GOOD, GuestDistro::Omarchy),
            Some("Install from Omarchy menu")
        );
        assert_eq!(
            install_command_for(OptionalApp::Vlc, GuestDistro::Omarchy),
            None
        );
        assert_eq!(
            remove_command_for(OptionalApp::Steam, GuestDistro::Omarchy),
            None
        );
        assert!(!is_installed_for(
            OptionalApp::Steam,
            GuestDistro::Omarchy,
            &HashSet::new(),
            true
        ));
        assert!(is_installed_for(
            OptionalApp::Steam,
            GuestDistro::Omarchy,
            &HashSet::from(["steam".to_owned()]),
            false
        ));
        // OpenAI's own installer, answering every prompt with its default,
        // after Portal's old self-built package is removed.
        let chatgpt = install_command_for(OptionalApp::Chatgpt, GuestDistro::ArchArm).unwrap();
        assert!(chatgpt.contains(CHATGPT_ARCH_INSTALLER_URL));
        assert!(chatgpt.contains("yes '' | bash /tmp/portal-chatgpt-install-arch.sh"));
        let removal = chatgpt.find("pacman -Rdd --noconfirm chatgpt").unwrap();
        assert!(chatgpt.find("Portal Local Packager").unwrap() < removal);
        assert!(removal < chatgpt.find("yes ''").unwrap());
        assert!(!chatgpt.contains("portal-arch-deb-install"));
        assert_eq!(
            remove_command_for(OptionalApp::Libreoffice, GuestDistro::ArchArm).as_deref(),
            Some("pacman -Rs --noconfirm libreoffice-fresh")
        );
        assert_eq!(
            remove_command_for(OptionalApp::Chatgpt, GuestDistro::ArchArm).as_deref(),
            Some("pacman -Rs --noconfirm chatgpt-bin")
        );
        let remove_claude = remove_command_for(OptionalApp::Claude, GuestDistro::ArchArm).unwrap();
        assert!(remove_claude.contains("pkg=claude-desktop-extra"));
        assert!(remove_claude.contains("|| pkg=claude-desktop"));
        assert_eq!(
            remove_command_for(OptionalApp::Steam, GuestDistro::ArchArm),
            None
        );

        let dir = tempfile::tempdir().unwrap();
        let pkg_dir = dir.path().join("libreoffice-fresh-25.2.1-1");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(
            pkg_dir.join("desc"),
            "%NAME%\nlibreoffice-fresh\n\n%VERSION%\n25.2.1-1\n",
        )
        .unwrap();
        let claude_dir = dir.path().join("claude-desktop-1.2.3-1");
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join("desc"),
            "%NAME%\nclaude-desktop\n\n%VERSION%\n1.2.3-1\n",
        )
        .unwrap();
        let installed = installed_pacman_packages(dir.path());
        assert!(is_installed_for(
            OptionalApp::Libreoffice,
            GuestDistro::ArchArm,
            &installed,
            true
        ));
        assert!(is_installed_for(
            OptionalApp::Claude,
            GuestDistro::ArchArm,
            &installed,
            true
        ));
        assert!(!is_installed_for(
            OptionalApp::Chatgpt,
            GuestDistro::ArchArm,
            &installed,
            true
        ));
        let chatgpt_dir = dir.path().join("chatgpt-bin-26.1209.41427-1");
        fs::create_dir_all(&chatgpt_dir).unwrap();
        fs::write(
            chatgpt_dir.join("desc"),
            "%NAME%\nchatgpt-bin\n\n%VERSION%\n26.1209.41427-1\n",
        )
        .unwrap();
        assert!(is_installed_for(
            OptionalApp::Chatgpt,
            GuestDistro::ArchArm,
            &installed_pacman_packages(dir.path()),
            true
        ));
        assert!(is_installed_for(
            OptionalApp::Steam,
            GuestDistro::ArchArm,
            &installed,
            true
        ));
    }
}
