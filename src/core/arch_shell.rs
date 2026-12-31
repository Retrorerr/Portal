//! The desktops Portal offers on Arch Linux: what each is called, which
//! packages it needs, how to tell it is installed, and how far its install is.
//! `SetupModels.kt` lists the same desktops and apps.

use std::{
    fs,
    path::{Path, PathBuf},
};

fn user_home(fs_root: &Path) -> PathBuf {
    fs_root.join(super::desktop_account::active_desktop_home_rel(fs_root))
}

/// Optional alternate desktop shell installed during Arch first-run setup or
/// switched on the fly from the veil.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchDesktopShell {
    Plasma,
    Caelestia,
    Noctalia,
    NextKde,
    Console,
    CaelestiaHypr,
    Vanilla,
    Dms,
    IllogicalImpulse,
    Ambxst,
    NoctaliaHypr,
}

impl ArchDesktopShell {
    pub const ALL: [Self; 11] = [
        Self::Plasma,
        Self::Caelestia,
        Self::Noctalia,
        Self::NextKde,
        Self::Console,
        Self::CaelestiaHypr,
        Self::Vanilla,
        Self::Dms,
        Self::IllogicalImpulse,
        Self::Ambxst,
        Self::NoctaliaHypr,
    ];

    pub fn setup_marker(self) -> Option<&'static str> {
        use super::workspaces::{
            ARCH_AMBXST_SETUP_FILE, ARCH_CAELESTIA_HYPR_SETUP_FILE, ARCH_CAELESTIA_SETUP_FILE,
            ARCH_CONSOLE_SETUP_FILE, ARCH_DMS_SETUP_FILE, ARCH_ILLOGICAL_IMPULSE_SETUP_FILE,
            ARCH_NEXTKDE_SETUP_FILE, ARCH_NOCTALIA_HYPR_SETUP_FILE, ARCH_NOCTALIA_SETUP_FILE,
            ARCH_VANILLA_SETUP_FILE,
        };
        match self {
            Self::Plasma => None,
            Self::Caelestia => Some(ARCH_CAELESTIA_SETUP_FILE),
            Self::Noctalia => Some(ARCH_NOCTALIA_SETUP_FILE),
            Self::NextKde => Some(ARCH_NEXTKDE_SETUP_FILE),
            Self::Console => Some(ARCH_CONSOLE_SETUP_FILE),
            Self::CaelestiaHypr => Some(ARCH_CAELESTIA_HYPR_SETUP_FILE),
            Self::Vanilla => Some(ARCH_VANILLA_SETUP_FILE),
            Self::Dms => Some(ARCH_DMS_SETUP_FILE),
            Self::IllogicalImpulse => Some(ARCH_ILLOGICAL_IMPULSE_SETUP_FILE),
            Self::Ambxst => Some(ARCH_AMBXST_SETUP_FILE),
            Self::NoctaliaHypr => Some(ARCH_NOCTALIA_HYPR_SETUP_FILE),
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Plasma => "plasma",
            Self::Caelestia => "caelestia",
            Self::Noctalia => "noctalia",
            Self::NextKde => "nextkde",
            Self::Console => "console",
            Self::CaelestiaHypr => "caelestia-hypr",
            Self::Vanilla => "vanilla",
            Self::Dms => "dms",
            Self::IllogicalImpulse => "illogical-impulse",
            Self::Ambxst => "ambxst",
            Self::NoctaliaHypr => "noctalia-hypr",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let id = id.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|shell| shell.id() == id)
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Plasma => "KDE Plasma 6",
            Self::Caelestia => "Caelestia Shell",
            Self::Noctalia => "Noctalia Shell",
            Self::NextKde => "NextKde Shell",
            Self::Console => "Arch terminal",
            Self::CaelestiaHypr => "Caelestia (Hyprland)",
            Self::Vanilla => "Vanilla Hyprland",
            Self::Dms => "Dux Modular Shell",
            Self::IllogicalImpulse => "Illogical Impulse",
            Self::Ambxst => "Ambxst",
            Self::NoctaliaHypr => "Noctalia (Hyprland)",
        }
    }

    pub const fn setup_script(self) -> &'static str {
        match self {
            Self::Plasma => "/usr/local/lib/portal/portal-setup-plasma",
            Self::Caelestia => "/usr/local/lib/portal/portal-setup-caelestia",
            Self::Noctalia => "/usr/local/lib/portal/portal-setup-noctalia",
            Self::NextKde => "/usr/local/lib/portal/portal-setup-nextkde",
            Self::Console => "/usr/local/lib/portal/portal-setup-console",
            Self::CaelestiaHypr => "/usr/local/lib/portal/portal-setup-caelestia-hypr",
            Self::Vanilla => "/usr/local/lib/portal/portal-setup-vanilla",
            Self::Dms => "/usr/local/lib/portal/portal-setup-dms",
            Self::IllogicalImpulse => "/usr/local/lib/portal/portal-setup-illogical-impulse",
            Self::Ambxst => "/usr/local/lib/portal/portal-setup-ambxst",
            Self::NoctaliaHypr => "/usr/local/lib/portal/portal-setup-noctalia-hypr",
        }
    }

    /// What it needs from the package repositories beyond what every desktop
    /// of its kind has.
    const fn own_packages(self) -> &'static [&'static str] {
        match self {
            Self::Caelestia => &["caelestia-kde", "quickshell"],
            Self::Noctalia => &["noctalia"],
            Self::NextKde => &[
                "quickshell",
                "cmake",
                "ninja",
                "gcc",
                "go",
                "pkgconf",
                "gettext",
                "extra-cmake-modules",
                "patchelf",
                "vulkan-headers",
                "fcitx5",
                "git",
                "cliphist",
            ],
            Self::CaelestiaHypr => &["quickshell", "caelestia-hypr", "papirus-icon-theme"],
            Self::Vanilla => &["waybar", "nwg-drawer", "mako"],
            Self::Dms => &[
                "quickshell",
                "dux-shell",
                "dux-gop",
                "matugen",
                "cava",
                "cliphist",
                "qt6ct",
                "qt6-multimedia",
                "adw-gtk-theme",
                "ttf-jetbrains-mono-nerd",
                "grim",
                "slurp",
                "wtype",
            ],
            Self::IllogicalImpulse => &[
                "quickshell",
                "qt6-5compat",
                "qt6-imageformats",
                "qt6-multimedia",
                "qt6-positioning",
                "qt6-quicktimeline",
                "qt6-sensors",
                "qt6-svg",
                "qt6-tools",
                "qt6-translations",
                "qt6-virtualkeyboard",
                "kirigami",
                "kdialog",
                "syntax-highlighting",
                "matugen",
                "cliphist",
                "cava",
                "fuzzel",
                "jq",
                "bc",
                "ripgrep",
                "imagemagick",
                "libqalculate",
                "wtype",
                "grim",
                "slurp",
                "adw-gtk-theme",
                "ttf-jetbrains-mono-nerd",
                "fish",
                "starship",
                "git",
                "curl",
                "uv",
                "python",
                "python-pillow",
                "python-psutil",
                "python-requests",
                "python-pywayland",
                "python-gobject",
                "python-cairo",
                "python-dbus",
                "gcc",
                "gnome-desktop-4",
                "hyprpicker",
                "hyprsunset",
                "hyprshot",
                "wf-recorder",
                "songrec",
                "translate-shell",
                "swappy",
                "tesseract",
                "tesseract-data-eng",
                "pavucontrol-qt",
                "playerctl",
                "brightnessctl",
                "kitty",
            ],
            Self::Ambxst => &[
                "quickshell",
                "qt6-svg",
                "qt6-tools",
                "qt6-imageformats",
                "qt6-multimedia",
                "qt6-shadertools",
                "syntax-highlighting",
                "breeze-icons",
                "hicolor-icon-theme",
                "matugen",
                "fuzzel",
                "playerctl",
                "jq",
                "sqlite",
                "inetutils",
                "wtype",
                "zenity",
                "libnotify",
                "brightnessctl",
                "ffmpeg",
                "gradia",
                "tesseract",
                "tesseract-data-eng",
                "tesseract-data-spa",
                "tmux",
                "adw-gtk-theme",
                "ttf-roboto",
                "ttf-roboto-mono",
                "ttf-nerd-fonts-symbols",
                "cliphist",
                "grim",
                "slurp",
                "git",
                "unzip",
                "curl",
            ],
            Self::NoctaliaHypr => &["noctalia", "cliphist", "grim", "slurp", "adw-gtk-theme"],
            Self::Console | Self::Plasma => &[],
        }
    }

    pub const fn uses_hyprland(self) -> bool {
        matches!(
            self,
            Self::CaelestiaHypr
                | Self::Vanilla
                | Self::Dms
                | Self::IllogicalImpulse
                | Self::Ambxst
                | Self::NoctaliaHypr
        )
    }

    pub fn is_installed(self, fs_root: &Path) -> bool {
        if self != Self::Console
            && !self.uses_hyprland()
            && !super::distro::arch_has_plasma(fs_root)
        {
            return false;
        }
        let has_hyprland = super::distro::arch_has_hyprland(fs_root);
        let has_quickshell =
            fs_root.join("usr/bin/quickshell").is_file() || fs_root.join("usr/bin/qs").is_file();
        match self {
            Self::Console => super::distro::arch_has_console(fs_root),
            Self::CaelestiaHypr => {
                has_hyprland
                    && has_quickshell
                    && fs_root
                        .join("opt/caelestia-hypr/quickshell/caelestia/shell.qml")
                        .is_file()
                    && user_home(fs_root)
                        .join(".config/portal-hypr/caelestia-hypr/hyprland.lua")
                        .is_file()
            }
            Self::Plasma => true,
            Self::Caelestia => {
                fs_root.join("usr/bin/quickshell").is_file()
                    && fs_root
                        .join("etc/xdg/quickshell/caelestia/shell.qml")
                        .is_file()
            }
            Self::Noctalia => fs_root.join("usr/bin/noctalia").is_file(),
            Self::NextKde => {
                let home = user_home(fs_root);
                has_quickshell
                    && home.join(".local/libexec/kos-platform").is_file()
                    && home.join(".local/libexec/kos-data-service").is_file()
                    && home.join(".config/quickshell/kos/shell.qml").is_file()
            }
            Self::Vanilla => {
                let config = user_home(fs_root).join(".config/portal-hypr/vanilla");
                has_hyprland
                    && fs_root.join("usr/bin/waybar").is_file()
                    && fs_root.join("usr/bin/nwg-drawer").is_file()
                    && fs_root.join("usr/bin/mako").is_file()
                    && [
                        "hyprland.lua",
                        "waybar.json",
                        "style.css",
                        "launcher",
                        "drawer.css",
                    ]
                    .iter()
                    .all(|name| config.join(name).is_file())
            }
            Self::Dms => {
                let home = user_home(fs_root);
                has_hyprland
                    && has_quickshell
                    && fs_root.join("usr/bin/dms").is_file()
                    && home.join(".config/portal-hypr/dms/hyprland.lua").is_file()
            }
            Self::IllogicalImpulse => {
                let home = user_home(fs_root);
                has_hyprland
                    && has_quickshell
                    && home.join(".config/quickshell/ii/shell.qml").is_file()
                    && home
                        .join(".config/portal-hypr/illogical-impulse/hyprland.lua")
                        .is_file()
            }
            Self::Ambxst => {
                let home = user_home(fs_root);
                has_hyprland
                    && has_quickshell
                    && fs_root.join("usr/local/bin/ambxst").is_file()
                    && home.join(".local/src/ambxst/shell.qml").is_file()
                    && home
                        .join(".config/portal-hypr/ambxst/hyprland.lua")
                        .is_file()
            }
            Self::NoctaliaHypr => {
                let home = user_home(fs_root);
                has_hyprland
                    && fs_root.join("usr/bin/noctalia").is_file()
                    && home
                        .join(".config/portal-hypr/noctalia-hypr/hyprland.lua")
                        .is_file()
            }
        }
    }
}

