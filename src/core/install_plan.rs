//! Immutable, validated first-run choices committed by Portal's installer.
//!
//! The Android UI is allowed to *propose* a plan exactly once.  Native code
//! validates and persists the canonical form before any Debian work begins,
//! then all retries use that durable plan rather than reconstructing a choice
//! from a recreated UI.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    path::Path,
    process,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub const INSTALL_PLAN_VERSION: u32 = 1;
pub const INSTALL_PLAN_FILE: &str = "portal-install-plan-v1.json";
const MAX_INSTALL_PLAN_BYTES: u64 = 8 * 1024;
static INITIAL_PLAN_COMMIT_LOCK: Mutex<()> = Mutex::new(());
/// KWin 6.3.6 accepts output scales up to (and including) 5.0. Reject a
/// choice whose fixed `Large` multiplier would exceed that limit; silently
/// clamping would make the persisted user choice differ from what was applied.
pub const MAX_INSTALL_DENSITY_DPI: u32 = 695;
/// The shorter display side must keep at least this many logical pixels at the
/// Balanced scale. Android's own density suits Android apps, but a 560 dpi
/// phone would leave Plasma 363 logical pixels across, narrower than the
/// minimum width of System Settings or Firefox, so their windows spill off the
/// screen.
const MIN_LOGICAL_SHORT_SIDE_PX: u32 = 640;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceChoice {
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AppliedAppearance {
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InterfaceSize {
    Compact,
    Balanced,
    Large,
}

/// Applications which can be selected on Portal's first-run screen.
///
/// This enum deliberately doubles as the native allowlist.  Package names
/// are never received from Kotlin or interpolated from an untrusted string.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionalApp {
    Chatgpt,
    Claude,
    Gimp,
    Inkscape,
    Krita,
    Libreoffice,
    Steam,
    Thunderbird,
    Vlc,
}

/// Groups shown by the app pickers, in display order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum AppCategory {
    Ai,
    Productivity,
    Creative,
    Media,
    Internet,
    Gaming,
}

impl AppCategory {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::Productivity => "productivity",
            Self::Creative => "creative",
            Self::Media => "media",
            Self::Internet => "internet",
            Self::Gaming => "gaming",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ai => "AI",
            Self::Productivity => "Productivity",
            Self::Creative => "Creative",
            Self::Media => "Media",
            Self::Internet => "Internet",
            Self::Gaming => "Gaming",
        }
    }
}

/// What the device must offer before an app can be installed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppRequirement {
    None,
    /// Hardware Vulkan (Anland + Turnip on KGSL) and 4 KiB pages for FEX.
    GpuGaming,
}

impl OptionalApp {
    /// Every app, in picker order.
    pub const ALL: [Self; 9] = [
        Self::Claude,
        Self::Chatgpt,
        Self::Libreoffice,
        Self::Thunderbird,
        Self::Gimp,
        Self::Krita,
        Self::Inkscape,
        Self::Vlc,
        Self::Steam,
    ];

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|app| app.id() == id)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT",
            Self::Claude => "Claude",
            Self::Gimp => "GIMP",
            Self::Inkscape => "Inkscape",
            Self::Krita => "Krita",
            Self::Libreoffice => "LibreOffice",
            Self::Steam => "Steam",
            Self::Thunderbird => "Thunderbird",
            Self::Vlc => "VLC",
        }
    }

    pub const fn blurb(self, distro: crate::core::distro::GuestDistro) -> &'static str {
        match (self, distro) {
            (Self::Chatgpt, _) => "Official OpenAI desktop app",
            (Self::Claude, crate::core::distro::GuestDistro::ArchArm) => "Community Arch build",
            (Self::Claude, _) => "Official Anthropic desktop app",
            (Self::Gimp, _) => "Image editor",
            (Self::Inkscape, _) => "Vector graphics",
            (Self::Krita, _) => "Digital painting",
            (Self::Libreoffice, _) => "Office suite",
            (Self::Steam, _) => "PC games via Proton and FEX",
            (Self::Thunderbird, _) => "Email client",
            (Self::Vlc, _) => "Media player",
        }
    }

    pub const fn category(self) -> AppCategory {
        match self {
            Self::Chatgpt | Self::Claude => AppCategory::Ai,
            Self::Libreoffice => AppCategory::Productivity,
            Self::Gimp | Self::Inkscape | Self::Krita => AppCategory::Creative,
            Self::Vlc => AppCategory::Media,
            Self::Thunderbird => AppCategory::Internet,
            Self::Steam => AppCategory::Gaming,
        }
    }

    /// Estimated installed footprint in decimal MB (not download size). For
    /// Steam this is the client plus Proton, before any game.
    pub const fn installed_mb(self) -> u32 {
        match self {
            Self::Chatgpt => 1940,
            Self::Claude => 600,
            Self::Gimp => 325,
            Self::Inkscape => 300,
            Self::Krita => 615,
            Self::Libreoffice => 790,
            Self::Steam => 4200,
            Self::Thunderbird => 355,
            Self::Vlc => 215,
        }
    }

    pub const fn requirement(self) -> AppRequirement {
        match self {
            Self::Steam => AppRequirement::GpuGaming,
            _ => AppRequirement::None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt",
            Self::Claude => "claude",
            Self::Gimp => "gimp",
            Self::Inkscape => "inkscape",
            Self::Krita => "krita",
            Self::Libreoffice => "libreoffice",
            Self::Steam => "steam",
            Self::Thunderbird => "thunderbird",
            Self::Vlc => "vlc",
        }
    }

    /// The Debian package that is the app itself. Steam is not a Debian
    /// package: Valve's ARM64 client installs and updates itself.
    pub const fn package_name(self) -> Option<&'static str> {
        match self {
            Self::Chatgpt => Some("chatgpt"),
            Self::Claude => Some("claude-desktop"),
            Self::Gimp => Some("gimp"),
            Self::Inkscape => Some("inkscape"),
            Self::Krita => Some("krita"),
            Self::Libreoffice => Some("libreoffice"),
            Self::Steam => None,
            Self::Thunderbird => Some("thunderbird"),
            Self::Vlc => Some("vlc"),
        }
    }

    /// Distribution-specific primary package name for this app.
    pub const fn package_name_for(
        self,
        distro: crate::core::distro::GuestDistro,
    ) -> Option<&'static str> {
        match distro {
            crate::core::distro::GuestDistro::Debian13 => self.package_name(),
            crate::core::distro::GuestDistro::ArchArm
            | crate::core::distro::GuestDistro::Omarchy => match self {
                // OpenAI's own Arch package, from its signed repository.
                Self::Chatgpt => Some("chatgpt-bin"),
                Self::Claude => Some("claude-desktop-extra"),
                Self::Gimp => Some("gimp"),
                Self::Inkscape => Some("inkscape"),
                Self::Krita => Some("krita"),
                Self::Libreoffice => Some("libreoffice-fresh"),
                Self::Steam => None,
                Self::Thunderbird => Some("thunderbird"),
                Self::Vlc => Some("vlc"),
            },
        }
    }

    /// The packages that install the app the way its developers document:
    /// the app's own package through the distribution's package manager with
    /// its defaults (apt installs Recommends), and nothing Portal picks on top.
    /// Steam is the exception: Valve publishes no ARM64 Linux installer.
    pub const fn required_packages(self) -> &'static [&'static str] {
        match self {
            Self::Chatgpt => &["chatgpt"],
            Self::Claude => &["claude-desktop"],
            Self::Gimp => &["gimp"],
            Self::Inkscape => &["inkscape"],
            Self::Krita => &["krita"],
            // Debian's LibreOffice for the Plasma desktop, as Debian's own KDE
            // desktop task installs it: the KDE backend gives it native
            // Wayland windows and Plasma's file dialogs.
            Self::Libreoffice => &["libreoffice", "libreoffice-plasma"],
            // Libraries Valve's ARM64 client links that Portal's image
            // lacks (libnm, GTK 2), the tools it shells out to (lsof,
            // lsb_release, lspci, zenity), the CEF/Vulkan runtime it expects,
            // SDL2 for Wine's controller backend, Box64 for x86 Linux games
            // (Portal's portal-box64 compat tool), and PipeWire's ALSA
            // plugin since those games open ALSA's default device.
            Self::Steam => &[
                "libnm0",
                "libgtk2.0-0t64",
                "lsof",
                "lsb-release",
                "pciutils",
                "zenity",
                "libnss3",
                "libgbm1",
                "libvulkan1",
                "libxss1",
                "libva2",
                "xdg-utils",
                "libsdl2-2.0-0",
                "box64",
                "pipewire-alsa",
            ],
            Self::Thunderbird => &["thunderbird"],
            Self::Vlc => &["vlc"],
        }
    }

    /// Distribution-specific packages required for this app to run cleanly.
    pub const fn required_packages_for(
        self,
        distro: crate::core::distro::GuestDistro,
    ) -> &'static [&'static str] {
        match distro {
            crate::core::distro::GuestDistro::Debian13 => self.required_packages(),
            crate::core::distro::GuestDistro::Omarchy => match self {
                // Omarchy publishes its own signed ARM64 `steam` package
                // depending on gtk2, libibus, lsof, openal, libnm, nss,
                // vulkan-icd-loader, sdl2-compat, etc.; add the helper tools
                // Portal's launcher and Box64 runtime expect.
                Self::Steam => &["steam", "zenity", "bubblewrap", "lsb-release"],
                _ => &[],
            },
            crate::core::distro::GuestDistro::ArchArm => match self {
                Self::Chatgpt => &["chatgpt-bin"],
                Self::Claude => &["claude-desktop-extra"],
                Self::Gimp => &["gimp"],
                Self::Inkscape => &["inkscape"],
                Self::Krita => &["krita"],
                Self::Libreoffice => &["libreoffice-fresh"],
                Self::Steam => &[
                    "gtk2",
                    "openal",
                    "libnm",
                    "lsof",
                    "lsb-release",
                    "pciutils",
                    "zenity",
                    "nss",
                    "mesa",
                    "vulkan-icd-loader",
                    "libxss",
                    "libva",
                    "xdg-utils",
                    "sdl2-compat",
                    "pipewire-alsa",
                    "libibus",
                    "bubblewrap",
                ],
                Self::Thunderbird => &["thunderbird"],
                // Arch splits VLC's codecs into plugins; vlc-plugins-all is
                // Arch's package for the complete player.
                Self::Vlc => &["vlc", "vlc-plugins-all"],
            },
        }
    }

    /// Desktop-entry ID shipped by the corresponding Debian Trixie package.
    /// These IDs are fixed native metadata, never supplied by the UI.
    pub const fn desktop_file_id(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt.desktop",
            Self::Claude => "com.anthropic.Claude.desktop",
            Self::Gimp => "gimp.desktop",
            Self::Inkscape => "org.inkscape.Inkscape.desktop",
            Self::Krita => "org.kde.krita.desktop",
            Self::Libreoffice => "libreoffice-startcenter.desktop",
            // Written by Portal; launches the native ARM64 client.
            Self::Steam => "portal-steam.desktop",
            Self::Thunderbird => "thunderbird.desktop",
            Self::Vlc => "vlc.desktop",
        }
    }

    /// Distribution-specific desktop-entry ID shipped by the app's package.
    pub const fn desktop_file_id_for(
        self,
        distro: crate::core::distro::GuestDistro,
    ) -> &'static str {
        match (self, distro) {
            (Self::Thunderbird, crate::core::distro::GuestDistro::ArchArm) => {
                "org.mozilla.Thunderbird.desktop"
            }
            (Self::Steam, crate::core::distro::GuestDistro::Omarchy) => "steam.desktop",
            _ => self.desktop_file_id(),
        }
    }

    /// URL format consumed by Plasma's Task Manager launcher list.
    pub fn plasma_launcher_url(self) -> String {
        format!("applications:{}", self.desktop_file_id())
    }

    /// Distribution-specific URL consumed by Plasma's Task Manager launcher list.
    pub fn plasma_launcher_url_for(self, distro: crate::core::distro::GuestDistro) -> String {
        format!("applications:{}", self.desktop_file_id_for(distro))
    }
}

