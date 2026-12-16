use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::Write,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Render at the Android surface's native resolution; KDE UI scale is independent.
pub const DESKTOP_RENDER_LINEAR_SCALE: f64 = 1.0;

#[cfg(all(not(test), feature = "portal-debug"))]
pub const APP_FILES_ROOT: &str = "/data/data/app.polarbear/files";
#[cfg(all(not(test), not(feature = "portal-debug")))]
pub const APP_FILES_ROOT: &str = "/data/data/app.polarbear.portal/files";
#[cfg(test)]
pub const APP_FILES_ROOT: &str = "/data/local/tmp";

/// The directory of the workspace this process runs (`core::workspaces`):
/// the app files directory itself for `main`, which every install had
/// before workspaces existed.
pub fn workspace_dir() -> std::path::PathBuf {
    crate::core::workspaces::active_dir(std::path::Path::new(APP_FILES_ROOT))
}

/// The distribution of the workspace this process runs.
pub fn active_distro() -> crate::core::distro::GuestDistro {
    crate::core::workspaces::active_distro()
}

/// The rootfs of the workspace this process runs.
pub fn rootfs() -> std::path::PathBuf {
    workspace_dir().join(crate::core::workspaces::ROOTFS_DIR)
}

/// Whether Android gave Portal the app data directory its paths are built on.
///
/// `APP_FILES_ROOT`, the rootfs and the guest's host-path aliases are fixed at
/// `/data/data/<package>/files`, which is the primary Android user's storage
/// (`/data/user/0` links to `/data/data`). A secondary user, work profile or
/// Private Space gets `/data/user/<id>/<package>/files` instead and cannot
/// reach the fixed paths. `files_dir` is Android's `Context.getFilesDir()`.
pub fn runs_in_primary_profile(
    files_dir: &std::path::Path,
    app_files_root: &std::path::Path,
) -> bool {
    match (
        fs::canonicalize(files_dir),
        fs::canonicalize(app_files_root),
    ) {
        (Ok(actual), Ok(expected)) => actual == expected,
        // The fixed root is unreadable from another profile. Without a
        // canonical path, only an exact match counts.
        _ => files_dir == app_files_root,
    }
}

pub const WAYLAND_SOCKET_NAME: &str = "wayland-0";
pub const DESKTOP_USER: &str = "desktop";
pub const DESKTOP_RUNTIME_DIR: &str = "/run/user/1000";

/// PipeWire runtime path as seen from inside the proot guest.
pub const PIPEWIRE_GUEST_RUNTIME_DIR: &str = "/tmp";

/// PipeWire-Pulse socket as seen from inside the proot guest.
pub const PULSE_GUEST_SERVER: &str = "unix:/tmp/pulse/native";

/// Make sure the config keys are all lowercase, and config values are single-line. Use \n for multi-line config values if needed
/// If a key exists multiple time, the first entry is applied
/// If a `try_` config exsists multiple time, the last entry is applied
/// But in general, it is **invalid** to have duplicated config keys inside a TOML file
pub const CONFIG_FILE: &str = "/etc/localdesktop/localdesktop.toml";

#[derive(Debug, Serialize, Deserialize, Default, Clone)]
pub struct LocalConfig {
    #[serde(default)]
    pub user: UserConfig,