pub fn configured_arch_shell(fs_root: &Path) -> Option<ArchDesktopShell> {
    let raw = fs::read_to_string(fs_root.join("var/lib/localdesktop/desktop-shell")).ok()?;
    ArchDesktopShell::from_id(&raw)
}

pub fn arch_hyprland_selected(fs_root: &Path) -> bool {
    configured_arch_shell(fs_root).is_some_and(ArchDesktopShell::uses_hyprland)
}

pub fn active_arch_shell(fs_root: &Path) -> ArchDesktopShell {
    match configured_arch_shell(fs_root) {
        Some(shell) if shell.is_installed(fs_root) || !super::distro::arch_has_plasma(fs_root) => {
            shell
        }
        _ => ArchDesktopShell::Plasma,
    }
}

/// Blur what shows through Caelestia's panels, once, in a workspace from before
/// new ones start that way (`portal-setup-caelestia.sh`). Later the choice is
/// the user's: Caelestia leaves a setting out of the file when it is at its
/// default, so "never set" and "switched off" look the same there.
pub fn frost_caelestia_panels(fs_root: &Path) -> std::io::Result<()> {
    if configured_arch_shell(fs_root) != Some(ArchDesktopShell::Caelestia) {
        return Ok(());
    }
    let home = user_home(fs_root);
    let settings = home.join(".config/caelestia/shell.json");
    let done = home.join(".local/state/portal/caelestia-blur-v1");
    if done.exists() {
        return Ok(());
    }
    let mut json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&settings)?)?;
    let appearance = json
        .as_object_mut()
        .map(|all| all.entry("appearance").or_insert(serde_json::json!({})));
    if let Some(appearance) = appearance.and_then(|value| value.as_object_mut()) {
        if !appearance.contains_key("blur") {
            appearance.insert("blur".to_owned(), true.into());
            // In place: the file keeps its owner and mode.
            fs::write(&settings, serde_json::to_string_pretty(&json)? + "\n")?;
        }
    }
    if let Some(folder) = done.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(&done, "")
}