/// One catalog line per app, tab separated, in picker order:
/// `id name blurb category-id category-label installed-mb unavailable-reason`.
/// `unavailable` maps an app to why this device cannot run it, if anything.
/// Kotlin parses this format; the fields are fixed native text with no tabs.
pub fn optional_app_catalog(
    distro: crate::core::distro::GuestDistro,
    unavailable: impl Fn(OptionalApp) -> Option<String>,
) -> String {
    OptionalApp::ALL
        .iter()
        .filter(|&&app| {
            distro != crate::core::distro::GuestDistro::Omarchy || app == OptionalApp::Steam
        })
        .map(|&app| {
            let reason = unavailable(app)
                .unwrap_or_default()
                .replace(['\t', '\n'], " ");
            format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}",
                app.id(),
                app.name(),
                app.blurb(distro),
                app.category().id(),
                app.category().label(),
                match (app, distro) {
                    (OptionalApp::Claude, crate::core::distro::GuestDistro::ArchArm) => 760,
                    _ => app.installed_mb(),
                },
                reason
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A validated snapshot of every first-run choice that affects the guest.
///
/// All fields are private so callers can inspect a plan but cannot mutate a
/// plan after it has crossed the JNI boundary.  Serde creates it only through
/// [`InstallPlan::from_json`], which calls [`InstallPlan::validate`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstallPlan {
    version: u32,
    appearance: AppearanceChoice,
    #[serde(rename = "committedAppearance")]
    committed_appearance: AppliedAppearance,
    #[serde(rename = "interfaceSize")]
    interface_size: InterfaceSize,
    #[serde(rename = "densityDpi")]
    density_dpi: u32,
    #[serde(rename = "logicalWidthPx")]
    logical_width_px: u32,
    #[serde(rename = "logicalHeightPx")]
    logical_height_px: u32,
    #[serde(rename = "selectedAppIds")]
    selected_app_ids: Vec<OptionalApp>,
}

impl InstallPlan {
    pub fn from_json(json: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            json.len() as u64 <= MAX_INSTALL_PLAN_BYTES,
            "Install plan JSON exceeds the supported size"
        );
        let plan: Self = serde_json::from_str(json).context("Install plan JSON is invalid")?;
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.version == INSTALL_PLAN_VERSION,
            "Unsupported install plan version {}",
            self.version
        );
        anyhow::ensure!(
            (72..=MAX_INSTALL_DENSITY_DPI).contains(&self.density_dpi),
            "Install plan densityDpi must be between 72 and 695 so the selected Plasma output scale stays within KWin's supported range"
        );
        anyhow::ensure!(
            (1..=32_768).contains(&self.logical_width_px)
                && (1..=32_768).contains(&self.logical_height_px),
            "Install plan logical display extent is outside supported bounds"
        );
        match self.appearance {
            AppearanceChoice::System => {}
            AppearanceChoice::Dark => anyhow::ensure!(
                self.committed_appearance == AppliedAppearance::Dark,
                "Dark appearance must commit a dark Plasma appearance"
            ),
            AppearanceChoice::Light => anyhow::ensure!(
                self.committed_appearance == AppliedAppearance::Light,
                "Light appearance must commit a light Plasma appearance"
            ),
        }
        anyhow::ensure!(
            self.selected_app_ids.windows(2).all(|ids| ids[0] < ids[1]),
            "Install plan app IDs must be strictly sorted and unique"
        );
        Ok(())
    }

    /// Canonical JSON is stable because the struct field order and optional
    /// app order are fixed by validation.  It is used for durable plan records
    /// and guest-side proof binding, never as a UI source of truth.
    pub fn canonical_json(&self) -> anyhow::Result<String> {
        self.validate()?;
        serde_json::to_string(self).context("Could not serialize install plan")
    }

    /// Stable digest used to prove that a delayed live-Plasma application
    /// belongs to this exact native plan.
    pub fn fingerprint(&self) -> anyhow::Result<String> {
        let canonical = self.canonical_json()?;
        let mut hash = Sha256::new();
        hash.update(canonical.as_bytes());
        Ok(format!("{:x}", hash.finalize()))
    }

    pub const fn appearance(&self) -> AppearanceChoice {
        self.appearance
    }

    pub const fn committed_appearance(&self) -> AppliedAppearance {
        self.committed_appearance
    }

    pub const fn interface_size(&self) -> InterfaceSize {
        self.interface_size
    }

    pub const fn density_dpi(&self) -> u32 {
        self.density_dpi
    }

    pub const fn logical_width_px(&self) -> u32 {
        self.logical_width_px
    }

    pub const fn logical_height_px(&self) -> u32 {
        self.logical_height_px
    }

    /// The device-derived baseline required by Portal's presentation path.
    /// Size-choice multipliers belong to the Plasma/KScreen applicator.
    pub fn device_baseline_scale(&self) -> f64 {
        f64::from(self.effective_density_dpi()) / 160.0
    }

    /// Android's density, held back so the shorter display side keeps
    /// [`MIN_LOGICAL_SHORT_SIDE_PX`] logical pixels. The cap never goes below
    /// a scale of 1.0, and tablets and desktops sit well under it, so only
    /// dense phones are affected. It stays an integer dpi so every scale keeps
    /// an exact five-decimal form.
    fn effective_density_dpi(&self) -> u32 {
        let short_side = self.logical_width_px.min(self.logical_height_px);
        let cap = (short_side * 160 / MIN_LOGICAL_SHORT_SIDE_PX).max(160);
        self.density_dpi.min(cap)
    }

    /// One initial KScreen output scale, derived from Android's actual display
    /// density rather than a tablet preset.  These are deliberately modest,
    /// bounded multipliers around the baseline: the selected output scale is
    /// still fractional and remains a one-time seed for user-owned KScreen
    /// configuration.
    pub fn initial_output_scale(&self) -> f64 {
        let multiplier = match self.interface_size {
            InterfaceSize::Compact => 0.85,
            InterfaceSize::Balanced => 1.00,
            InterfaceSize::Large => 1.15,
        };
        // KWin keeps output scales in 1/120 steps. Snap here, before the value
        // is sent, so a request that falls exactly between two steps (a 318
        // dpi phone asks for 238.5) cannot be rounded one way by KWin and the
        // other way by the checks that read its answer back.
        (self.device_baseline_scale() * multiplier * 120.0).round() / 120.0
    }

    /// Decimal form accepted by `kscreen-doctor output.<id>.scale.<qreal>`.
    /// It is generated in native code, never parsed or recalculated by a
    /// shell helper.
    pub fn initial_output_scale_string(&self) -> String {
        // Five decimals keep adjacent size choices distinct. The value is
        // already on KWin's 1/120 grid, so this text is always within 0.5e-5
        // of a grid step, far from any rounding boundary.
        let mut value = format!("{:.5}", self.initial_output_scale());
        while value.contains('.') && value.ends_with('0') {
            value.pop();
        }
        if value.ends_with('.') {
            value.pop();
        }
        value
    }

    pub fn selected_apps(&self) -> &[OptionalApp] {
        &self.selected_app_ids
    }

    pub fn selected_packages(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.selected_app_ids
            .iter()
            .copied()
            .filter_map(OptionalApp::package_name)
    }
}

