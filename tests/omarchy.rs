//! Omarchy workspace policy.

use localdesktop::core::omarchy::{
    pacman_conf_without_filesystem_sandbox, pacman_sandbox_helper, pre_refresh_pacman_hook,
    PACMAN_FILESYSTEM_SANDBOX_OFF,
};

/// Upstream Omarchy 4.6.1's default/pacman/aarch64/pacman-stable.conf.
const STABLE: &str = "\
# See the pacman.conf(5) manpage for option and repository directives
# Arch Linux ARM provides the aarch64 repositories used below.

[options]
Color
ILoveCandy
VerbosePkgLists
HoldPkg = pacman glibc
Architecture = auto
CheckSpace
ParallelDownloads = 5
DownloadUser = alpm

# By default, pacman accepts packages signed by keys that its local keyring
# trusts (see pacman-key and its man page), as well as unsigned packages.
SigLevel = Required DatabaseOptional
LocalFileSigLevel = Optional

# pacman searches repositories in the order defined here. Omarchy comes first,
# as on x86_64, so a package it also publishes is installed from Omarchy.
[omarchy]
Server = https://pkgs.omarchy.org/stable/$arch

[core]
Include = /etc/pacman.d/mirrorlist

[extra]
Include = /etc/pacman.d/mirrorlist

[alarm]
Include = /etc/pacman.d/mirrorlist
# Omarchy's mirror of Arch Linux ARM, over HTTPS since the repository databases
# are unsigned. It keeps Arch Linux ARM's $arch/$repo layout.
Server = https://arm-stable-mirror.omarchy.org/$arch/$repo
";

#[test]
fn adds_the_option_to_the_options_section() {
    let updated = pacman_conf_without_filesystem_sandbox(STABLE).expect("needs the option");
    assert!(updated.starts_with(
        "# See the pacman.conf(5) manpage for option and repository directives\n# Arch Linux ARM provides the aarch64 repositories used below.\n\n[options]\nDisableSandboxFilesystem\nColor\n"
    ));
    // Nothing else changes.
    assert_eq!(
        updated.replacen(&format!("{PACMAN_FILESYSTEM_SANDBOX_OFF}\n"), "", 1),
        STABLE
    );
    assert!(updated.contains("DownloadUser = alpm"));
}

#[test]
fn leaves_a_configured_file_alone() {
    let updated = pacman_conf_without_filesystem_sandbox(STABLE).unwrap();
    assert_eq!(pacman_conf_without_filesystem_sandbox(&updated), None);
    let broader = STABLE.replace("ILoveCandy\n", "ILoveCandy\nDisableSandbox\n");
    assert_eq!(pacman_conf_without_filesystem_sandbox(&broader), None);
    let spaced = STABLE.replace("ILoveCandy\n", "ILoveCandy\n  DisableSandboxFilesystem  \n");
    assert_eq!(pacman_conf_without_filesystem_sandbox(&spaced), None);
}

#[test]
fn ignores_the_option_outside_options_and_in_comments() {
    let commented = STABLE.replace("ILoveCandy\n", "ILoveCandy\n#DisableSandboxFilesystem\n");
    assert!(pacman_conf_without_filesystem_sandbox(&commented).is_some());
    let elsewhere = format!("{STABLE}\n[custom]\nDisableSandboxFilesystem\n");
    assert!(pacman_conf_without_filesystem_sandbox(&elsewhere).is_some());
}

#[test]
fn keeps_crlf_and_needs_an_options_section() {
    let crlf = STABLE.replace('\n', "\r\n");
    let updated = pacman_conf_without_filesystem_sandbox(&crlf).unwrap();
    assert!(updated.contains("[options]\r\nDisableSandboxFilesystem\r\nColor"));
    assert_eq!(
        pacman_conf_without_filesystem_sandbox("[core]\nServer = x\n"),
        None
    );
    assert_eq!(pacman_conf_without_filesystem_sandbox(""), None);
}

#[test]
fn guest_scripts_name_the_option() {
    let helper = pacman_sandbox_helper();
    assert!(helper.starts_with("#!/bin/bash\n"));
    assert!(helper.contains("DisableSandboxFilesystem"));
    assert!(
        pre_refresh_pacman_hook().contains("sudo -n /usr/local/lib/portal/portal-pacman-sandbox")
    );
}