/// What setup installs when the chosen desktop can't be: the plain desktop of
/// the same kind, from Arch's own packages.
pub fn fallback_arch_shell(shell: ArchDesktopShell) -> Option<ArchDesktopShell> {
    match shell {
        ArchDesktopShell::Plasma | ArchDesktopShell::Console => None,
        ArchDesktopShell::Vanilla => Some(ArchDesktopShell::Plasma),
        shell if shell.uses_hyprland() => Some(ArchDesktopShell::Vanilla),
        _ => Some(ArchDesktopShell::Plasma),
    }
}

// The console is part of the base. Graphics are installed only for a desktop.
const ARCH_GRAPHICS: &[&str] = &[
    "diffutils", // cmp for clipboard synchronization
    "mesa",
    "vulkan-freedreno",
    "vulkan-mesa-implicit-layers",
    "xorg-xwayland",
    "xorg-xauth",
    "xorg-xrdb",
    "xorg-xinput",
    "wl-clipboard",
    "xdg-user-dirs",
    "xdg-utils",
    "desktop-file-utils",
    "shared-mime-info",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk",
    "pipewire",
    "pipewire-pulse",
    "pipewire-alsa",
    "pipewire-jack",
    "pipewire-v4l2",
    "gst-plugin-pipewire",
    "wireplumber",
    "libcanberra",
    "sound-theme-freedesktop",
    "ibus",
    "ffmpeg",
    "gst-libav",
    "gst-plugins-base",
    "gst-plugins-good",
    "noto-fonts",
    "noto-fonts-emoji",
    "ttf-liberation",
    "inter-font",
    "gsettings-desktop-schemas",
];