/// Validate the guest-side readback which is allowed to close a first-run
/// install. `output_id` and `observed_scale` are returned for diagnostics; all
/// other fields must exactly match the immutable native plan and this Plasma
/// launch attempt. `launcher_apps` are the selected apps this attempt pins:
/// an app setup handed to the app manager has no launcher to pin yet.
pub fn validate_initial_setup_proof(
    contents: &str,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
) -> anyhow::Result<(u32, f64)> {
    validate_initial_setup_proof_for(
        contents,
        plan,
        launcher_apps,
        appearance,
        attempt_id,
        crate::core::distro::GuestDistro::Debian13,
    )
}

/// Distribution-aware variant of [`validate_initial_setup_proof`].
pub fn validate_initial_setup_proof_for(
    contents: &str,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
    distro: crate::core::distro::GuestDistro,
) -> anyhow::Result<(u32, f64)> {
    validate_initial_setup_proof_for_shell(
        contents,
        plan,
        launcher_apps,
        appearance,
        attempt_id,
        distro,
        true,
    )
}

/// Validate a first-run setup proof for either Plasma (which requires
/// non-empty taskbar `widget_ids`) or an alternate desktop shell such as
/// Caelestia (where `plasmashell` does not run and `widget_ids` is empty).
pub fn validate_initial_setup_proof_for_shell(
    contents: &str,
    plan: &InstallPlan,
    launcher_apps: &[OptionalApp],
    appearance: AppliedAppearance,
    attempt_id: &str,
    distro: crate::core::distro::GuestDistro,
    require_plasma_widgets: bool,
) -> anyhow::Result<(u32, f64)> {
    anyhow::ensure!(
        launcher_apps
            .iter()
            .all(|app| plan.selected_apps().contains(app)),
        "Initial setup launchers include an app the plan did not select"
    );
    anyhow::ensure!(contents.is_ascii(), "Initial setup proof is not ASCII");
    let allowed = [
        "version",
        "fingerprint",
        "attempt_id",
        "appearance",
        "scale",
        "app_ids",
        "launcher_urls",
        "widget_ids",
        "output_id",
        "observed_scale",
    ];
    let mut fields = HashMap::with_capacity(allowed.len());
    for line in contents.lines() {
        anyhow::ensure!(
            !line.is_empty(),
            "Initial setup proof contains a blank line"
        );
        let (key, value) = line
            .split_once('=')
            .context("Initial setup proof contains a malformed field")?;
        anyhow::ensure!(
            allowed.contains(&key),
            "Initial setup proof contains an unknown field"
        );
        anyhow::ensure!(
            !value.is_empty() || matches!(key, "app_ids" | "launcher_urls" | "widget_ids"),
            "Initial setup proof contains an invalid empty or duplicate field"
        );
        anyhow::ensure!(
            fields.insert(key, value).is_none(),
            "Initial setup proof contains an invalid empty or duplicate field"
        );
    }
    anyhow::ensure!(
        fields.len() == allowed.len(),
        "Initial setup proof is incomplete"
    );
    anyhow::ensure!(
        fields["version"] == "2",
        "Initial setup proof version is unsupported"
    );
    anyhow::ensure!(
        fields["fingerprint"] == plan.fingerprint()?,
        "Initial setup proof belongs to a different accepted plan"
    );
    anyhow::ensure!(
        fields["attempt_id"] == attempt_id,
        "Initial setup proof belongs to a different Plasma attempt"
    );
    let expected_appearance = match appearance {
        AppliedAppearance::Dark => "dark",
        AppliedAppearance::Light => "light",
    };
    anyhow::ensure!(
        fields["appearance"] == expected_appearance,
        "Initial setup proof does not match the committed appearance"
    );
    anyhow::ensure!(
        fields["scale"] == plan.initial_output_scale_string(),
        "Initial setup proof does not match the accepted output scale"
    );
    let expected_app_ids = launcher_apps
        .iter()
        .map(|app| app.id())
        .collect::<Vec<_>>()
        .join(",");
    anyhow::ensure!(
        fields["app_ids"] == expected_app_ids,
        "Initial setup proof does not match the selected applications"
    );
    let expected_launcher_urls = launcher_apps
        .iter()
        .copied()
        .map(|app| app.plasma_launcher_url_for(distro))
        .collect::<Vec<_>>()
        .join(",");
    anyhow::ensure!(
        fields["launcher_urls"] == expected_launcher_urls,
        "Initial setup proof does not match the selected Plasma panel launchers"
    );
    let widget_ids = if fields["widget_ids"].is_empty() {
        Vec::new()
    } else {
        let mut unique = std::collections::HashSet::new();
        let parsed = fields["widget_ids"]
            .split(',')
            .map(|value| {
                anyhow::ensure!(
                    value.bytes().all(|byte| byte.is_ascii_digit()),
                    "Initial setup proof panel widget id is not decimal"
                );
                let id = value
                    .parse::<u32>()
                    .context("Initial setup proof panel widget id is not numeric")?;
                anyhow::ensure!(
                    id > 0 && unique.insert(id),
                    "Initial setup proof panel widget ids must be positive and unique"
                );
                Ok(id)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        parsed
    };
    if require_plasma_widgets {
        anyhow::ensure!(
            !widget_ids.is_empty(),
            "Initial setup proof does not validate the Plasma taskbar launchers"
        );
    }
    anyhow::ensure!(
        fields["output_id"]
            .bytes()
            .all(|byte| byte.is_ascii_digit()),
        "Initial setup proof output id is not decimal"
    );
    let output_id = fields["output_id"]
        .parse::<u32>()
        .context("Initial setup proof output id is not numeric")?;
    anyhow::ensure!(
        output_id > 0,
        "Initial setup proof output id must be positive"
    );
    let observed_scale = fields["observed_scale"]
        .parse::<f64>()
        .context("Initial setup proof scale is not numeric")?;
    anyhow::ensure!(
        observed_scale.is_finite() && observed_scale > 0.0 && observed_scale <= 5.0,
        "Initial setup proof scale is outside KWin's supported range"
    );
    let expected_readback = (plan.initial_output_scale() * 120.0).round() / 120.0;
    anyhow::ensure!(
        (observed_scale - expected_readback).abs() <= 0.001,
        "KScreen's persisted output scale does not match the accepted scale"
    );
    Ok((output_id, observed_scale))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallPlanState {
    InProgress,
    Failed,
    Complete,
}

/// The small app-private record retained across Android process death.  It is
/// intentionally outside `runtime-B`: runtime extraction/promotion must not
/// be able to lose a selection that was already accepted by the user.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistedInstallPlan {
    state: InstallPlanState,
    plan: InstallPlan,
    /// `System` is resolved from Android uiMode immediately before its first
    /// Plasma application. Keeping that runtime resolution separate preserves
    /// the exact accepted plan and fingerprint across retries.
    #[serde(default, rename = "resolvedAppearance")]
    resolved_appearance: Option<AppliedAppearance>,
}

impl PersistedInstallPlan {
    pub fn new(state: InstallPlanState, plan: InstallPlan) -> anyhow::Result<Self> {
        plan.validate()?;
        let resolved_appearance = match plan.appearance {
            AppearanceChoice::System => None,
            AppearanceChoice::Dark | AppearanceChoice::Light => Some(plan.committed_appearance),
        };
        Ok(Self {
            state,
            plan,
            resolved_appearance,
        })
    }

    pub const fn state(&self) -> InstallPlanState {
        self.state
    }

    pub fn plan(&self) -> &InstallPlan {
        &self.plan
    }

    pub const fn resolved_appearance(&self) -> Option<AppliedAppearance> {
        self.resolved_appearance
    }

    pub fn with_resolved_appearance(&self, appearance: AppliedAppearance) -> anyhow::Result<Self> {
        anyhow::ensure!(
            self.plan.appearance == AppearanceChoice::System,
            "Only a System appearance plan can be resolved at apply time"
        );
        anyhow::ensure!(
            self.resolved_appearance.is_none() || self.resolved_appearance == Some(appearance),
            "The accepted System appearance was already resolved differently"
        );
        anyhow::ensure!(
            self.state == InstallPlanState::InProgress,
            "A failed or completed plan cannot resolve its appearance"
        );
        Ok(Self {
            state: self.state,
            plan: self.plan.clone(),
            resolved_appearance: Some(appearance),
        })
    }

    pub fn with_state(&self, state: InstallPlanState) -> Self {
        Self {
            state,
            plan: self.plan.clone(),
            resolved_appearance: self.resolved_appearance,
        }
    }

    pub fn read(path: &Path) -> anyhow::Result<Option<Self>> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("Could not inspect persisted install plan"),
        };
        anyhow::ensure!(
            metadata.is_file() && !metadata.file_type().is_symlink(),
            "Persisted install plan is not a regular file"
        );
        let file = fs::File::open(path).context("Could not read persisted install plan")?;
        let mut bytes = Vec::new();
        file.take(MAX_INSTALL_PLAN_BYTES + 1)
            .read_to_end(&mut bytes)
            .context("Could not read persisted install plan")?;
        anyhow::ensure!(
            bytes.len() as u64 <= MAX_INSTALL_PLAN_BYTES,
            "Persisted install plan exceeds the supported size"
        );
        let contents = String::from_utf8(bytes).context("Persisted install plan is not UTF-8")?;
        let mut record: Self =
            serde_json::from_str(&contents).context("Persisted install plan JSON is invalid")?;
        record.plan.validate()?;
        // The accepted v1 format predates the separate System resolution
        // field. Explicit appearance plans already contain their final target,
        // so migrate those records in memory without changing the accepted
        // plan. System remains unresolved until the first application attempt.
        if record.resolved_appearance.is_none() {
            match record.plan.appearance {
                AppearanceChoice::System => {}
                AppearanceChoice::Dark | AppearanceChoice::Light => {
                    record.resolved_appearance = Some(record.plan.committed_appearance);
                }
            }
        }
        anyhow::ensure!(
            record.plan.appearance == AppearanceChoice::System
                || record.resolved_appearance == Some(record.plan.committed_appearance),
            "Persisted appearance resolution does not match the accepted plan"
        );
        anyhow::ensure!(
            record.state != InstallPlanState::Complete || record.resolved_appearance.is_some(),
            "A completed install plan must have a committed appearance"
        );
        Ok(Some(record))
    }

    /// Atomically replace the record and fsync it before any provisioning
    /// worker is allowed to run.  A torn or missing record is never treated as
    /// permission to invent a replacement plan.
    pub fn write_atomic(&self, path: &Path) -> anyhow::Result<()> {
        self.plan.validate()?;
        let existing = Self::read(path)?;
        match existing.as_ref() {
            Some(existing) => {
                anyhow::ensure!(
                    existing.plan == self.plan,
                    "An accepted install plan cannot be replaced"
                );
                anyhow::ensure!(
                    existing.resolved_appearance == self.resolved_appearance
                        || (existing.resolved_appearance.is_none()
                            && self.resolved_appearance.is_some()
                            && self.plan.appearance == AppearanceChoice::System
                            && existing.state == InstallPlanState::InProgress
                            && self.state == InstallPlanState::InProgress),
                    "The persisted appearance resolution cannot be changed or cleared"
                );
                anyhow::ensure!(
                    valid_state_transition(existing.state, self.state),
                    "Invalid persisted install-plan state transition: {:?} -> {:?}",
                    existing.state,
                    self.state
                );
            }
            None => anyhow::ensure!(
                self.state == InstallPlanState::InProgress,
                "A persisted install plan must begin in progress"
            ),
        }
        let parent = path
            .parent()
            .context("Persisted install plan has no parent directory")?;
        fs::create_dir_all(parent).context("Could not create install plan directory")?;
        let bytes =
            serde_json::to_vec(self).context("Could not serialize persisted install plan")?;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary = parent.join(format!(
            ".{}-{}-{nonce}.tmp",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("install-plan"),
            process::id()
        ));
        let write_result = (|| -> anyhow::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .context("Could not create staged install plan")?;
            file.write_all(&bytes)
                .context("Could not write staged install plan")?;
            file.sync_all()
                .context("Could not sync staged install plan")?;
            drop(file);
            if existing.is_some() {
                fs::rename(&temporary, path).context("Could not replace install plan")?;
            } else {
                // The first accepted plan must never be replaced by a racing
                // Begin request. Linux/Android commit it with renameat2's
                // atomic RENAME_NOREPLACE flag. Android app-data filesystems
                // may deny hard links even between files owned by the app.
                match commit_initial_plan_without_replacement(&temporary, path) {
                    Ok(()) => {
                        // renameat2 consumes the staged path. The portable
                        // hard-link fallback removes it inside the helper.
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        let concurrent = Self::read(path)?.context(
                            "A competing first-run plan disappeared before it could be read",
                        )?;
                        anyhow::ensure!(
                            concurrent.plan == self.plan
                                && concurrent.state == InstallPlanState::InProgress
                                && self.state == InstallPlanState::InProgress,
                            "A different or non-active first-run plan won the acceptance race"
                        );
                        fs::remove_file(&temporary)
                            .context("Could not remove redundant staged install plan")?;
                    }
                    Err(error) => {
                        return Err(error)
                            .context("Could not commit initial install plan without replacement");
                    }
                }
            }
            sync_directory(parent).context("Could not sync install plan directory")?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        write_result
    }
}

fn commit_initial_plan_with_permission_fallback<F>(
    temporary: &Path,
    destination: &Path,
    attempt_no_replace: F,
) -> io::Result<()>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    // Android can deny renameat2(RENAME_NOREPLACE) in app-private storage even
    // though a same-directory rename is allowed. Serialize this process's plan
    // writers and recheck the target before the ordinary atomic rename fallback.
    let _commit_guard = INITIAL_PLAN_COMMIT_LOCK
        .lock()
        .map_err(|_| io::Error::other("initial plan commit lock is poisoned"))?;
    match attempt_no_replace(temporary, destination) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match fs::symlink_metadata(destination) {
                Ok(_) => Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "persisted install plan already exists",
                )),
                Err(metadata_error) if metadata_error.kind() == io::ErrorKind::NotFound => {
                    fs::rename(temporary, destination)
                }
                Err(metadata_error) => Err(metadata_error),
            }
        }
        result => result,
    }
}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn commit_initial_plan_without_replacement(temporary: &Path, destination: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    commit_initial_plan_with_permission_fallback(
        temporary,
        destination,
        |temporary, destination| {
            let temporary = CString::new(temporary.as_os_str().as_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "staged path contains NUL")
            })?;
            let destination = CString::new(destination.as_os_str().as_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "destination path contains NUL")
            })?;
            // Use syscall rather than the API-30 bionic wrapper so the native library
            // remains loadable on older Android releases supported by the app. Linux
            // has exposed renameat2(RENAME_NOREPLACE) since kernel 3.15.
            let result = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    libc::AT_FDCWD,
                    temporary.as_ptr(),
                    libc::AT_FDCWD,
                    destination.as_ptr(),
                    libc::RENAME_NOREPLACE as libc::c_uint,
                )
            };
            if result == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        },
    )
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn commit_initial_plan_without_replacement(temporary: &Path, destination: &Path) -> io::Result<()> {
    // Platforms without renameat2 retain the previous atomic no-replace
    // behavior. The Linux/Android runtime path deliberately prefers renaming
    // because app-private filesystems may reject hard links.
    commit_initial_plan_with_permission_fallback(
        temporary,
        destination,
        |temporary, destination| {
            fs::hard_link(temporary, destination)?;
            fs::remove_file(temporary)
        },
    )
}

