//! What a failed setup step means for the person watching it: which advice to
//! show, and whether another try can help. Errors that say what they are count
//! first; the text of one is read only for what a Linux command printed.

use std::io;

use super::provisioning::{NotEnoughStorage, WaitingForNetwork};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupFailureKind {
    Network,
    Storage,
    Verification,
    Extraction,
    Graphics,
    Filesystem,
    Stage,
}

#[derive(Clone, Debug)]
pub struct SetupFailure {
    pub stage: String,
    pub kind: SetupFailureKind,
    /// No connection, as opposed to a server that answered badly: worth
    /// waiting out.
    pub offline: bool,
    /// Details for the log and diagnostics; the setup screen never shows them.
    pub diagnostic: String,
    pub user_message: String,
}

fn kind_of(error: &anyhow::Error) -> Option<SetupFailureKind> {
    for cause in error.chain() {
        if cause.is::<NotEnoughStorage>() {
            return Some(SetupFailureKind::Storage);
        }
        if let Some(error) = cause.downcast_ref::<io::Error>() {
            match error.kind() {
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                    return Some(SetupFailureKind::Storage)
                }
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                    return Some(SetupFailureKind::Filesystem)
                }
                _ => {}
            }
        }
    }
    // anyhow keeps a context out of the chain's downcasts.
    (error.downcast_ref::<WaitingForNetwork>().is_some()
        || error
            .chain()
            .any(<dyn std::error::Error + 'static>::is::<reqwest::Error>))
    .then_some(SetupFailureKind::Network)
}

/// A step whose only work is graphics can't fail at anything else.
fn kind_of_stage(name: &str) -> Option<SetupFailureKind> {
    matches!(name, "mesa-kgsl-layer" | "omarchy-gpu").then_some(SetupFailureKind::Graphics)
}

fn kind_of_text(text: &str) -> SetupFailureKind {
    let text = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    // The overlay installer's own verdict, below pacman's download log.
    if has(&["graphics don't match this omarchy yet"]) {
        SetupFailureKind::Graphics
    } else if has(&[
        "no space left",
        "enospc",
        "free disk space",
        "free space in",
    ]) {
        SetupFailureKind::Storage
    // Before archives: download errors quote the URL, whose ".tar.xz" would
    // otherwise read as one that can't be unpacked.
    } else if has(&["error sending request", "dns error", "connection"]) {
        SetupFailureKind::Network
    } else if has(&["plasma"]) {
        // Handoff failures; "start" must not read as "tar" below.
        SetupFailureKind::Stage
    } else if has(&[
        "sha-256",
        "sha256",
        "size mismatch",
        "content-range",
        "verify",
    ]) {
        SetupFailureKind::Verification
    } else if has(&["extract", "archive", ".tar", "tar:", "unsafe runtime"]) {
        SetupFailureKind::Extraction
    } else if has(&["http", "download", "timeout", "dns"]) {
        SetupFailureKind::Network
    } else if has(&["mesa", "kgsl", "gbm"]) {
        SetupFailureKind::Graphics
    } else if has(&["permission", "filesystem", "file system", "failed to"]) {
        SetupFailureKind::Filesystem
    } else {
        SetupFailureKind::Stage
    }
}

fn gigabytes(mib: u64) -> String {
    format!("{:.1} GB", (mib * 1_048_576) as f64 / 1e9)
}

impl SetupFailure {
    /// `system` is what the setup screen calls the Linux system.
    pub fn new(index: usize, name: &str, error: &anyhow::Error, system: &str) -> Self {
        let diagnostic = format!("{error:#}");
        let kind = kind_of(error)
            .or_else(|| {
                let text = kind_of_text(&diagnostic);
                // Out of space or offline is what it is during any step.
                match text {
                    SetupFailureKind::Storage | SetupFailureKind::Network => Some(text),
                    _ => kind_of_stage(name).or(Some(text)),
                }
            })
            .unwrap_or(SetupFailureKind::Stage);
        let user_message = match kind {
            SetupFailureKind::Network => {
                "Portal lost its internet connection. Check it and tap Try again.".to_owned()
            }
            SetupFailureKind::Storage => match error.downcast_ref::<NotEnoughStorage>() {
                Some(storage) => format!(
                    "Portal needs {} of free space and your device has {}. Free some up and tap Try again.",
                    gigabytes(storage.needed_mib),
                    gigabytes(storage.free_mib)
                ),
                None => "Your device is out of space. Free some up and tap Try again.".to_owned(),
            },
            SetupFailureKind::Verification => {
                "The download was damaged on the way. Tap Try again.".to_owned()
            }
            SetupFailureKind::Extraction => {
                format!("{system} couldn’t be unpacked. Tap Try again.")
            }
            SetupFailureKind::Graphics => {
                "Portal’s graphics drivers couldn’t be set up. Tap Try again.".to_owned()
            }
            SetupFailureKind::Filesystem => {
                "Portal couldn’t write its setup files. Tap Try again.".to_owned()
            }
            SetupFailureKind::Stage => {
                "Portal couldn’t finish setting up. Tap Try again.".to_owned()
            }
        };
        Self {
            stage: format!("{index} ({name})"),
            kind,
            offline: error.downcast_ref::<WaitingForNetwork>().is_some(),
            diagnostic,
            user_message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{anyhow, Context};

    fn failure(name: &str, error: anyhow::Error) -> SetupFailure {
        SetupFailure::new(3, name, &error, "Arch Linux")
    }

    #[test]
    fn errors_that_say_what_they_are() {
        let full: anyhow::Result<()> = Err(io::Error::from(io::ErrorKind::StorageFull).into());
        let full = full
            .context("Could not extract the archive after the download")
            .unwrap_err();
        assert_eq!(failure("debian", full).kind, SetupFailureKind::Storage);
        let denied = anyhow::Error::from(io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!(
            failure("debian", denied.context("connection file")).kind,
            SetupFailureKind::Filesystem
        );
        let offline = failure("arch", anyhow!("lookup").context(WaitingForNetwork));
        assert_eq!(offline.kind, SetupFailureKind::Network);
        assert!(offline.offline);
        assert!(!failure("arch", anyhow!("error sending request for url")).offline);
    }

    #[test]
    fn too_little_storage_names_the_amounts() {
        let error = anyhow::Error::from(NotEnoughStorage {
            free_mib: 1000,
            needed_mib: 6000,
        });
        assert_eq!(
            failure("debian", error.context("setup")).user_message,
            "Portal needs 6.3 GB of free space and your device has 1.0 GB. Free some up and tap Try again."
        );
    }

    #[test]
    fn what_linux_commands_print() {
        for (text, kind) in [
            (
                "error: failed to commit transaction (not enough free disk space)",
                SetupFailureKind::Storage,
            ),
            (
                "error: Partition / too full: 9 blocks needed\nNo space left on device",
                SetupFailureKind::Storage,
            ),
            (
                "E: You don't have enough free space in /var/cache/apt/archives/.",
                SetupFailureKind::Storage,
            ),
            (
                "error sending request for url (https://x/portal-runtime.tar.xz)",
                SetupFailureKind::Network,
            ),
            (
                "runtime SHA-256 is not the expected one",
                SetupFailureKind::Verification,
            ),
            ("tar: unexpected end of file", SetupFailureKind::Extraction),
            (
                "/storage/emulated/0 could not be read",
                SetupFailureKind::Stage,
            ),
            (
                "KWin or Plasma is missing after the install",
                SetupFailureKind::Stage,
            ),
        ] {
            assert_eq!(failure("arch", anyhow!(text)).kind, kind, "{text}");
        }
    }

    #[test]
    fn a_bad_graphics_archive_is_not_a_bad_system() {
        let error = || anyhow!("archive contained none of the wanted layer paths");
        assert_eq!(
            failure("mesa-kgsl-layer", error()).kind,
            SetupFailureKind::Graphics
        );
        assert_eq!(
            failure("debian", error()).kind,
            SetupFailureKind::Extraction
        );
    }
}