const ARCH_PLASMA_PACKAGES: &[&str] = &[
    "kwin",
    "plasma-desktop",
    "plasma-workspace",
    "plasma-pa",
    "plasma-systemmonitor",
    "kscreen",
    "kde-gtk-config",
    "xdg-desktop-portal-kde",
    "breeze",
    "breeze-gtk",
    "breeze-icons",
    "polkit-kde-agent",
    "kdialog",
    "qt6-tools",
    "kio-extras",
];

// Stable bit assignments shared with ArchApp in SetupModels.kt.
// Only these package names can enter the command from the setup preferences.
const ARCH_APPS: &[(u32, &str)] = &[
    (1, "firefox"),
    (2, "dolphin"),
    (4, "konsole"),
    (8, "kate"),
    (16, "ark"),
    (32, "spectacle"),
    (64, "flatpak"),
    (128, "noto-fonts-cjk"),
];

/// What a Hyprland desktop opens folders, text and archives with when the
/// matching KDE app (its bit in `ARCH_APPS`) was not chosen. Plasma brings its own.
const ARCH_LIGHT_APPS: &[(u32, &[&str])] = &[
    (2, &["thunar", "thunar-archive-plugin", "gvfs", "tumbler"]),
    (8, &["mousepad"]),
    (16, &["xarchiver"]),
];

