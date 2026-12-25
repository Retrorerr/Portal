//! Host-testable policy for Omarchy workspaces.
//!
//! An Omarchy workspace is upstream Omarchy's own root filesystem: its
//! repositories, package database, `omarchy update`, channels and migrations
//! are left to Omarchy. Portal changes only what cannot work under Android's
//! rootless runtime; `docs/omarchy.md` lists every such change.

/// The pacman.conf option Portal adds to an Omarchy root.
///
/// pacman 7 confines its download and hook children with Landlock and treats
/// a kernel without Landlock as a fatal sandbox failure. Android kernels are
/// built without it (the `OnePlus` Pad 3's 6.6 GKI has
/// `# CONFIG_SECURITY_LANDLOCK is not set`), so the stock Omarchy
/// pacman.conf cannot download a single package. Only the filesystem half is
/// turned off: the unprivileged download user and the syscall filter stay.
pub const PACMAN_FILESYSTEM_SANDBOX_OFF: &str = "DisableSandboxFilesystem";

/// Omarchy's per-user hook directory that `omarchy-refresh-pacman` runs
/// after it replaces `/etc/pacman.conf` and before its full upgrade. A
/// channel switch rewrites the file from Omarchy's templates, so the option
/// above has to be put back there.
pub const PRE_REFRESH_PACMAN_HOOK_DIR: &str = ".config/omarchy/hooks/pre-refresh-pacman.d";

/// Name of Portal's hook in [`PRE_REFRESH_PACMAN_HOOK_DIR`].
pub const PRE_REFRESH_PACMAN_HOOK: &str = "50-portal-pacman-sandbox";

/// Root helper that applies [`PACMAN_FILESYSTEM_SANDBOX_OFF`] inside the guest.
pub const PACMAN_SANDBOX_HELPER_GUEST: &str = "/usr/local/lib/portal/portal-pacman-sandbox";

/// Returns `conf` with [`PACMAN_FILESYSTEM_SANDBOX_OFF`] in its `[options]`
/// section, or `None` when no change is needed: the option (or the broader
/// `DisableSandbox`) is already set, or there is no `[options]` section to
/// put it in. Everything else, comments and line endings included, is kept.
pub fn pacman_conf_without_filesystem_sandbox(conf: &str) -> Option<String> {
    let mut in_options = false;
    let mut options_header = None;
    let mut offset = 0;
    for line in conf.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_options = trimmed == "[options]";
            if in_options && options_header.is_none() {
                options_header = Some(offset + line.len());
            }
        } else if in_options {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == PACMAN_FILESYSTEM_SANDBOX_OFF || key == "DisableSandbox" {
                return None;
            }
        }
        offset += line.len();
    }
    let insert_at = options_header?;
    let newline = if conf.contains("\r\n") { "\r\n" } else { "\n" };
    let mut updated = String::with_capacity(conf.len() + 64);
    updated.push_str(&conf[..insert_at]);
    if !updated.ends_with('\n') {
        updated.push_str(newline);
    }
    updated.push_str(PACMAN_FILESYSTEM_SANDBOX_OFF);
    updated.push_str(newline);
    updated.push_str(&conf[insert_at..]);
    Some(updated)
}

/// Portal's `pre-refresh-pacman` hook. Omarchy runs it as the desktop user,
/// who has passwordless sudo in a Portal workspace.
pub fn pre_refresh_pacman_hook() -> String {
    format!(
        "#!/bin/bash\n\
         # Installed by Portal. Android kernels have no Landlock, which pacman's\n\
         # filesystem sandbox needs, so put {PACMAN_FILESYSTEM_SANDBOX_OFF} back\n\
         # after Omarchy rewrites /etc/pacman.conf.\n\
         [[ -x {PACMAN_SANDBOX_HELPER_GUEST} ]] || exit 0\n\
         sudo -n {PACMAN_SANDBOX_HELPER_GUEST}\n"
    )
}

/// The root helper behind [`pre_refresh_pacman_hook`]. Idempotent.
pub fn pacman_sandbox_helper() -> String {
    format!(
        "#!/bin/bash\n\
         # Installed by Portal: see pre-refresh-pacman.d/{PRE_REFRESH_PACMAN_HOOK}.\n\
         set -eu\n\
         conf=/etc/pacman.conf\n\
         [[ -f $conf ]] || exit 0\n\
         if sed -n '/^\\[options\\]/,/^\\[/p' \"$conf\" | grep -qE '^[[:space:]]*(DisableSandbox|{PACMAN_FILESYSTEM_SANDBOX_OFF})[[:space:]]*$'; then\n\
         \x20   exit 0\n\
         fi\n\
         sed -i '0,/^\\[options\\]/s//[options]\\n{PACMAN_FILESYSTEM_SANDBOX_OFF}/' \"$conf\"\n"
    )
}
