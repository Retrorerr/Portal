//! Guest Linux distribution abstractions for multi-distro workspaces.
//!
//! Portal defaults to Debian 13 (`GuestDistro::Debian13`) for every existing
//! install and standard workspace. Users can also create experimental Arch
//! Linux ARM (`GuestDistro::ArchArm`) workspaces that run `KWin` or Hyprland with
//! Portal's Anland GPU backend, Mesa KGSL/Turnip/VA-API, and `XWayland` KGSL
//! supplied as native pacman packages from the `[portal]` repository, and
//! Omarchy (`GuestDistro::Omarchy`) workspaces: the upstream Omarchy ARM
//! distribution in its own root, with Hyprland driving Anland directly and
//! Omarchy's own repositories, channels, updates and migrations.

use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

/// Linux distribution installed inside a workspace's `runtime-B` rootfs.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuestDistro {
    #[default]
    #[serde(rename = "debian-13", alias = "debian13")]
    Debian13,
    ArchArm,
    Omarchy,
}

impl GuestDistro {
    /// Stable identifier serialized in the workspace registry and JNI bridge.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Debian13 => "debian-13",
            Self::ArchArm => "arch-arm",
            Self::Omarchy => "omarchy",
        }
    }

    /// Parse a distro identifier from JNI or configuration.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "debian-13" | "debian" => Some(Self::Debian13),
            "arch-arm" | "arch" => Some(Self::ArchArm),
            "omarchy" => Some(Self::Omarchy),
            _ => None,
        }
    }

    /// Human-readable distribution name for installer copy and diagnostics.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Debian13 => "Debian 13",
            Self::ArchArm => "Arch Linux",
            Self::Omarchy => "Omarchy",
        }
    }

    /// Compact label matching existing provisioning messages and workspace chips.
    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Debian13 => "Debian",
            Self::ArchArm => "Arch",
            Self::Omarchy => "Omarchy",
        }
    }

    /// Whether this distribution is currently marked experimental in the UI.
    pub const fn is_experimental(self) -> bool {
        matches!(self, Self::ArchArm | Self::Omarchy)
    }

    /// Guest multiarch/system library directory relative to the rootfs root.
    pub const fn lib_dir(self) -> &'static str {
        match self {
            Self::Debian13 => "usr/lib/aarch64-linux-gnu",
            Self::ArchArm | Self::Omarchy => "usr/lib",
        }
    }

    /// Whether this distro binds Portal's Debian-ABI `mesa-kgsl-layer` over
    /// `/usr/lib/aarch64-linux-gnu`. Arch ships its own ABI-matched Mesa KGSL
    /// and Turnip directly from the `[portal]` pacman repo.
    pub const fn uses_host_mesa_layer(self) -> bool {
        matches!(self, Self::Debian13)
    }

    /// Whether this distro binds Portal's Debian-ABI `va-layer` binary. Arch
    /// compiles `termuxva_drv_video.so` inside its own `[portal]` Mesa package
    /// and still talks to Portal's Android `MediaCodec` daemon over `/tmp/termux-va`.
    pub const fn uses_host_va_layer(self) -> bool {
        matches!(self, Self::Debian13)
    }

    /// Whether this distro stages APK-embedded Debian ELF overlays (`KWin` 6.3.6,
    /// `XWayland` 24.1.6, KF6/Qt6 6.8.2 overlays, GLEW, libcanberra, `PipeWire`
    /// V4L2/GStreamer ABI modules). Arch delivers native builds in its rootfs
    /// and `[portal]` pacman repo.
    pub const fn uses_apk_binary_overlays(self) -> bool {
        matches!(self, Self::Debian13)
    }

    /// Whether Portal's apt/dpkg update checker and package manager flows apply.
    pub const fn supports_apt_updates(self) -> bool {
        matches!(self, Self::Debian13)
    }

    /// Whether Portal checks and runs full `pacman -Syu` upgrades. Omarchy
    /// updates itself (`omarchy update`: packages, migrations, channels), so
    /// Portal never runs pacman against it.
    pub const fn supports_pacman_updates(self) -> bool {
        matches!(self, Self::ArchArm)
    }

    /// Whether pacman manages the guest's packages.
    pub const fn uses_pacman(self) -> bool {
        matches!(self, Self::ArchArm | Self::Omarchy)
    }

    /// Whether this distribution's `KWin` composites with `QPainter`, which
    /// Portal's fallback renderer (Smithay, for GPUs without KGSL) needs.
    /// Debian runs Portal's `KWin` 6.3 overlay; `KWin` 6.8 in Arch composites
    /// with OpenGL only, so an Arch desktop needs Anland. Hyprland renders
    /// only through Anland's GPU buffers.
    pub const fn has_qpainter_compositor(self) -> bool {
        matches!(self, Self::Debian13)
    }

    /// Why this device can't run the distribution's desktop, if it can't.
    /// `kgsl` is whether the device has the Adreno KGSL GPU Anland drives.
    pub const fn unavailable_reason(self, kgsl: bool) -> Option<&'static str> {
        if kgsl || self.has_qpainter_compositor() {
            None
        } else if matches!(self, Self::Omarchy) {
            Some("Omarchy needs a Snapdragon (Adreno) GPU, which this device doesn't have.")
        } else {
            Some("Arch Linux needs a Snapdragon (Adreno) GPU, which this device doesn't have.")
        }
    }

    /// Validate that `root` has the expected OS identity and core executables
    /// for this distribution. The other distribution's package manager may be
    /// present: both are ordinary packages there (Arch `dpkg`, Debian
    /// `pacman-package-manager`), and installing one must not unboot a desktop.
    pub fn validate_layout(self, root: &Path) -> anyhow::Result<()> {
        match self {
            Self::Debian13 => validate_debian_layout(root),
            Self::ArchArm => validate_arch_layout(root),
            Self::Omarchy => validate_omarchy_layout(root),
        }
    }
}