/// What every Hyprland desktop runs on.
const ARCH_HYPRLAND_PACKAGES: &[&str] = &[
    // Every profile uses the same Anland ABI preflight (nm and awk).
    // Older Arch bases may also lack the standalone terminal.
    "hyprland",
    "xdg-desktop-portal-hyprland",
    "binutils",
    "gawk",
    "foot",
    // The Secret Service: apps keep the same logins as under Plasma.
    "kwallet",
    // Screenshots, for the Print key and each shell's own tool.
    "grim",
    "slurp",
    "libnotify",
];

/// Everything to install for `desktop` (none: only the AUR tools), with the
/// chosen `apps` as [`ARCH_APPS`] bits.
pub fn packages(
    fs_root: &Path,
    desktop: Option<ArchDesktopShell>,
    apps: u32,
    need_plasma: bool,
    install_aur: bool,
) -> Vec<&'static str> {
    let mut packages: Vec<&'static str> = Vec::new();
    let mut add = |list: &[&'static str]| {
        for &package in list {
            if !packages.contains(&package) {
                packages.push(package);
            }
        }
    };
    let graphics = desktop.filter(|shell| *shell != ArchDesktopShell::Console);
    if graphics.is_some() {
        add(ARCH_GRAPHICS);
        for &(flag, name) in ARCH_APPS {
            if apps & flag != 0 {
                add(&[name]);
            }
        }
    } else if desktop.is_some() && !super::distro::arch_has_console(fs_root) {
        add(&["foot", "ttf-dejavu"]);
    }
    if need_plasma {
        add(ARCH_PLASMA_PACKAGES);
    }
    if install_aur {
        add(&["base-devel", "git", "yay"]);
    }
    if let Some(shell) = graphics {
        if shell.uses_hyprland() {
            add(ARCH_HYPRLAND_PACKAGES);
            for (_, light) in ARCH_LIGHT_APPS.iter().filter(|(flag, _)| apps & flag == 0) {
                add(light);
            }
        }
        add(shell.own_packages());
    }
    packages
}