    /// What happens if we don't assign this `#[serde(default)]` attribute?
    /// The answer: If the user omits the `[command]` group, the WHOLE config fails to parse
    /// => The default `[user]` group is applied (with `username=root`) even if the `[user]` settings are completely valid.
    /// => So make sure that every config group has a `#[serde(default)]` attribute to avoid invalid sections breaking unrelated parts of the config.
    #[serde(default)]
    pub command: CommandConfig,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UserConfig {
    pub username: String,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            username: DESKTOP_USER.to_string(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct CommandConfig {
    #[serde(default = "default_check")]
    pub check: String,
    #[serde(default = "default_install")]
    pub install: String,
    #[serde(default = "default_launch")]
    pub launch: String,
}

fn default_check() -> String {
    default_check_for(active_distro())
}

pub fn default_check_for(distro: crate::core::distro::GuestDistro) -> String {
    match distro {
        crate::core::distro::GuestDistro::Debian13 => {
            "dpkg-query -W plasma-desktop kwin-wayland kscreen dolphin konsole".to_string()
        }
        crate::core::distro::GuestDistro::ArchArm => {
            "pacman -Q plasma-desktop kwin kscreen dolphin konsole".to_string()
        }
        crate::core::distro::GuestDistro::Omarchy => {
            "pacman -Q omarchy omarchy-settings hyprland quickshell".to_string()
        }
    }
}

fn default_install() -> String {
    // The desktop is installed at release time. Never assemble it on the device.
    "true".to_string()
}
/// Direct the desktop session to the compositor and the host PipeWire socket.
fn default_launch() -> String {
    format!("export PIPEWIRE_RUNTIME_DIR={PIPEWIRE_GUEST_RUNTIME_DIR} PULSE_SERVER={PULSE_GUEST_SERVER}; XDG_RUNTIME_DIR={DESKTOP_RUNTIME_DIR} WAYLAND_DISPLAY=/tmp/wayland-0 XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE /usr/local/bin/startplasma-localdesktop 2>&1")
        .to_string()
}

impl Default for CommandConfig {
    fn default() -> Self {
        Self {
            check: default_check(),
            install: default_install(),
            launch: default_launch(),
        }
    }
}

/// This function does 2 major tasks:
/// - Read config from `CONFIG_FILE`, and override configs with their `try_*` versions, and return the configs line by line
/// - Write back to the config file, with `try_*` configs commented out
///
/// **Important**: As each call to this function will comment out the `try_*` config, it is **non-idempotent**.
fn process_config_file(full_config_path: String) -> Vec<String> {
    let mut write_back_lines: Vec<String> = vec![];
    let mut effective_config: Vec<String> = vec![];

    if let Ok(content) = fs::read_to_string(&full_config_path) {
        for line in content.lines() {
            let trimmed = line.trim();

            if let Some((key, value)) = trimmed.split_once('=') {
                let key = key.trim();
                let value = value.trim();

                if key.starts_with("try_") {
                    // Comment out the `try_*` configs
                    write_back_lines.push(format!("# {}", trimmed));

                    // Prefer the `try_*` configs
                    let actual_key = key.trim_start_matches("try_");
                    if let Some(line_index) = effective_config
                        .iter()
                        .position(|line| line.starts_with(&format!("{}=", actual_key)))
                    {
                        // Config exists, overriding
                        effective_config[line_index] = format!("{}={}", actual_key, value);
                    } else {
                        // Config does not exist, appending
                        effective_config.push(format!("{}={}", actual_key, value));
                        // Make sure there are no spaces around = so that the check existing key logic works
                    }
                } else {
                    // Keep the config as is
                    write_back_lines.push(trimmed.to_string());

                    if effective_config
                        .iter()
                        .any(|line| line.starts_with(&format!("{}=", key)))
                    {
                        // If already overridden by try_ version, skip inserting
                    } else {
                        // Config does not exist, appending
                        effective_config.push(format!("{}={}", key, value)); // Make sure there are no spaces around = so that the check existing key logic works
                    }
                }
            } else {
                // Keep the line as is
                write_back_lines.push(trimmed.to_string());
                effective_config.push(trimmed.to_string());
            }
        }

        // Rewrite config with try_* lines commented out
        let _ = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&full_config_path)
            .and_then(|mut file| {
                for line in &write_back_lines {
                    writeln!(file, "{}", line)?;
                }
                Ok(())
            });
    }

    // Convert effective config back to lines
    effective_config
}

pub fn parse_config(full_config_path: String) -> LocalConfig {
    let lines = process_config_file(full_config_path);
    let content = lines.join("\n");
    if let Ok(mut config) = toml::from_str::<LocalConfig>(&content) {
        // Migrate only the legacy built-in XFCE launch path. User-defined sessions that do not
        // reference the legacy wrapper remain untouched.
        if config.command.launch.contains("startxfce4-localdesktop") {
            config.command = CommandConfig::default();
        }
        return config;
    }
    // Config malformed, use the default config and the user can modify it again

    LocalConfig::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[cfg(unix)]
    #[test]
    fn primary_profile_matches_through_the_user_zero_link() {
        let root = tempdir().unwrap();
        let data = root.path().join("data/data/app/files");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(root.path().join("data/user")).unwrap();
        std::os::unix::fs::symlink(
            root.path().join("data/data"),
            root.path().join("data/user/0"),
        )
        .unwrap();
        assert!(runs_in_primary_profile(
            &root.path().join("data/user/0/app/files"),
            &data
        ));
    }

    #[test]
    fn other_profiles_do_not_match() {
        let root = tempdir().unwrap();
        let data = root.path().join("data/data/app/files");
        let secondary = root.path().join("data/user/10/app/files");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&secondary).unwrap();
        assert!(!runs_in_primary_profile(&secondary, &data));
        // Another profile cannot even resolve the fixed root.
        assert!(!runs_in_primary_profile(
            &secondary,
            &root.path().join("missing/app/files")
        ));
    }

    fn with_config_file(content: &str, f: impl Fn(String)) {
        let dir = tempdir().unwrap();
        let base_dir = dir.path().to_str().unwrap();
        let path = format!("{}/etc/localdesktop", base_dir);
        fs::create_dir_all(&path).unwrap();
        let file_path = format!("{}/localdesktop.toml", path);
        fs::write(&file_path, content).unwrap();
        f(file_path)
    }

    #[test]
    fn should_handle_configs_without_try() {
        with_config_file(
            r#"
                [user]
                username = "alice"

                [command]
                check = "check-cmd"
                install = "install-cmd"
                launch = "launch-cmd"
            "#,
            |full_config_path| {
                let config = parse_config(full_config_path);
                assert_eq!(config.user.username, "alice");
                assert_eq!(config.command.check, "check-cmd");
                assert_eq!(config.command.install, "install-cmd");
                assert_eq!(config.command.launch, "launch-cmd");
            },
        );
    }

    #[test]
    fn should_handle_configs_with_try() {
        with_config_file(
            r#"
                [user]
                username = "root"
                try_username = "testuser"

                [command]
                check = "check-cmd"
                try_check = "try-check"
                install = "install-cmd"
                launch = "launch-cmd"
            "#,
            |full_config_path| {
                let config = parse_config(full_config_path);
                assert_eq!(config.user.username, "testuser");
                assert_eq!(config.command.check, "try-check");
                assert_eq!(config.command.install, "install-cmd")
            },
        );
    }

    #[test]
    fn should_comment_out_try_configs() {
        with_config_file(
            r#"
                username = "root"
                try_username = "commented"

                check = "normal"
                try_check = "try"
            "#,
            |full_config_path| {
                let _ = parse_config(full_config_path.clone()); // This triggers rewriting the config file
                let content = fs::read_to_string(full_config_path).unwrap();

                assert!(
                    content.contains("# try_username = \"commented\""),
                    "❌ `try_username` is not commented out after being applied"
                );
                assert!(
                    content.contains("# try_check = \"try\""),
                    "❌ `try_check` is not commented out after being  applied"
                );
            },
        );
    }

    #[test]
    fn defaults_boot_plasma_on_native_wayland() {
        let config = CommandConfig::default();

        assert!(config.check.contains("plasma-desktop"));
        assert!(config.check.contains("kwin"));
        assert!(config.check.contains("kscreen"));
        assert_eq!(config.install, "true");
        assert!(config.launch.contains("startplasma-localdesktop"));
        assert!(config.launch.contains("WAYLAND_DISPLAY=/tmp/wayland-0"));
        assert!(config.launch.contains("XDG_RUNTIME_DIR=/run/user/1000"));
        assert_eq!(UserConfig::default().username, DESKTOP_USER);
        assert!(config.launch.contains("XDG_CURRENT_DESKTOP=KDE"));

        let defaults = format!("{} {} {}", config.check, config.install, config.launch);
        assert!(!defaults.to_ascii_lowercase().contains("xfce"));
        assert!(!defaults.contains("startplasma-x11"));
        assert!(!defaults.contains("DISPLAY=:"));
    }

    #[test]
    fn migrates_legacy_builtin_xfce_commands_in_memory() {
        with_config_file(
            r#"
                [user]
                username = "root"

                [command]
                check = "pacman -Q xfce4-session"
                install = "pacman -S xfce4"
                launch = "XDG_CURRENT_DESKTOP=XFCE /usr/local/bin/startxfce4-localdesktop"
            "#,
            |full_config_path| {
                let config = parse_config(full_config_path);
                assert!(config.command.launch.contains("startplasma-localdesktop"));
                assert!(!config.command.install.contains("xfce"));
            },
        );
    }
}