fn validate_debian_layout(root: &Path) -> anyhow::Result<()> {
    let os = fs::read_to_string(root.join("usr/lib/os-release"))?;
    anyhow::ensure!(
        os.lines().any(|l| l == "ID=debian")
            && os
                .lines()
                .any(|l| l == "VERSION_ID=\"13\"" || l == "VERSION_ID=13"),
        "Expected Debian 13"
    );
    for path in [
        "usr/bin/dpkg",
        "usr/bin/apt",
        "usr/bin/bash",
        "usr/bin/kwin_wayland",
        "usr/bin/plasmashell",
        "usr/bin/python3",
        "var/lib/dpkg/status",
    ] {
        anyhow::ensure!(root.join(path).is_file(), "Runtime missing {path}");
    }
    Ok(())
}

/// `/etc/os-release` first, as os-release(5) says: Omarchy's
/// `omarchy-settings` replaces it with its own file and leaves Arch Linux
/// ARM's `/usr/lib/os-release` in place. Arch and Debian link the two.
fn read_os_release(root: &Path) -> std::io::Result<String> {
    fs::read_to_string(root.join("etc/os-release"))
        .or_else(|_| fs::read_to_string(root.join("usr/lib/os-release")))
}

/// The os-release, not which package managers exist, tells the distributions
/// apart: Arch packages `dpkg` and Debian packages `pacman`.
fn is_arch_os_release(os: &str) -> bool {
    os.lines().any(|l| {
        matches!(
            l,
            "ID=archarm" | "ID=arch" | "ID=\"archarm\"" | "ID=\"arch\""
        )
    })
}

/// Whether `root`'s os-release names Omarchy (`ID=omarchy`, `ID_LIKE=arch`).
pub fn os_release_is_omarchy(root: &Path) -> bool {
    read_os_release(root).is_ok_and(|os| is_omarchy_os_release(&os))
}

/// Whether `root` is Arch Linux ARM or a distribution built on it (Omarchy):
/// pacman, Arch package names and Arch paths apply.
pub fn os_release_is_arch_family(root: &Path) -> bool {
    read_os_release(root).is_ok_and(|os| is_arch_os_release(&os) || is_omarchy_os_release(&os))
}

fn is_omarchy_os_release(os: &str) -> bool {
    os.lines()
        .any(|l| matches!(l, "ID=omarchy" | "ID=\"omarchy\""))
}

/// Omarchy's `omarchy-settings` package owns `/etc/os-release`. The desktop
/// is upstream Hyprland plus the Omarchy shell (Quickshell); there is no
/// Plasma or `KWin`.
fn validate_omarchy_layout(root: &Path) -> anyhow::Result<()> {
    let os = read_os_release(root)?;
    anyhow::ensure!(is_omarchy_os_release(&os), "Expected Omarchy");
    for path in [
        "usr/bin/pacman",
        "usr/bin/bash",
        "usr/bin/Hyprland",
        "usr/bin/start-hyprland",
        "usr/bin/quickshell",
        "usr/bin/python3",
        "usr/share/omarchy/version",
        "etc/pacman.conf",
    ] {
        anyhow::ensure!(root.join(path).is_file(), "Runtime missing {path}");
    }
    anyhow::ensure!(
        root.join("var/lib/pacman/local").is_dir(),
        "Runtime missing var/lib/pacman/local"
    );
    Ok(())
}