/// The progress a line of a shell's setup script stands for.
pub fn shell_setup_step(shell: ArchDesktopShell, line: &str) -> Option<(f32, String)> {
    let name = shell.display_name();
    if shell == ArchDesktopShell::NextKde {
        if let Some((done, total)) = parse_ninja_step_progress(line) {
            let built = done as f32 / total.max(1) as f32;
            return Some((
                0.50 + 0.43 * built,
                format!("Building {name}: {done} of {total}"),
            ));
        }
    }
    let (progress, action) = match line.split_once("_STAGE=")?.1 {
        "cloning" if shell == ArchDesktopShell::NextKde => (0.47, "Downloading"),
        "cloning" => (0.76, "Downloading"),
        "building" => (0.50, "Building"),
        "deploying" | "binaries" => (0.82, "Installing"),
        "fonts" => (0.88, "Installing fonts for"),
        "python" => (0.90, "Setting up colors for"),
        "configuring" => (0.95, "Configuring"),
        _ => return None,
    };
    Some((progress, format!("{action} {name}")))
}

fn parse_ninja_step_progress(line: &str) -> Option<(u32, u32)> {
    // Matches "[12/140] Building CXX object ..."
    let rest = line.strip_prefix('[')?;
    let close = rest.find(']')?;
    let slash = rest[..close].find('/')?;
    let done: u32 = rest[..slash].trim().parse().ok()?;
    let total: u32 = rest[slash + 1..close].trim().parse().ok()?;
    (total > 0).then_some((done.min(total), total))
}

pub fn parse_pacman_total_download_bytes(line: &str) -> Option<u64> {
    let rest = line.strip_prefix("Total Download Size:")?.trim();
    let mut parts = rest.split_whitespace();
    let value: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("MiB");
    let multiplier = match unit {
        "B" => 1.0,
        "KiB" | "KB" => 1024.0,
        "MiB" | "MB" => 1024.0 * 1024.0,
        "GiB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1024.0 * 1024.0,
    };
    let bytes = (value * multiplier).round();
    if bytes.is_finite() && bytes > 0.0 {
        Some(bytes as u64)
    } else {
        None
    }
}

pub fn parse_pacman_package_count(line: &str) -> Option<u32> {
    let rest = line.strip_prefix("Packages (")?;
    let end = rest.find(')')?;
    rest[..end].trim().parse::<u32>().ok().filter(|&n| n > 0)
}