const fn valid_state_transition(from: InstallPlanState, to: InstallPlanState) -> bool {
    matches!(
        (from, to),
        (InstallPlanState::InProgress, InstallPlanState::InProgress)
            | (InstallPlanState::InProgress, InstallPlanState::Failed)
            | (InstallPlanState::InProgress, InstallPlanState::Complete)
            | (InstallPlanState::Failed, InstallPlanState::Failed)
            | (InstallPlanState::Failed, InstallPlanState::InProgress)
            | (InstallPlanState::Complete, InstallPlanState::Complete)
    )
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_PLAN: &str = r#"{
        "version":1,
        "appearance":"system",
        "committedAppearance":"dark",
        "interfaceSize":"balanced",
        "densityDpi":320,
        "logicalWidthPx":2560,
        "logicalHeightPx":1600,
        "selectedAppIds":["gimp","libreoffice","vlc"]
    }"#;

    #[test]
    fn valid_plan_is_canonical_and_maps_only_allowlisted_packages() {
        let plan = InstallPlan::from_json(VALID_PLAN).unwrap();
        assert_eq!(plan.device_baseline_scale(), 2.0);
        assert_eq!(
            plan.selected_packages().collect::<Vec<_>>(),
            vec!["gimp", "libreoffice", "vlc"]
        );
        assert_eq!(
            plan.selected_apps()
                .iter()
                .map(|app| app.desktop_file_id())
                .collect::<Vec<_>>(),
            vec![
                "gimp.desktop",
                "libreoffice-startcenter.desktop",
                "vlc.desktop"
            ]
        );
        assert_eq!(
            plan.selected_apps()
                .iter()
                .copied()
                .map(OptionalApp::plasma_launcher_url)
                .collect::<Vec<_>>(),
            vec![
                "applications:gimp.desktop",
                "applications:libreoffice-startcenter.desktop",
                "applications:vlc.desktop"
            ]
        );
        assert_eq!(
            plan.fingerprint().unwrap(),
            InstallPlan::from_json(&plan.canonical_json().unwrap())
                .unwrap()
                .fingerprint()
                .unwrap()
        );
        assert_eq!(plan.initial_output_scale_string(), "2");
    }

    #[test]
    fn optional_apps_have_fixed_debian_desktop_entries() {
        let apps = [
            (OptionalApp::Chatgpt, "chatgpt", "chatgpt.desktop"),
            (
                OptionalApp::Claude,
                "claude",
                "com.anthropic.Claude.desktop",
            ),
            (OptionalApp::Gimp, "gimp", "gimp.desktop"),
            (
                OptionalApp::Inkscape,
                "inkscape",
                "org.inkscape.Inkscape.desktop",
            ),
            (OptionalApp::Krita, "krita", "org.kde.krita.desktop"),
            (
                OptionalApp::Libreoffice,
                "libreoffice",
                "libreoffice-startcenter.desktop",
            ),
            (OptionalApp::Steam, "steam", "portal-steam.desktop"),
            (
                OptionalApp::Thunderbird,
                "thunderbird",
                "thunderbird.desktop",
            ),
            (OptionalApp::Vlc, "vlc", "vlc.desktop"),
        ];
        for (app, id, desktop_file) in apps {
            assert_eq!(app.id(), id);
            assert_eq!(app.desktop_file_id(), desktop_file);
            assert_eq!(
                app.plasma_launcher_url(),
                format!("applications:{desktop_file}")
            );
        }
        for app in [
            OptionalApp::Chatgpt,
            OptionalApp::Claude,
            OptionalApp::Gimp,
            OptionalApp::Inkscape,
            OptionalApp::Krita,
            OptionalApp::Libreoffice,
            OptionalApp::Thunderbird,
            OptionalApp::Vlc,
        ] {
            // The app's own package and nothing Portal chooses on top.
            assert_eq!(app.required_packages()[0], app.package_name().unwrap());
            if app != OptionalApp::Libreoffice {
                assert_eq!(app.required_packages().len(), 1, "{app:?}");
            }
        }
        assert_eq!(OptionalApp::Steam.package_name(), None);
        assert_eq!(OptionalApp::Steam.requirement(), AppRequirement::GpuGaming);
    }

    #[test]
    fn catalog_lists_every_app_once_and_matches_the_shared_fixture() {
        let mut ids = OptionalApp::ALL
            .iter()
            .map(|app| app.id())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), OptionalApp::ALL.len());
        for app in OptionalApp::ALL {
            assert_eq!(OptionalApp::from_id(app.id()), Some(app));
            assert_eq!(
                serde_json::to_string(&app).unwrap(),
                format!("\"{}\"", app.id())
            );
        }
        assert_eq!(OptionalApp::from_id("kate"), None);
        // Kotlin's and the guest helper's tests read this file, so the three
        // copies of the app list cannot drift apart.
        let fixture = include_str!("../../tests/fixtures/optional-app-catalog.tsv");
        assert_eq!(
            optional_app_catalog(crate::core::distro::GuestDistro::Debian13, |_| None),
            fixture.strip_suffix('\n').unwrap_or(fixture)
        );
        let catalog = optional_app_catalog(crate::core::distro::GuestDistro::ArchArm, |app| {
            (app == OptionalApp::Steam).then(|| "Needs\tGPU".to_owned())
        });
        assert!(catalog.lines().last().unwrap().ends_with("\tNeeds GPU"));
        assert!(catalog.starts_with("claude\tClaude\tCommunity Arch build\t"));
        assert!(catalog.lines().all(|line| line.split('\t').count() == 7));
        let omarchy = optional_app_catalog(crate::core::distro::GuestDistro::Omarchy, |_| None);
        let omarchy_lines: Vec<_> = omarchy.lines().collect();
        assert_eq!(omarchy_lines.len(), 1);
        assert!(omarchy_lines[0].starts_with("steam\tSteam\t"));
        assert_eq!(omarchy_lines[0].split('\t').count(), 7);
    }

    #[test]
    fn steam_is_an_allowlisted_choice_without_a_debian_package() {
        let plan = InstallPlan::from_json(
            &VALID_PLAN.replace("[\"gimp\",\"libreoffice\",\"vlc\"]", "[\"gimp\",\"steam\"]"),
        )
        .unwrap();
        assert_eq!(
            plan.selected_apps(),
            &[OptionalApp::Gimp, OptionalApp::Steam]
        );
        assert_eq!(plan.selected_packages().collect::<Vec<_>>(), vec!["gimp"]);
    }

    #[test]
    fn official_claude_is_a_canonical_optional_choice() {
        let plan = InstallPlan::from_json(&VALID_PLAN.replace(
            "[\"gimp\",\"libreoffice\",\"vlc\"]",
            "[\"chatgpt\",\"claude\",\"gimp\"]",
        ))
        .unwrap();
        assert_eq!(
            plan.selected_apps(),
            &[OptionalApp::Chatgpt, OptionalApp::Claude, OptionalApp::Gimp]
        );
        assert_eq!(
            plan.selected_packages().collect::<Vec<_>>(),
            vec!["chatgpt", "claude-desktop", "gimp"]
        );
    }

    #[test]
    fn official_chatgpt_is_a_canonical_optional_choice() {
        let plan = InstallPlan::from_json(&VALID_PLAN.replace(
            "[\"gimp\",\"libreoffice\",\"vlc\"]",
            "[\"chatgpt\",\"gimp\",\"libreoffice\",\"vlc\"]",
        ))
        .unwrap();
        assert_eq!(plan.selected_apps()[0], OptionalApp::Chatgpt);
        assert_eq!(OptionalApp::Chatgpt.required_packages(), &["chatgpt"]);
        assert_eq!(
            plan.selected_packages().collect::<Vec<_>>(),
            vec!["chatgpt", "gimp", "libreoffice", "vlc"]
        );
    }

    fn valid_setup_proof(plan: &InstallPlan, attempt_id: &str, widget_ids: &str) -> String {
        setup_proof_for(plan, plan.selected_apps(), attempt_id, widget_ids)
    }

    fn setup_proof_for(
        plan: &InstallPlan,
        launcher_apps: &[OptionalApp],
        attempt_id: &str,
        widget_ids: &str,
    ) -> String {
        let app_ids = launcher_apps
            .iter()
            .map(|app| app.id())
            .collect::<Vec<_>>()
            .join(",");
        let launchers = launcher_apps
            .iter()
            .copied()
            .map(OptionalApp::plasma_launcher_url)
            .collect::<Vec<_>>()
            .join(",");
        let scale = plan.initial_output_scale_string();
        format!(
            "version=2\nfingerprint={}\nattempt_id={attempt_id}\nappearance=dark\nscale={scale}\napp_ids={app_ids}\nlauncher_urls={launchers}\nwidget_ids={widget_ids}\noutput_id=1\nobserved_scale={scale}\n",
            plan.fingerprint().unwrap()
        )
    }

    #[test]
    fn initial_setup_proof_accepts_only_this_attempt_and_selected_panel_launchers() {
        let plan = InstallPlan::from_json(VALID_PLAN).unwrap();
        let proof = valid_setup_proof(&plan, "12-34", "3,4");
        assert_eq!(
            validate_initial_setup_proof(
                &proof,
                &plan,
                plan.selected_apps(),
                AppliedAppearance::Dark,
                "12-34"
            )
            .unwrap(),
            (1, 2.0)
        );

        for rejected in [
            proof.replace("attempt_id=12-34", "attempt_id=12-35"),
            proof.replace(&plan.fingerprint().unwrap(), &"0".repeat(64)),
            proof.replace("app_ids=gimp,libreoffice,vlc", "app_ids=gimp,vlc"),
            proof.replace(
                "applications:libreoffice-startcenter.desktop",
                "applications:thunderbird.desktop",
            ),
            proof.replace("widget_ids=3,4", "widget_ids=3,3"),
            proof.replace("widget_ids=3,4", "widget_ids=0"),
            proof.replace("widget_ids=3,4", "widget_ids=bad"),
            proof.replace("widget_ids=3,4", "widget_ids=+3"),
            proof.replace("widget_ids=3,4", "widget_ids=3, 4"),
            proof.replace("observed_scale=2", "observed_scale=2.5"),
            proof.replace("output_id=1", "output_id=0"),
            proof.replace("output_id=1", "output_id=+1"),
            proof.replace("version=2\n", ""),
            format!("{proof}unexpected=true\n"),
            format!("{proof}attempt_id=12-34\n"),
        ] {
            assert!(
                validate_initial_setup_proof(
                    &rejected,
                    &plan,
                    plan.selected_apps(),
                    AppliedAppearance::Dark,
                    "12-34"
                )
                .is_err(),
                "unexpectedly accepted proof:\n{rejected}"
            );
        }
    }

    #[test]
    fn empty_app_plan_still_requires_a_baseline_panel_launcher_proof() {
        let plan_json = VALID_PLAN.replace("[\"gimp\",\"libreoffice\",\"vlc\"]", "[]");
        let plan = InstallPlan::from_json(&plan_json).unwrap();
        let proof = valid_setup_proof(&plan, "55-66", "3");
        assert!(validate_initial_setup_proof(
            &proof,
            &plan,
            plan.selected_apps(),
            AppliedAppearance::Dark,
            "55-66"
        )
        .is_ok());
        let missing_widget = proof.replace("widget_ids=3\n", "widget_ids=\n");
        assert!(validate_initial_setup_proof(
            &missing_widget,
            &plan,
            plan.selected_apps(),
            AppliedAppearance::Dark,
            "55-66"
        )
        .is_err());
        assert!(validate_initial_setup_proof_for_shell(
            &missing_widget,
            &plan,
            plan.selected_apps(),
            AppliedAppearance::Dark,
            "55-66",
            crate::core::distro::GuestDistro::ArchArm,
            false,
        )
        .is_ok());
    }

    #[test]
    fn initial_setup_proof_pins_only_the_apps_this_attempt_could_install() {
        // Setup handed LibreOffice to the app manager after its install
        // failed: the first session pins the other two and still closes.
        let plan = InstallPlan::from_json(VALID_PLAN).unwrap();
        let installed = [OptionalApp::Gimp, OptionalApp::Vlc];
        let proof = setup_proof_for(&plan, &installed, "77-88", "3");
        assert!(validate_initial_setup_proof(
            &proof,
            &plan,
            &installed,
            AppliedAppearance::Dark,
            "77-88"
        )
        .is_ok());
        // The proof must match this attempt's launcher list exactly.
        assert!(validate_initial_setup_proof(
            &proof,
            &plan,
            plan.selected_apps(),
            AppliedAppearance::Dark,
            "77-88"
        )
        .is_err());
        // An app the user never selected can never be pinned.
        let unselected = [OptionalApp::Gimp, OptionalApp::Thunderbird];
        let proof = setup_proof_for(&plan, &unselected, "77-88", "3");
        assert!(validate_initial_setup_proof(
            &proof,
            &plan,
            &unselected,
            AppliedAppearance::Dark,
            "77-88"
        )
        .is_err());
    }

    #[test]
    fn interface_scales_are_device_relative_and_strictly_ordered() {
        for density_dpi in [120, 320, 640] {
            let compact = InstallPlan::from_json(
                &VALID_PLAN
                    .replace(
                        "\"densityDpi\":320",
                        &format!("\"densityDpi\":{density_dpi}"),
                    )
                    .replace(
                        "\"interfaceSize\":\"balanced\"",
                        "\"interfaceSize\":\"compact\"",
                    ),
            )
            .unwrap();
            let balanced = InstallPlan::from_json(&VALID_PLAN.replace(
                "\"densityDpi\":320",
                &format!("\"densityDpi\":{density_dpi}"),
            ))
            .unwrap();
            let large = InstallPlan::from_json(
                &VALID_PLAN
                    .replace(
                        "\"densityDpi\":320",
                        &format!("\"densityDpi\":{density_dpi}"),
                    )
                    .replace(
                        "\"interfaceSize\":\"balanced\"",
                        "\"interfaceSize\":\"large\"",
                    ),
            )
            .unwrap();
            assert!(compact.initial_output_scale() < balanced.initial_output_scale());
            assert!(balanced.initial_output_scale() < large.initial_output_scale());
            // 1600 px on the short side allows up to 400 dpi before the cap.
            assert_eq!(
                balanced.initial_output_scale(),
                f64::from(density_dpi.min(400)) / 160.0
            );
        }
    }

    #[test]
    fn scales_never_sit_on_a_kwin_rounding_boundary() {
        // Every density and size must land on a 1/120 step, so the guest
        // helper, KWin and the proof check all round it the same way.
        for density_dpi in 72..=MAX_INSTALL_DENSITY_DPI {
            for size in ["compact", "balanced", "large"] {
                let plan = InstallPlan::from_json(
                    &VALID_PLAN
                        .replace(
                            "\"densityDpi\":320",
                            &format!("\"densityDpi\":{density_dpi}"),
                        )
                        .replace("\"logicalWidthPx\":2560", "\"logicalWidthPx\":8192")
                        .replace("\"logicalHeightPx\":1600", "\"logicalHeightPx\":8192")
                        .replace(
                            "\"interfaceSize\":\"balanced\"",
                            &format!("\"interfaceSize\":\"{size}\""),
                        ),
                )
                .unwrap();
                let steps = plan.initial_output_scale() * 120.0;
                assert!((steps - steps.round()).abs() < 1e-9, "{density_dpi} {size}");
                let sent: f64 = plan.initial_output_scale_string().parse().unwrap();
                assert!(
                    ((sent * 120.0) - steps.round()).abs() < 0.01,
                    "{density_dpi} {size}: {sent} is not safely on a KWin step"
                );
                assert!(plan.initial_output_scale() <= 5.0);
            }
        }
    }

    #[test]
    fn dense_phones_keep_a_usable_logical_width() {
        // 1272x2772 at 560 dpi (a 6.8" phone): Android's own 3.5 would leave
        // 363 logical pixels; the cap leaves 640.
        let phone = InstallPlan::from_json(
            &VALID_PLAN
                .replace("\"densityDpi\":320", "\"densityDpi\":560")
                .replace("\"logicalWidthPx\":2560", "\"logicalWidthPx\":1272")
                .replace("\"logicalHeightPx\":1600", "\"logicalHeightPx\":2772"),
        )
        .unwrap();
        assert_eq!(phone.initial_output_scale_string(), "1.99167");
        assert!(1272.0 / phone.initial_output_scale() >= 638.0);
        // The same phone held sideways gets the same scale.
        let sideways = InstallPlan::from_json(
            &VALID_PLAN
                .replace("\"densityDpi\":320", "\"densityDpi\":560")
                .replace("\"logicalWidthPx\":2560", "\"logicalWidthPx\":2772")
                .replace("\"logicalHeightPx\":1600", "\"logicalHeightPx\":1272"),
        )
        .unwrap();
        assert_eq!(sideways.initial_output_scale_string(), "1.99167");
        // A tablet is untouched: 2400 px at 420 dpi keeps Android's 2.625.
        let tablet = InstallPlan::from_json(
            &VALID_PLAN
                .replace("\"densityDpi\":320", "\"densityDpi\":420")
                .replace("\"logicalWidthPx\":2560", "\"logicalWidthPx\":2400")
                .replace("\"logicalHeightPx\":1600", "\"logicalHeightPx\":3392"),
        )
        .unwrap();
        assert_eq!(tablet.initial_output_scale_string(), "2.625");
    }

    #[test]
    fn rejects_unknown_unsorted_and_inconsistent_choices() {
        assert!(
            InstallPlan::from_json(&VALID_PLAN.replace("\"vlc\"]", "\"vlc\",\"kate\"]")).is_err()
        );
        assert!(InstallPlan::from_json(
            &VALID_PLAN.replace("[\"gimp\",\"libreoffice\",\"vlc\"]", "[\"vlc\",\"gimp\"]")
        )
        .is_err());
        assert!(InstallPlan::from_json(
            &VALID_PLAN
                .replace("\"appearance\":\"system\"", "\"appearance\":\"dark\"")
                .replace(
                    "\"committedAppearance\":\"dark\"",
                    "\"committedAppearance\":\"light\""
                )
        )
        .is_err());
        assert!(InstallPlan::from_json(
            &VALID_PLAN.replace("\"densityDpi\":320", "\"densityDpi\":696")
        )
        .is_err());
    }

    #[test]
    fn durable_record_round_trips_state_and_plan() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(INSTALL_PLAN_FILE);
        let plan = InstallPlan::from_json(VALID_PLAN).unwrap();
        let pending = PersistedInstallPlan::new(InstallPlanState::InProgress, plan).unwrap();
        pending.write_atomic(&path).unwrap();
        assert_eq!(
            PersistedInstallPlan::read(&path).unwrap(),
            Some(pending.clone())
        );
        let resolved = pending
            .with_resolved_appearance(AppliedAppearance::Light)
            .unwrap();
        assert_eq!(resolved.plan(), pending.plan());
        assert_eq!(
            resolved.plan().fingerprint().unwrap(),
            pending.plan().fingerprint().unwrap()
        );
        resolved.write_atomic(&path).unwrap();
        assert_eq!(
            PersistedInstallPlan::read(&path).unwrap(),
            Some(resolved.clone())
        );
        let failed = resolved.with_state(InstallPlanState::Failed);
        failed.write_atomic(&path).unwrap();
        assert_eq!(PersistedInstallPlan::read(&path).unwrap(), Some(failed));
    }

    #[test]
    fn initial_atomic_commit_never_replaces_an_existing_destination() {
        let directory = tempfile::tempdir().unwrap();
        let temporary = directory.path().join("staged-plan.tmp");
        let destination = directory.path().join(INSTALL_PLAN_FILE);
        fs::write(&temporary, b"new-plan").unwrap();
        fs::write(&destination, b"accepted-plan").unwrap();

        let error = commit_initial_plan_without_replacement(&temporary, &destination).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&destination).unwrap(), b"accepted-plan");
        assert_eq!(fs::read(&temporary).unwrap(), b"new-plan");
    }

    #[test]
    fn initial_plan_commit_falls_back_to_atomic_rename_when_no_replace_is_denied() {
        let directory = tempfile::tempdir().unwrap();
        let temporary = directory.path().join("staged-plan.tmp");
        let destination = directory.path().join(INSTALL_PLAN_FILE);
        fs::write(&temporary, b"accepted-plan").unwrap();

        commit_initial_plan_with_permission_fallback(&temporary, &destination, |_, _| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated Android renameat2 denial",
            ))
        })
        .unwrap();

        assert_eq!(fs::read(&destination).unwrap(), b"accepted-plan");
        assert!(!temporary.exists());
    }

    #[test]
    fn permission_fallback_never_replaces_an_existing_plan() {
        let directory = tempfile::tempdir().unwrap();
        let temporary = directory.path().join("staged-plan.tmp");
        let destination = directory.path().join(INSTALL_PLAN_FILE);
        fs::write(&temporary, b"new-plan").unwrap();
        fs::write(&destination, b"accepted-plan").unwrap();

        let error =
            commit_initial_plan_with_permission_fallback(&temporary, &destination, |_, _| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated Android renameat2 denial",
                ))
            })
            .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&destination).unwrap(), b"accepted-plan");
        assert_eq!(fs::read(&temporary).unwrap(), b"new-plan");
    }

    #[test]
    fn durable_plan_cannot_be_replaced_or_resurrected_after_completion() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(INSTALL_PLAN_FILE);
        let plan = InstallPlan::from_json(VALID_PLAN).unwrap();
        PersistedInstallPlan::new(InstallPlanState::InProgress, plan.clone())
            .unwrap()
            .write_atomic(&path)
            .unwrap();
        PersistedInstallPlan::new(InstallPlanState::Complete, plan.clone())
            .unwrap()
            .write_atomic(&path)
            .unwrap();

        let replacement =
            InstallPlan::from_json(&VALID_PLAN.replace("\"densityDpi\":320", "\"densityDpi\":321"))
                .unwrap();
        assert!(
            PersistedInstallPlan::new(InstallPlanState::InProgress, replacement)
                .unwrap()
                .write_atomic(&path)
                .is_err()
        );
        assert!(
            PersistedInstallPlan::new(InstallPlanState::InProgress, plan)
                .unwrap()
                .write_atomic(&path)
                .is_err()
        );
    }

    #[test]
    fn arch_thunderbird_uses_reverse_dns_desktop_entry_in_proofs() {
        let distro = crate::core::distro::GuestDistro::ArchArm;
        assert_eq!(
            OptionalApp::Thunderbird.desktop_file_id_for(distro),
            "org.mozilla.Thunderbird.desktop"
        );
        assert_eq!(
            OptionalApp::Thunderbird
                .desktop_file_id_for(crate::core::distro::GuestDistro::Debian13),
            "thunderbird.desktop"
        );
        let plan_json = VALID_PLAN.replace(
            "\"selectedAppIds\":[\"gimp\",\"libreoffice\",\"vlc\"]",
            "\"selectedAppIds\":[\"gimp\",\"thunderbird\"]",
        );
        let plan = InstallPlan::from_json(&plan_json).unwrap();
        let proof = format!(
            "version=2\n\
             fingerprint={}\n\
             attempt_id=99-100\n\
             appearance=dark\n\
             scale={}\n\
             app_ids=gimp,thunderbird\n\
             launcher_urls=applications:gimp.desktop,applications:org.mozilla.Thunderbird.desktop\n\
             widget_ids=3\n\
             output_id=1\n\
             observed_scale={}\n",
            plan.fingerprint().unwrap(),
            plan.initial_output_scale_string(),
            plan.initial_output_scale_string(),
        );
        assert!(validate_initial_setup_proof_for(
            &proof,
            &plan,
            plan.selected_apps(),
            AppliedAppearance::Dark,
            "99-100",
            distro,
        )
        .is_ok());
        assert!(validate_initial_setup_proof(
            &proof,
            &plan,
            plan.selected_apps(),
            AppliedAppearance::Dark,
            "99-100",
        )
        .is_err());
    }
}