pub fn arch_has_plasma(root: &Path) -> bool {
    root.join("usr/bin/kwin_wayland").is_file() && root.join("usr/bin/plasmashell").is_file()
}

pub fn arch_has_hyprland(root: &Path) -> bool {
    root.join("usr/bin/Hyprland").is_file() && root.join("usr/bin/start-hyprland").is_file()
}

pub fn arch_has_console(root: &Path) -> bool {
    root.join("usr/bin/foot").is_file()
}

pub fn arch_is_base(root: &Path) -> bool {
    root.join("usr/share/portal/arch-base").is_file()
}

pub fn arch_console_selected(root: &Path) -> bool {
    fs::read_to_string(root.join("var/lib/localdesktop/desktop-shell"))
        .is_ok_and(|s| s.trim() == "console")
}

/// Whether the workspace starts GNOME instead of Plasma. Without its shell
/// (removed since) the launcher starts Plasma, so this says no as well.
pub fn gnome_selected(root: &Path) -> bool {
    root.join("usr/bin/gnome-shell").is_file()
        && fs::read_to_string(root.join("var/lib/localdesktop/desktop-shell"))
            .is_ok_and(|s| s.trim() == "gnome")
}

fn validate_arch_layout(root: &Path) -> anyhow::Result<()> {
    let os = read_os_release(root)?;
    anyhow::ensure!(is_arch_os_release(&os), "Expected Arch Linux ARM");
    // Omarchy retains Arch's vendor os-release. A partially extracted image
    // with its own /etc/os-release still missing isn't an Arch workspace.
    anyhow::ensure!(
        !root.join("usr/share/omarchy/version").is_file(),
        "Unexpected Omarchy runtime"
    );
    anyhow::ensure!(
        arch_has_plasma(root)
            || arch_has_hyprland(root)
            || (arch_is_base(root) && arch_has_console(root)),
        "Arch requires the base console or a complete desktop session"
    );
    for path in [
        "usr/bin/pacman",
        "usr/bin/bash",
        "usr/bin/python3",
        "etc/pacman.conf",
    ] {
        anyhow::ensure!(root.join(path).is_file(), "Runtime missing {path}");
    }
    anyhow::ensure!(
        root.join("var/lib/pacman/local").is_dir(),
        "Runtime missing var/lib/pacman/local"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[derive(Deserialize)]
    struct CompatRecord {
        #[serde(default)]
        distro: GuestDistro,
    }

    /// The one distribution whose layout check `root` passes.
    fn detect(root: &Path) -> Option<GuestDistro> {
        let mut passing = [
            GuestDistro::Debian13,
            GuestDistro::ArchArm,
            GuestDistro::Omarchy,
        ]
        .into_iter()
        .filter(|distro| distro.validate_layout(root).is_ok());
        let found = passing.next();
        assert_eq!(passing.next(), None);
        found
    }

    #[test]
    fn gnome_is_selected_only_while_it_is_installed() {
        let root = tempdir().unwrap();
        let root = root.path();
        fs::create_dir_all(root.join("usr/bin")).unwrap();
        fs::create_dir_all(root.join("var/lib/localdesktop")).unwrap();
        let choice = root.join("var/lib/localdesktop/desktop-shell");
        fs::write(&choice, "gnome\n").unwrap();
        assert!(!gnome_selected(root));
        fs::write(root.join("usr/bin/gnome-shell"), "").unwrap();
        assert!(gnome_selected(root));
        fs::write(&choice, "plasma\n").unwrap();
        assert!(!gnome_selected(root));
    }

    #[test]
    fn defaults_to_debian_and_round_trips_ids() {
        assert_eq!(GuestDistro::default(), GuestDistro::Debian13);
        let legacy: CompatRecord = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.distro, GuestDistro::Debian13);

        for distro in [GuestDistro::Debian13, GuestDistro::ArchArm] {
            assert_eq!(GuestDistro::from_id(distro.id()), Some(distro));
            let json = serde_json::to_string(&distro).unwrap();
            assert_eq!(json, format!("\"{}\"", distro.id()));
            let parsed: GuestDistro = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, distro);
        }
        let legacy_debian13: GuestDistro = serde_json::from_str("\"debian13\"").unwrap();
        assert_eq!(legacy_debian13, GuestDistro::Debian13);
        assert_eq!(GuestDistro::from_id("arch"), Some(GuestDistro::ArchArm));
        assert_eq!(GuestDistro::from_id("debian"), Some(GuestDistro::Debian13));
        assert_eq!(GuestDistro::from_id("unknown"), None);
        assert_eq!(GuestDistro::from_id("omarchy"), Some(GuestDistro::Omarchy));
        let json = serde_json::to_string(&GuestDistro::Omarchy).unwrap();
        assert_eq!(json, "\"omarchy\"");
    }

    #[test]
    fn omarchy_is_told_apart_by_its_etc_os_release() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for path in [
            "usr/lib",
            "usr/bin",
            "etc",
            "var/lib/pacman/local",
            "usr/share/omarchy",
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
        }
        // Upstream Omarchy keeps Arch Linux ARM's /usr/lib/os-release.
        fs::write(
            root.join("usr/lib/os-release"),
            "NAME=\"Arch Linux ARM\"\nID=archarm\nID_LIKE=arch\n",
        )
        .unwrap();
        for bin in [
            "pacman",
            "bash",
            "Hyprland",
            "start-hyprland",
            "quickshell",
            "python3",
        ] {
            fs::write(root.join("usr/bin").join(bin), b"").unwrap();
        }
        fs::write(root.join("usr/share/omarchy/version"), "4.6.1\n").unwrap();
        fs::write(root.join("etc/pacman.conf"), "[omarchy]\n").unwrap();
        assert!(GuestDistro::Omarchy.validate_layout(root).is_err());
        assert_eq!(detect(root), None);

        fs::write(
            root.join("etc/os-release"),
            "NAME=\"Omarchy\"\nID=omarchy\nID_LIKE=arch\nVERSION_ID=4.6.1\n",
        )
        .unwrap();
        assert!(GuestDistro::Omarchy.validate_layout(root).is_ok());
        assert!(GuestDistro::ArchArm.validate_layout(root).is_err());
        assert_eq!(detect(root), Some(GuestDistro::Omarchy));
        assert!(os_release_is_omarchy(root));
        assert!(os_release_is_arch_family(root));
    }

    #[test]
    fn omarchy_uses_pacman_but_updates_itself() {
        let omarchy = GuestDistro::Omarchy;
        assert!(omarchy.is_experimental());
        assert!(omarchy.uses_pacman());
        assert!(!omarchy.supports_pacman_updates());
        assert!(!omarchy.supports_apt_updates());
        assert!(!omarchy.uses_host_mesa_layer());
        assert!(!omarchy.uses_apk_binary_overlays());
        assert!(!omarchy.has_qpainter_compositor());
        assert_eq!(omarchy.lib_dir(), "usr/lib");
        assert_eq!(omarchy.unavailable_reason(true), None);
        assert!(omarchy
            .unavailable_reason(false)
            .is_some_and(|reason| reason.contains("Omarchy")));
    }

    #[test]
    fn validates_arch_and_debian_layouts_without_confusion() {
        let arch_dir = tempdir().unwrap();
        let arch = arch_dir.path();
        fs::create_dir_all(arch.join("usr/lib")).unwrap();
        fs::create_dir_all(arch.join("usr/bin")).unwrap();
        fs::create_dir_all(arch.join("etc")).unwrap();
        fs::create_dir_all(arch.join("var/lib/pacman/local")).unwrap();
        fs::write(
            arch.join("usr/lib/os-release"),
            "NAME=\"Arch Linux ARM\"\nID=archarm\nID_LIKE=arch\n",
        )
        .unwrap();
        for bin in ["pacman", "bash", "kwin_wayland", "plasmashell", "python3"] {
            fs::write(arch.join("usr/bin").join(bin), b"").unwrap();
        }
        fs::write(arch.join("etc/pacman.conf"), "[portal]\n").unwrap();

        assert!(GuestDistro::ArchArm.validate_layout(arch).is_ok());
        assert!(GuestDistro::Debian13.validate_layout(arch).is_err());
        assert_eq!(detect(arch), Some(GuestDistro::ArchArm));

        // Arch packages dpkg; installing it keeps the workspace bootable
        // and still Arch, because os-release names the distribution.
        fs::write(arch.join("usr/bin/dpkg"), b"").unwrap();
        assert!(GuestDistro::ArchArm.validate_layout(arch).is_ok());
        assert_eq!(detect(arch), Some(GuestDistro::ArchArm));

        // Hyprland-only installs must survive reclassification and updates.
        fs::remove_file(arch.join("usr/bin/kwin_wayland")).unwrap();
        fs::remove_file(arch.join("usr/bin/plasmashell")).unwrap();
        assert!(GuestDistro::ArchArm.validate_layout(arch).is_err());
        fs::write(arch.join("usr/bin/Hyprland"), b"").unwrap();
        assert!(GuestDistro::ArchArm.validate_layout(arch).is_err());
        fs::write(arch.join("usr/bin/start-hyprland"), b"").unwrap();
        assert_eq!(detect(arch), Some(GuestDistro::ArchArm));

        // The base marker alone never makes an incomplete image bootable.
        fs::remove_file(arch.join("usr/bin/Hyprland")).unwrap();
        fs::create_dir_all(arch.join("usr/share/portal")).unwrap();
        fs::write(arch.join("usr/share/portal/arch-base"), b"1").unwrap();
        assert!(detect(arch).is_none());
        fs::write(arch.join("usr/bin/foot"), b"").unwrap();
        assert_eq!(detect(arch), Some(GuestDistro::ArchArm));

        // Likewise Debian's pacman-package-manager on a Debian runtime.
        let debian_dir = tempdir().unwrap();
        let debian = debian_dir.path();
        fs::create_dir_all(debian.join("usr/lib")).unwrap();
        fs::create_dir_all(debian.join("usr/bin")).unwrap();
        fs::create_dir_all(debian.join("var/lib/dpkg")).unwrap();
        fs::write(
            debian.join("usr/lib/os-release"),
            "ID=debian\nVERSION_ID=\"13\"\n",
        )
        .unwrap();
        for bin in [
            "dpkg",
            "apt",
            "bash",
            "kwin_wayland",
            "plasmashell",
            "python3",
            "pacman",
        ] {
            fs::write(debian.join("usr/bin").join(bin), b"").unwrap();
        }
        fs::write(debian.join("var/lib/dpkg/status"), b"").unwrap();
        assert!(GuestDistro::Debian13.validate_layout(debian).is_ok());
        assert!(GuestDistro::ArchArm.validate_layout(debian).is_err());
        assert!(!os_release_is_arch_family(debian));
        assert!(os_release_is_arch_family(arch));
        assert_eq!(detect(debian), Some(GuestDistro::Debian13));
    }

    #[test]
    fn capability_flags_separate_debian_overlays_from_arch_native_packages() {
        assert!(!GuestDistro::Debian13.is_experimental());
        assert!(GuestDistro::Debian13.uses_host_mesa_layer());
        assert!(GuestDistro::Debian13.uses_host_va_layer());
        assert!(GuestDistro::Debian13.uses_apk_binary_overlays());
        assert!(GuestDistro::Debian13.supports_apt_updates());
        assert_eq!(GuestDistro::Debian13.lib_dir(), "usr/lib/aarch64-linux-gnu");

        assert!(GuestDistro::ArchArm.is_experimental());
        assert!(!GuestDistro::ArchArm.uses_host_mesa_layer());
        assert!(!GuestDistro::ArchArm.uses_host_va_layer());
        assert!(!GuestDistro::ArchArm.uses_apk_binary_overlays());
        assert!(!GuestDistro::ArchArm.supports_apt_updates());
        assert!(GuestDistro::ArchArm.supports_pacman_updates());
        assert!(!GuestDistro::Debian13.supports_pacman_updates());
        assert_eq!(GuestDistro::ArchArm.lib_dir(), "usr/lib");
    }

    #[test]
    fn arch_needs_the_gpu_renderer() {
        assert!(GuestDistro::Debian13.has_qpainter_compositor());
        assert!(!GuestDistro::ArchArm.has_qpainter_compositor());
        assert_eq!(GuestDistro::Debian13.unavailable_reason(false), None);
        assert_eq!(GuestDistro::Debian13.unavailable_reason(true), None);
        assert_eq!(GuestDistro::ArchArm.unavailable_reason(true), None);
        assert!(GuestDistro::ArchArm
            .unavailable_reason(false)
            .is_some_and(|reason| reason.contains("Adreno")));
    }
}