pub fn parse_pacman_step_progress(line: &str) -> Option<(u32, u32)> {
    // Matches "( 1/42) installing foo..." or "(12/42) upgrading bar..."
    let rest = line.strip_prefix('(')?;
    let close = rest.find(')')?;
    let after = rest[close + 1..].trim_start();
    if !after.starts_with("installing ") && !after.starts_with("upgrading ") {
        return None;
    }
    let slash = rest[..close].find('/')?;
    let done: u32 = rest[..slash].trim().parse().ok()?;
    let total: u32 = rest[slash + 1..close].trim().parse().ok()?;
    (total > 0).then_some((done.min(total), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODELS: &str = include_str!("../android/kotlin/app/polarbear/setup/SetupModels.kt");
    const STEPS: &str = include_str!("../android/kotlin/app/polarbear/setup/InstallSteps.kt");

    /// The values of `field = "..."` in Kotlin's enum of desktops.
    fn kotlin(field: &str) -> Vec<&'static str> {
        let (_, body) = MODELS
            .split_once("enum class ArchDesktopShell(")
            .expect("the enum");
        let (body, _) = body.split_once("companion object").expect("its end");
        let field = format!("{field} = \"");
        body.lines()
            .filter_map(|line| line.trim().strip_prefix(field.as_str())?.split_once('"'))
            .map(|(value, _)| value)
            .collect()
    }

    #[test]
    fn kotlin_offers_the_same_desktops() {
        let sorted = |mut list: Vec<&'static str>| {
            list.sort_unstable();
            list
        };
        let all = ArchDesktopShell::ALL;
        assert_eq!(
            sorted(kotlin("id")),
            sorted(all.iter().map(|shell| shell.id()).collect())
        );
        assert_eq!(
            sorted(kotlin("displayTitle")),
            sorted(all.iter().map(|shell| shell.display_name()).collect())
        );
        for shell in all {
            assert_eq!(ArchDesktopShell::from_id(shell.id()), Some(shell));
        }
    }

    #[test]
    fn kotlin_offers_the_same_apps() {
        let (_, apps) = MODELS.split_once("enum class ArchApp(").unwrap();
        let (apps, _) = apps.split_once("\n}").unwrap();
        // `Cjk(128, "CJK fonts"),`
        let titles: Vec<(u32, String)> = apps
            .lines()
            .skip(1)
            .filter_map(|line| {
                let (flag, rest) = line.split_once('(')?.1.split_once(", \"")?;
                let title = rest.split(['"', ' ']).next()?.to_ascii_lowercase();
                Some((flag.parse().ok()?, title))
            })
            .collect();
        assert_eq!(titles.len(), ARCH_APPS.len());
        for ((flag, title), (bit, package)) in titles.iter().zip(ARCH_APPS) {
            assert!(flag == bit && package.contains(title.as_str()), "{package}");
        }
    }

    #[test]
    fn caelestia_panels_are_frosted_once() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let settings = user_home(root).join(".config/caelestia/shell.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::create_dir_all(root.join("var/lib/localdesktop")).unwrap();
        let shell = root.join("var/lib/localdesktop/desktop-shell");
        let blur = || {
            let json: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
            assert_eq!(json["bar"]["a"], 1);
            json["appearance"]["blur"].clone()
        };
        fs::write(&settings, r#"{"bar": {"a": 1}}"#).unwrap();

        fs::write(&shell, "plasma\n").unwrap();
        frost_caelestia_panels(root).unwrap();
        assert!(blur().is_null());

        fs::write(&shell, "caelestia\n").unwrap();
        frost_caelestia_panels(root).unwrap();
        assert_eq!(blur(), true);

        // Switched off since.
        fs::write(&settings, r#"{"bar": {"a": 1}}"#).unwrap();
        frost_caelestia_panels(root).unwrap();
        assert!(blur().is_null());
    }

    #[test]
    fn the_setup_screen_knows_every_step() {
        let (_, verbs) = STEPS.split_once("\"\"\"^(Downloading").expect("SHELL_STEP");
        let (verbs, _) = verbs.split_once(')').unwrap();
        let verbs: Vec<&str> = format!("Downloading{verbs}").leak().split('|').collect();
        for shell in ArchDesktopShell::ALL {
            for stage in [
                "cloning",
                "building",
                "deploying",
                "binaries",
                "fonts",
                "python",
                "configuring",
            ] {
                let (progress, message) =
                    shell_setup_step(shell, &format!("X_STAGE={stage}")).expect(stage);
                assert!((0.0..1.0).contains(&progress));
                let action = message.strip_suffix(shell.display_name()).unwrap().trim();
                assert!(verbs.contains(&action), "{message}");
            }
        }
        assert_eq!(
            shell_setup_step(ArchDesktopShell::NextKde, "[12/140] Building CXX").map(|step| step.1),
            Some("Building NextKde Shell: 12 of 140".to_owned())
        );
    }

    #[test]
    fn a_hyprland_desktop_can_open_files_without_kde_apps() {
        let root = tempfile::tempdir().unwrap();
        let of = |apps| {
            packages(
                root.path(),
                Some(ArchDesktopShell::Vanilla),
                apps,
                false,
                false,
            )
        };
        assert!(of(0).contains(&"thunar") && of(0).contains(&"waybar"));
        assert!(of(2).contains(&"dolphin") && !of(2).contains(&"thunar"));
        let aur = packages(root.path(), None, 0, false, true);
        assert_eq!(aur, ["base-devel", "git", "yay"]);
    }
}
