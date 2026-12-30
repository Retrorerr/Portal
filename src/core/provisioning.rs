//! One release image, verified before extraction and atomically promoted.
//!
//! The archive and runtime are deliberately separate transactions.  A
//! `.part` file is only a resumable byte stream, `portal-runtime.tar.xz` is
//! created only after a complete size/hash check, and a staged tree is only
//! an image candidate until it carries `IMAGE_READY_MARKER`.  The final
//! `READY_MARKER` is written by the setup owner after all required guest
//! configuration (including the pinned Mesa layer and durable renderer
//! selection) has succeeded.

use crate::core::setup_gate::{SetupCancelled, SetupGate};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

pub const IMAGE_MARKER: &str = "etc/portal-runtime-version";
pub const READY_MARKER: &str = ".portal-runtime-complete";
/// Marker for an extracted, validated image that is not yet a usable Portal
/// installation.  It is intentionally different from `READY_MARKER` so a
/// process death after extraction cannot make Plasma boot early.
pub const IMAGE_READY_MARKER: &str = ".portal-runtime-image-ready";
/// Name of the resumable download.  The final archive is never used as a
/// partial download.
pub const PARTIAL_ARCHIVE: &str = "portal-runtime.tar.xz.part";
/// Durable checkpoint for the last synced prefix in `PARTIAL_ARCHIVE`. A
/// partial file may have a torn tail after process death; only bytes at or
/// before this checkpoint are eligible for a Range resume.
const PARTIAL_CHECKPOINT: &str = "portal-runtime.tar.xz.part.offset";
const INSTALLATION_MARKER: &str = "portal-installation-v1";
const PREVIOUS_RUNTIME: &str = "runtime-B.previous";
const PREVIOUS_PENDING_PREFIX: &str = "runtime-B.previous.pending";
const ABANDONED_RUNTIME: &str = "runtime-B.abandoned";
const INVALID_RUNTIME_PREFIX: &str = "runtime-B.invalid";
const INVALID_PREVIOUS_PREFIX: &str = "runtime-B.previous.invalid";
const IMAGE_ONLY_RUNTIME_PREFIX: &str = "runtime-B.image-only";
const IMAGE_ONLY_PREVIOUS_PREFIX: &str = "runtime-B.previous.image-only";
const UNKNOWN_RUNTIME_PREFIX: &str = "runtime-B.unknown";
const UNKNOWN_PREVIOUS_PREFIX: &str = "runtime-B.previous.unknown";
const PRESERVED_LEGACY_RUNTIME_PREFIX: &str = "runtime-B.legacy-preserved";
/// A body read that stalls this long is a dead connection, not a slow one.
/// reqwest's blocking timeout applies per read, so this never caps the
/// length of a whole download on a slow link.
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Context marking a download that failed because the network went away
/// (Wi-Fi dropped, Android cut a backgrounded app off). Setup waits these
/// out instead of failing: the user should never have to tap Retry for them.
#[derive(Debug)]
pub struct WaitingForNetwork;

impl std::fmt::Display for WaitingForNetwork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waiting for a network connection")
    }
}

impl std::error::Error for WaitingForNetwork {}

/// The device can't hold what is about to be installed.
#[derive(Debug, Clone, Copy)]
pub struct NotEnoughStorage {
    pub free_mib: u64,
    pub needed_mib: u64,
}

impl std::fmt::Display for NotEnoughStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            free_mib,
            needed_mib,
        } = self;
        write!(
            f,
            "Not enough storage: {free_mib} MiB free, {needed_mib} MiB needed"
        )
    }
}

impl std::error::Error for NotEnoughStorage {}

/// Whether a download error is a lost or missing connection that clears up
/// by itself, as opposed to a bad server response or local failure.
pub fn is_transient_network_error(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        if let Some(error) = cause.downcast_ref::<reqwest::Error>() {
            return error.is_connect()
                || error.is_timeout()
                || error.is_request()
                || error.is_body()
                || error.status().is_some_and(|status| {
                    status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                });
        }
        if let Some(error) = cause.downcast_ref::<io::Error>() {
            return matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::NotConnected
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            ) || matches!(error.raw_os_error(), Some(100..=113));
        }
        false
    })
}

/// Tag a download error so callers can tell "offline" from "broken".
pub fn tag_network_error(error: anyhow::Error) -> anyhow::Error {
    if is_transient_network_error(&error) {
        error.context(WaitingForNetwork)
    } else {
        error
    }
}

/// What to say while waiting out the network error printed as `error`. A
/// refused certificate means there is a connection, but the device's date is
/// wrong or a Wi-Fi sign-in page answers for the server: only the user can
/// fix those, and "no internet" would send them looking in the wrong place.
pub fn waiting_message(error: &str) -> &'static str {
    if error.to_ascii_lowercase().contains("certificate") {
        "Waiting for a secure connection…"
    } else {
        "Waiting for an internet connection…"
    }
}

/// Seconds to wait before the next try while offline: quick at first so a
/// brief drop costs nothing, then a steady 15 s.
pub fn offline_backoff(waits: u32) -> Duration {
    Duration::from_secs(match waits {
        0 | 1 => 1,
        2 => 2,
        3 => 4,
        4 => 8,
        _ => 15,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProvisioningPhase {
    Idle,
    Preparing,
    Downloading,
    Extracting,
    Promoting,
    Configuring,
    Finalising,
    /// The user paused setup; it goes on from here.
    Paused,
    Complete,
    Failed,
}

impl ProvisioningPhase {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Preparing => "Preparing",
            Self::Downloading => "Downloading Debian",
            Self::Extracting => "Extracting",
            Self::Promoting => "Promoting",
            Self::Configuring => "Configuring Portal",
            Self::Finalising => "Finalising",
            Self::Paused => "Paused",
            Self::Complete => "Complete",
            Self::Failed => "Failed",
        }
    }
}

/// The only progress payload shared by native provisioning and the UI bridge.
/// `progress` is never 100 until the durable installation marker has been
/// written and revalidated by the setup owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvisioningSnapshot {
    pub phase: ProvisioningPhase,
    pub progress: u16,
    pub message: String,
    pub error: Option<String>,
    /// While the runtime is downloaded and unpacked.
    pub amounts: Option<RuntimeAmounts>,
}

/// Bytes of the runtime archive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeAmounts {
    pub downloaded: u64,
    pub unpacked: u64,
    pub total: u64,
}

impl ProvisioningSnapshot {
    pub fn update(phase: ProvisioningPhase, progress: u16, message: impl Into<String>) -> Self {
        Self {
            phase,
            progress: progress.min(99),
            message: message.into(),
            error: None,
            amounts: None,
        }
    }

    /// Setup waits for a connection rather than working (see [`waiting_message`]).
    pub fn is_waiting(&self) -> bool {
        self.message.starts_with("Waiting for ")
    }

    pub fn failed(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            phase: ProvisioningPhase::Failed,
            progress: 0,
            error: Some(message.clone()),
            message,
            amounts: None,
        }
    }

    pub fn complete(message: impl Into<String>) -> Self {
        Self {
            phase: ProvisioningPhase::Complete,
            progress: 100,
            message: message.into(),
            error: None,
            amounts: None,
        }
    }
}

/// Process-local operation policy used by the Android coordinator and host
/// tests. It makes duplicate Begin taps attach to the existing operation and
/// makes retry the only transition out of a failed operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallOperationState {
    Idle,
    Running,
    Failed,
    Complete,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct RuntimeArtifactPart {
    pub url: String,
    pub sha256: String,
    pub compressed_bytes: u64,
}

#[derive(Debug, Deserialize)]
pub struct RuntimeArtifact {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub compressed_bytes: u64,
    /// Optional ordered archive segments whose concatenation equals the full
    /// archive (`sha256` / `compressed_bytes`). Used when a runtime exceeds a
    /// release host's per-asset size limit.
    #[serde(default)]
    pub parts: Vec<RuntimeArtifactPart>,
}

struct DownloadSegment<'a> {
    url: &'a str,
    sha256: Option<&'a str>,
    compressed_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CompletionMarkerKind {
    Legacy,
    Installation,
}

/// Runtime ownership and readiness classification used by promotion and
/// recovery.  A valid Debian layout alone is deliberately not enough to
/// enter a recovery slot: it has to carry Portal provenance as well.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeClassification {
    /// The named runtime path is not present.
    Absent,
    /// A compatible Debian runtime with the final three-line Portal marker.
    BootablePortal,
    /// A compatible Debian runtime with Portal's older two-line marker.
    LegacyPortal,
    /// A layout validated against the exact pinned image identity, but with
    /// no final installation completion marker yet.
    ValidatedImageOnly,
    /// A structurally valid Debian tree without accepted Portal provenance.
    Unknown,
    /// Missing required layout or otherwise invalid runtime contents.
    Invalid,
}

impl RuntimeClassification {
    /// A runtime in this set is proven Portal-owned and is safe to use as a
    /// recovery point for replacing another proven recovery runtime.
    pub const fn is_trusted_recovery(self) -> bool {
        matches!(self, Self::BootablePortal | Self::LegacyPortal)
    }

    /// An exact image marker or a completion marker proves that the tree is
    /// Portal-owned installation state.  Only the completion-marker variants
    /// are strong enough to replace a user-runtime recovery backup.
    pub const fn is_portal_owned(self) -> bool {
        matches!(
            self,
            Self::BootablePortal | Self::LegacyPortal | Self::ValidatedImageOnly
        )
    }

    pub const fn is_recoverable_installation_state(self) -> bool {
        self.is_portal_owned()
    }
}

impl RuntimeArtifact {
    pub fn production() -> Self {
        serde_json::from_str(include_str!("../../assets/debian-runtime.json"))
            .expect("Invalid release runtime manifest")
    }

    pub fn for_distro(distro: crate::core::distro::GuestDistro) -> Self {
        match distro {
            crate::core::distro::GuestDistro::Debian13 => Self::production(),
            crate::core::distro::GuestDistro::ArchArm => {
                serde_json::from_str(include_str!("../../assets/arch-runtime.json"))
                    .expect("Invalid Arch release runtime manifest")
            }
            crate::core::distro::GuestDistro::Omarchy => {
                serde_json::from_str(include_str!("../../assets/omarchy-runtime.json"))
                    .expect("Invalid Omarchy release runtime manifest")
            }
        }
    }

    /// Whether the manifest names a released image. A distribution is pinned
    /// with an empty placeholder until its first image is published.
    pub fn is_published(&self) -> bool {
        self.compressed_bytes > 0
    }

    pub fn for_active_workspace() -> Self {
        Self::for_distro(crate::core::config::active_distro())
    }

    pub fn distro(&self) -> crate::core::distro::GuestDistro {
        if self.version.starts_with("omarchy-") {
            crate::core::distro::GuestDistro::Omarchy
        } else if self.version.starts_with("arch-") {
            crate::core::distro::GuestDistro::ArchArm
        } else {
            crate::core::distro::GuestDistro::Debian13
        }
    }

    fn identity(&self) -> String {
        format!("{}\n{}\n", self.version, self.sha256)
    }

    fn validate_layout(&self, root: &Path) -> anyhow::Result<()> {
        self.distro().validate_layout(root)
    }

    /// Validate an extracted archive against this exact release artifact.
    pub fn validate_image(&self, root: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            fs::read_to_string(root.join(IMAGE_MARKER))?.trim() == self.version,
            "Runtime artifact version mismatch"
        );
        self.validate_layout(root)
    }

    fn read_completion_marker(
        root: &Path,
    ) -> anyhow::Result<(String, String, CompletionMarkerKind)> {
        let marker = fs::read_to_string(root.join(READY_MARKER))?;
        let lines: Vec<_> = marker.lines().map(str::trim).collect();
        anyhow::ensure!(
            lines.len() == 2 || lines.len() == 3,
            "Runtime completion marker has an invalid shape"
        );
        let version = lines.first().copied().unwrap_or_default();
        let digest = lines.get(1).copied().unwrap_or_default();
        anyhow::ensure!(
            !version.is_empty(),
            "Runtime completion marker has no version"
        );
        anyhow::ensure!(
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Runtime completion marker has no SHA-256 identity"
        );
        let kind = match lines.get(2).copied() {
            None => CompletionMarkerKind::Legacy,
            Some(INSTALLATION_MARKER) => CompletionMarkerKind::Installation,
            Some(_) => anyhow::bail!("Runtime completion marker has an unknown format"),
        };
        Ok((version.to_string(), digest.to_string(), kind))
    }

    fn validate_installation_marker(root: &Path) -> anyhow::Result<()> {
        let (_, _, kind) = Self::read_completion_marker(root)?;
        anyhow::ensure!(
            kind == CompletionMarkerKind::Installation,
            "Runtime installation marker is from an older incomplete setup"
        );
        Ok(())
    }

    fn is_legacy_runtime(&self, root: &Path) -> bool {
        self.distro() == crate::core::distro::GuestDistro::Debian13
            && matches!(
                Self::read_completion_marker(root),
                Ok((_, _, CompletionMarkerKind::Legacy))
            )
            && self.validate_layout(root).is_ok()
    }

    /// Older Portal releases used a two-line completion marker. Treat a
    /// structurally valid one as an already-owned runtime so the setup owner
    /// can migrate it in place without downloading or replacing user data.
    pub fn is_legacy_complete(&self, root: &Path) -> bool {
        self.is_legacy_runtime(root)
    }

    /// Validate a persistent runtime whose required setup stages have
    /// completed. The marker's third line is the durable distinction
    /// between a usable Portal installation and an old/image-only marker.
    pub fn validate_compatible(&self, root: &Path) -> anyhow::Result<()> {
        Self::validate_installation_marker(root)?;
        self.validate_layout(root)
    }

    /// Whether Portal finished setting this system up. From then on it is the
    /// user's, whatever state they or an interrupted update leave it in: ask
    /// this, not [`Self::is_bootable`], before anything that would treat it as
    /// an unfinished setup.
    pub fn is_installed(root: &Path) -> bool {
        Self::validate_installation_marker(root).is_ok()
    }

    pub fn is_bootable(&self, root: &Path) -> bool {
        self.validate_compatible(root).is_ok()
    }

    /// Whether this exact artifact is fully extracted and safe to promote.
    /// This does not mean that Portal setup is complete.
    pub fn is_image_ready(&self, root: &Path) -> bool {
        fs::read_to_string(root.join(IMAGE_READY_MARKER))
            .ok()
            .as_deref()
            == Some(self.identity().as_str())
            && self.validate_image(root).is_ok()
    }

    /// Classify a runtime without inferring Portal ownership from distro
    /// binaries alone.  The exact image marker is sufficient for disposable
    /// installation state; a completion marker is required for a trusted
    /// recovery root.
    pub fn classify_runtime(&self, root: &Path) -> RuntimeClassification {
        if !path_exists(root) {
            return RuntimeClassification::Absent;
        }
        if self.is_bootable(root) {
            return RuntimeClassification::BootablePortal;
        }
        if self.is_legacy_runtime(root) {
            return RuntimeClassification::LegacyPortal;
        }
        if self.is_image_ready(root) {
            return RuntimeClassification::ValidatedImageOnly;
        }
        if self.validate_layout(root).is_ok() {
            RuntimeClassification::Unknown
        } else {
            RuntimeClassification::Invalid
        }
    }

    /// Whether `root` holds nothing but a first setup that never finished,
    /// from this image or one an older Portal version pinned. Portal unpacked
    /// it, the user has never had a desktop in it, and setup can replace it.
    pub fn is_unfinished_setup(root: &Path) -> bool {
        matches!(
            fs::symlink_metadata(root.join(READY_MARKER)),
            Err(error) if error.kind() == io::ErrorKind::NotFound
        ) && fs::read_to_string(root.join(IMAGE_READY_MARKER)).is_ok_and(|marker| {
            let mut lines = marker.lines();
            lines.next().is_some_and(|version| !version.is_empty())
                && lines.next().is_some_and(|digest| {
                    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                && lines.next().is_none()
        })
    }

    /// Whether first setup can run on `root`: from nothing, from the unpacked
    /// image, or by starting over where an earlier attempt can't continue.
    pub fn can_set_up(&self, root: &Path) -> bool {
        matches!(
            self.classify_runtime(root),
            RuntimeClassification::Absent | RuntimeClassification::ValidatedImageOnly
        ) || Self::is_unfinished_setup(root)
    }

    pub fn verify(&self, archive: &Path) -> anyhow::Result<()> {
        let metadata = fs::symlink_metadata(archive)?;
        anyhow::ensure!(
            metadata.file_type().is_file(),
            "Runtime archive is not a regular file"
        );
        anyhow::ensure!(
            metadata.len() == self.compressed_bytes,
            "Runtime download size mismatch"
        );
        let mut file = fs::File::open(archive)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        anyhow::ensure!(
            format!("{:x}", hash.finalize()) == self.sha256,
            "Runtime SHA-256 mismatch"
        );
        Ok(())
    }

    /// The caller has just verified `archive` (provisioning only reaches this
    /// after its own check or the download's), so it is not hashed again here.
    #[cfg(test)]
    pub(crate) fn extract(
        &self,
        archive: &Path,
        staging: &Path,
        report: &impl Fn(String),
    ) -> anyhow::Result<()> {
        self.extract_through(&UnpackControl::default(), archive, staging, report)
    }

    fn extract_through(
        &self,
        control: &UnpackControl,
        archive: &Path,
        staging: &Path,
        report: &impl Fn(String),
    ) -> anyhow::Result<()> {
        reset_staging(staging)?;
        control.read.store(0, Ordering::Relaxed);
        let (reader, decoder) = spawn_decoder(control.reader(fs::File::open(archive)?));
        let mut tar = tar::Archive::new(reader);
        let mut count = 0u64;
        let mut last = Instant::now();
        let distro = self.distro().short_name();
        for entry in tar.entries()? {
            anyhow::ensure!(entry?.unpack_in(staging)?, "Unsafe runtime archive path");
            count += 1;
            if last.elapsed() >= Duration::from_secs(1) {
                report(format!("Extracting {distro} runtime: {count} entries"));
                last = Instant::now();
            }
        }
        io::copy(&mut tar.into_inner(), &mut io::sink())?;
        decoder
            .join()
            .map_err(|_| anyhow::anyhow!("Runtime decoder panicked"))??;
        self.seal_staging(staging)
    }

    /// Validate an unpacked tree and mark it as an image candidate.
    fn seal_staging(&self, staging: &Path) -> anyhow::Result<()> {
        self.validate_image(staging)?;
        write_atomic(
            &staging.join(IMAGE_READY_MARKER),
            self.identity().as_bytes(),
        )?;
        // The marker rename is durable in the staging directory. Sync the
        // directory entry which makes the staging tree discoverable after a
        // sudden stop as well.
        sync_parent_directory(staging)?;
        Ok(())
    }

    /// Write the final installation truth only after all required setup work
    /// has completed. It is idempotent and upgrades the old two-line marker
    /// without changing the mutable runtime tree.
    pub fn mark_installation_complete(&self, root: &Path) -> anyhow::Result<()> {
        if self.is_bootable(root) {
            if let Some(base) = root.parent() {
                if let Err(error) = self.recover_promotion_state(base, root) {
                    // The marker is already the authoritative committed
                    // truth. Cleanup of an extra parked backup is recoverable
                    // on the next provisioning pass and must not turn a
                    // successful installation into a false setup failure.
                    log::warn!(
                        "Could not finish Portal promotion cleanup after committed marker: {error:#}"
                    );
                }
            }
            return Ok(());
        }

        let identity = if self.is_image_ready(root) {
            self.identity()
        } else if self.is_legacy_runtime(root) {
            let (version, digest, _) = Self::read_completion_marker(root)?;
            format!("{version}\n{digest}\n")
        } else {
            anyhow::bail!(
                "Cannot mark Portal installed: the validated {} image is unavailable",
                self.distro().short_name()
            );
        };

        let mut marker = identity;
        marker.push_str(INSTALLATION_MARKER);
        marker.push('\n');
        restore_owner_access(root)?;
        write_atomic(&root.join(READY_MARKER), marker.as_bytes())?;
        self.validate_compatible(root)?;
        if let Some(base) = root.parent() {
            if let Err(error) = self.recover_promotion_state(base, root) {
                // See the already-bootable branch above: marker durability is
                // the commit point, while parked-backup cleanup is retryable.
                log::warn!(
                    "Could not finish Portal promotion cleanup after committed marker: {error:#}"
                );
            }
        }
        Ok(())
    }

    /// Complete the Debian image transaction. All paths before this method
    /// are safe to repeat after process death; the final marker is deliberately
    /// left for `mark_installation_complete` in the setup coordinator.
    pub fn provision(
        &self,
        base: &Path,
        report: impl Fn(ProvisioningSnapshot),
    ) -> anyhow::Result<()> {
        self.provision_through(&Arc::default(), base, report)
    }

    /// [`Self::provision`], which can be paused and cancelled at `gate`.
    pub fn provision_through(
        &self,
        gate: &Arc<SetupGate>,
        base: &Path,
        report: impl Fn(ProvisioningSnapshot),
    ) -> anyhow::Result<()> {
        let root = base.join("runtime-B");
        fs::create_dir_all(base)?;
        // A previous promotion may have stopped after parking a backup but
        // before the next rename. Resolve only states whose ownership is
        // proven by the runtime contents; unknown trees are quarantined, not
        // overwritten.
        self.recover_promotion_state(base, &root)?;
        // runtime-B is mutable user state. Once it is a complete Portal
        // installation, keep it across APK/image revisions.
        if self.is_bootable(&root) {
            return Ok(());
        }

        // An image that was promoted before setup finished is safe to reuse;
        // the setup coordinator will rerun its idempotent stages and write the
        // final marker last.
        if self.is_image_ready(&root) || self.is_legacy_runtime(&root) {
            return Ok(());
        }

        // A marked-but-corrupt runtime may contain user packages/configuration.
        // Never silently replace it. An unmarked/invalid image can be safely
        // replaced only after a fresh staging tree validates.
        let distro = self.distro().short_name();
        if fs::symlink_metadata(root.join(READY_MARKER)).is_ok() {
            anyhow::bail!(
                "Existing {distro} runtime is marked complete but failed validation; refusing to replace user data"
            );
        }

        Self::emit(
            &report,
            ProvisioningPhase::Preparing,
            0,
            format!("Preparing Portal's {distro} runtime…"),
        );

        // A setup that a Portal update or a kill mid-way left behind can't be
        // continued. Its space is needed for the new image, so it goes first.
        // The rename keeps a half-deleted tree from being taken for a root.
        let abandoned = base.join(ABANDONED_RUNTIME);
        remove_path_synced(&abandoned)?;
        if Self::is_unfinished_setup(&root) {
            log::warn!("Starting over: the unfinished {distro} runtime can't be continued");
            rename_synced(&root, &abandoned)?;
            remove_path_synced(&abandoned)?;
        }

        let staging = base.join("runtime-B.staging");

        // A previous attempt may have crashed between sealing the image and
        // `rename(staging, root)`. Only the marker proves the image: unpacking
        // overlaps the download, so an unmarked tree can look complete while
        // its last files are missing and its checksum was never checked.
        if self.is_staged_image(&staging) {
            Self::emit(
                &report,
                ProvisioningPhase::Promoting,
                68,
                format!("Recovering the validated {distro} runtime…"),
            );
            self.promote_staging(base, &root, &staging)?;
            if let Err(error) = remove_path_synced(&base.join("portal-runtime.tar.xz")) {
                log::warn!("Could not remove verified Portal runtime archive: {error}");
            }
            Self::emit(
                &report,
                ProvisioningPhase::Configuring,
                70,
                format!("{distro} runtime committed; configuring Portal…"),
            );
            return Ok(());
        }

        // Incomplete staging is never launchable and extraction replaces it.
        if path_exists(&staging) {
            remove_path_synced(&staging)?;
        }

        let archive = base.join("portal-runtime.tar.xz");
        let partial = base.join(PARTIAL_ARCHIVE);
        let checkpoint = base.join(PARTIAL_CHECKPOINT);
        self.normalise_cached_archive(&archive, &partial, &checkpoint)?;

        // Allow payload allocation overhead as well as the compressed download.
        // A resumable prefix is already allocated and can be subtracted from
        // the conservative estimate. Extraction still gets the full margin.
        #[cfg(target_os = "android")]
        {
            let available = available_bytes(base)?;
            let reusable = if self.verify(&archive).is_ok() {
                self.compressed_bytes
            } else {
                fs::metadata(&partial).map_or(0, |m| m.len().min(self.compressed_bytes))
            };
            let needed = self
                .compressed_bytes
                .saturating_mul(5)
                .saturating_add(512 * 1024 * 1024)
                .saturating_sub(reusable);
            if available < needed {
                anyhow::bail!(NotEnoughStorage {
                    free_mib: available / 1_048_576,
                    needed_mib: needed / 1_048_576,
                });
            }
        }

        if self.verify(&archive).is_err() {
            self.download_segments()?;
        }

        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(DOWNLOAD_STALL_TIMEOUT)
            .tcp_keepalive(Duration::from_secs(15))
            .build()?;
        // Hard failures get three tries. A lost connection is not a failure:
        // it is waited out for as long as it takes, resuming from the last
        // checkpoint each time.
        let mut failures = 0;
        let mut offline_waits = 0;
        // Unpacking overlaps the download; it outlives a dropped connection
        // and simply waits for the resumed bytes.
        let mut streaming: Option<StreamingExtract> = None;
        let control = UnpackControl {
            gate: gate.clone(),
            read: Arc::default(),
        };
        let unpacking = |progress: u16, message: String| {
            let mut snapshot =
                ProvisioningSnapshot::update(ProvisioningPhase::Extracting, progress, message);
            snapshot.amounts = Some(RuntimeAmounts {
                downloaded: self.compressed_bytes,
                unpacked: control.read.load(Ordering::Relaxed),
                total: self.compressed_bytes,
            });
            report(snapshot);
        };
        loop {
            gate.pass()?;
            let result = (|| -> anyhow::Result<()> {
                if self.verify(&archive).is_err() {
                    if streaming.is_none() {
                        streaming = Some(StreamingExtract::start(
                            self.compressed_bytes,
                            &partial,
                            &archive,
                            &staging,
                            &control,
                        )?);
                    }
                    // Promotes the `.part` to the archive only after its own
                    // exact size and SHA-256 check, so no second pass here.
                    self.download_archive(
                        &control,
                        &client,
                        &archive,
                        &partial,
                        &checkpoint,
                        &report,
                    )
                    .map_err(tag_network_error)?;
                }

                // The archive can already be present on a retry if the
                // rename succeeded before checkpoint cleanup failed.
                let streamed = streaming.take().is_some_and(|stream| {
                    stream.finish(&self.sha256, &|count| {
                        unpacking(55, format!("Extracting {distro} runtime: {count} entries"));
                    })
                });
                gate.pass()?;
                if streamed {
                    self.seal_staging(&staging)?;
                } else {
                    control.read.store(0, Ordering::Relaxed);
                    unpacking(52, format!("Extracting the validated {distro} runtime…"));
                    self.extract_through(&control, &archive, &staging, &|message| {
                        unpacking(55, message);
                    })?;
                }
                Self::emit(
                    &report,
                    ProvisioningPhase::Promoting,
                    68,
                    format!("Validating and committing the {distro} runtime…"),
                );
                self.promote_staging(base, &root, &staging)?;
                // The archive is disposable only after the live image has
                // proved valid. Failure to remove it is harmless: next launch
                // verifies and reuses it.
                if let Err(error) = remove_path_synced(&archive) {
                    log::warn!("Could not remove verified Portal runtime archive: {error}");
                }
                Self::emit(
                    &report,
                    ProvisioningPhase::Configuring,
                    70,
                    format!("{distro} runtime committed; configuring Portal…"),
                );
                Ok(())
            })();
            let error = match result {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            // Stopped by the user: no failure, and it goes on from the last
            // checkpoint once they say so.
            if gate.is_closed() {
                gate.pass()?;
                continue;
            }
            let progress = if path_exists(&archive) {
                45
            } else {
                self.download_progress(&partial)
            };
            if error.downcast_ref::<WaitingForNetwork>().is_some() {
                offline_waits += 1;
                log::warn!(
                    "{distro} runtime download lost its connection: {error:#}; waiting to resume"
                );
                Self::emit(
                    &report,
                    ProvisioningPhase::Downloading,
                    progress,
                    waiting_message(&format!("{error:#}")),
                );
                gate.sleep(offline_backoff(offline_waits));
                continue;
            }
            failures += 1;
            log::warn!(
                "{distro} runtime attempt {failures}/3 failed: {error:#}; resumable state preserved"
            );
            if failures >= 3 {
                return Err(error);
            }
            Self::emit(
                &report,
                ProvisioningPhase::Downloading,
                progress,
                "Something went wrong; trying again…",
            );
            gate.sleep(Duration::from_secs(2));
        }
    }

    /// Overall setup progress (5..45) for the bytes already on disk, so a
    /// retry never sends the bar back to zero.
    fn download_progress(&self, partial: &Path) -> u16 {
        let have = regular_file_length(partial).unwrap_or(0);
        5 + ((have.saturating_mul(40) / self.compressed_bytes.max(1)) as u16).min(40)
    }

    fn emit(
        report: &impl Fn(ProvisioningSnapshot),
        phase: ProvisioningPhase,
        progress: u16,
        message: impl Into<String>,
    ) {
        report(ProvisioningSnapshot::update(phase, progress, message));
    }

    fn is_staged_image(&self, staging: &Path) -> bool {
        self.is_image_ready(staging)
            || (self.validate_image(staging).is_ok() && self.is_legacy_runtime(staging))
    }

    fn pending_backups(base: &Path) -> anyhow::Result<Vec<PathBuf>> {
        if !path_exists(base) {
            return Ok(Vec::new());
        }
        let mut paths = Vec::new();
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|name| name.starts_with(PREVIOUS_PENDING_PREFIX))
            {
                paths.push(entry.path());
            }
        }
        paths.sort();
        Ok(paths)
    }

    /// Return only disposable quarantine paths.  Unknown Debian-shaped trees
    /// and deliberately preserved legacy runtimes are not included: they may
    /// contain user data and must remain recoverable until an explicit policy
    /// can safely remove them.
    fn disposable_quarantine_paths(base: &Path) -> anyhow::Result<Vec<PathBuf>> {
        if !path_exists(base) {
            return Ok(Vec::new());
        }
        let mut paths = Vec::new();
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| {
                name.starts_with(INVALID_RUNTIME_PREFIX)
                    || name.starts_with(INVALID_PREVIOUS_PREFIX)
                    || name.starts_with(IMAGE_ONLY_RUNTIME_PREFIX)
                    || name.starts_with(IMAGE_ONLY_PREVIOUS_PREFIX)
            }) {
                paths.push(entry.path());
            }
        }
        paths.sort();
        Ok(paths)
    }

    fn quarantine_prefix(
        classification: RuntimeClassification,
        previous: bool,
    ) -> Option<&'static str> {
        match (classification, previous) {
            (RuntimeClassification::ValidatedImageOnly, false) => Some(IMAGE_ONLY_RUNTIME_PREFIX),
            (RuntimeClassification::ValidatedImageOnly, true) => Some(IMAGE_ONLY_PREVIOUS_PREFIX),
            (RuntimeClassification::Unknown, false) => Some(UNKNOWN_RUNTIME_PREFIX),
            (RuntimeClassification::Unknown, true) => Some(UNKNOWN_PREVIOUS_PREFIX),
            (RuntimeClassification::Invalid, false) => Some(INVALID_RUNTIME_PREFIX),
            (RuntimeClassification::Invalid, true) => Some(INVALID_PREVIOUS_PREFIX),
            (
                RuntimeClassification::Absent
                | RuntimeClassification::BootablePortal
                | RuntimeClassification::LegacyPortal,
                _,
            ) => None,
        }
    }

    fn quarantine_untrusted_runtime(
        base: &Path,
        path: &Path,
        classification: RuntimeClassification,
        previous: bool,
    ) -> anyhow::Result<()> {
        if let Some(prefix) = Self::quarantine_prefix(classification, previous) {
            quarantine_path(base, path, prefix)?;
        }
        Ok(())
    }

    /// Remove only disposable Portal-owned debris after an exact image or a
    /// completed runtime is present. Unknown trees and preserved legacy roots
    /// are intentionally never swept by this helper.
    fn cleanup_disposable_quarantine_paths(
        &self,
        base: &Path,
        root: &Path,
        previous: &Path,
    ) -> anyhow::Result<()> {
        let root_classification = self.classify_runtime(root);
        let previous_classification = self.classify_runtime(previous);
        let safe_to_dispose = root_classification.is_trusted_recovery()
            || (root_classification == RuntimeClassification::ValidatedImageOnly
                && previous_classification.is_trusted_recovery());
        if !safe_to_dispose {
            return Ok(());
        }
        for path in Self::disposable_quarantine_paths(base)? {
            remove_path_synced(&path)?;
        }
        Ok(())
    }

    /// Recover the only ambiguous promotion window: an old `.previous` was
    /// parked under a pending name, but the process stopped before the next
    /// rename. Never replace an existing trusted backup with an image-only or
    /// unknown tree. Pending proven-good roots remain until the new live root
    /// has its final completion marker.
    fn recover_promotion_state(&self, base: &Path, root: &Path) -> anyhow::Result<()> {
        let pending = Self::pending_backups(base)?;
        let root_classification = self.classify_runtime(root);
        if !root_classification.is_recoverable_installation_state() {
            return Ok(());
        }
        let previous = base.join(PREVIOUS_RUNTIME);
        if pending.is_empty() {
            self.cleanup_disposable_quarantine_paths(base, root, &previous)?;
            return Ok(());
        }

        let mut previous_classification = self.classify_runtime(&previous);
        if path_exists(&previous) && !previous_classification.is_trusted_recovery() {
            Self::quarantine_untrusted_runtime(base, &previous, previous_classification, true)?;
            previous_classification = RuntimeClassification::Absent;
        }

        let valid_pending = pending
            .iter()
            .find(|path| self.classify_runtime(path.as_path()).is_trusted_recovery())
            .cloned();
        let mut restored_pending = false;
        if !previous_classification.is_trusted_recovery() {
            if let Some(path) = valid_pending.as_ref() {
                rename_synced(path, &previous)?;
                previous_classification = self.classify_runtime(&previous);
                restored_pending = true;
            }
        }

        // A pending trusted runtime is safe to discard only after the live
        // root itself is fully bootable and another trusted `.previous`
        // exists. In particular, an image-ready root is still an incomplete
        // replacement, so it keeps every proven recovery point until final
        // marker commit. Unknown pending trees are left visibly pending.
        for path in pending {
            if restored_pending && valid_pending.as_ref() == Some(&path) {
                continue;
            }
            let classification = self.classify_runtime(&path);
            if classification.is_trusted_recovery() {
                if root_classification.is_trusted_recovery()
                    && previous_classification.is_trusted_recovery()
                {
                    remove_path_synced(&path)?;
                }
            } else if classification == RuntimeClassification::Invalid
                && root_classification.is_trusted_recovery()
                && previous_classification.is_trusted_recovery()
            {
                remove_path_synced(&path)?;
            }
        }
        self.cleanup_disposable_quarantine_paths(base, root, &previous)?;
        Ok(())
    }

    fn cleanup_pending_backups(
        &self,
        base: &Path,
        root: &Path,
        previous: &Path,
    ) -> anyhow::Result<()> {
        if !self.classify_runtime(root).is_trusted_recovery()
            || !self.classify_runtime(previous).is_trusted_recovery()
        {
            return Ok(());
        }
        for path in Self::pending_backups(base)? {
            let classification = self.classify_runtime(&path);
            if classification.is_trusted_recovery()
                || classification == RuntimeClassification::ValidatedImageOnly
                || classification == RuntimeClassification::Invalid
            {
                remove_path_synced(&path)?;
            }
        }
        self.cleanup_disposable_quarantine_paths(base, root, previous)?;
        Ok(())
    }

    fn promote_staging(&self, base: &Path, root: &Path, staging: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.is_staged_image(staging),
            "Refusing to promote an unvalidated runtime staging tree"
        );

        // First converge any earlier interrupted rotation. This can restore a
        // valid pending backup, but it never overwrites a valid `.previous`.
        self.recover_promotion_state(base, root)?;
        let previous = base.join(PREVIOUS_RUNTIME);

        // Only a completion-marker runtime is trusted for recovery rotation.
        // Image-only, structurally plausible, and invalid previous trees are
        // classified separately and quarantined without touching a proven
        // backup.
        let previous_classification = self.classify_runtime(&previous);
        if path_exists(&previous) && !previous_classification.is_trusted_recovery() {
            Self::quarantine_untrusted_runtime(base, &previous, previous_classification, true)?;
        }

        let current_classification = self.classify_runtime(root);
        match current_classification {
            RuntimeClassification::BootablePortal => {
                if path_exists(&previous) {
                    // Park the old recovery root under a unique name first.
                    // A crash here leaves the valid current root untouched;
                    // the next launch can restore or clean it deterministically.
                    let pending = next_available_path(base, PREVIOUS_PENDING_PREFIX);
                    rename_synced(&previous, &pending)?;
                }
                // A bootable Portal root is proven user-owned state, so it is
                // safe to make it the recovery root after the old backup has
                // been parked.
                rename_synced(root, &previous)?;
            }
            RuntimeClassification::LegacyPortal => {
                if self.classify_runtime(&previous) == RuntimeClassification::BootablePortal {
                    // The modern completion marker is the stronger recovery
                    // identity. Keep both proven user runtimes instead of
                    // allowing a legacy tree to displace the stronger one.
                    quarantine_path(base, root, PRESERVED_LEGACY_RUNTIME_PREFIX)?;
                } else {
                    if path_exists(&previous) {
                        let pending = next_available_path(base, PREVIOUS_PENDING_PREFIX);
                        rename_synced(&previous, &pending)?;
                    }
                    rename_synced(root, &previous)?;
                }
            }
            RuntimeClassification::ValidatedImageOnly
            | RuntimeClassification::Unknown
            | RuntimeClassification::Invalid => {
                // Never let an image-only or merely plausible Debian tree
                // replace a trusted backup. Unknown trees are retained under
                // a non-bootable quarantine name because they may contain
                // user data; disposable image/invalid debris is cleaned only
                // after a safe replacement exists.
                Self::quarantine_untrusted_runtime(base, root, current_classification, false)?;
            }
            RuntimeClassification::Absent => {}
        }

        anyhow::ensure!(
            !path_exists(root),
            "Runtime promotion destination is still occupied"
        );
        rename_synced(staging, root)?;
        anyhow::ensure!(
            self.is_staged_image(root),
            "Promoted runtime staging tree failed post-rename validation"
        );
        self.cleanup_pending_backups(base, root, &previous)?;
        self.cleanup_disposable_quarantine_paths(base, root, &previous)?;
        Ok(())
    }

    fn normalise_cached_archive(
        &self,
        archive: &Path,
        partial: &Path,
        checkpoint: &Path,
    ) -> anyhow::Result<()> {
        if self.verify(archive).is_ok() {
            remove_path_synced(partial)?;
            remove_path_synced(checkpoint)?;
            return Ok(());
        }
        if path_exists(archive) {
            let length = regular_file_length(archive).unwrap_or(0);
            if length > 0 && length < self.compressed_bytes && !path_exists(partial) {
                rename_synced(archive, partial)?;
                // Older Portal builds used the final archive name while
                // downloading and synced the file at the end of each
                // response. Carry that resumable prefix forward; current
                // writes add a stricter checkpoint after every synced window.
                write_atomic(checkpoint, length.to_string().as_bytes())?;
            } else {
                remove_path_synced(archive)?;
            }
        }
        if let Some(length) = regular_file_length(partial) {
            if length >= self.compressed_bytes {
                // A full-size `.part` is still untrusted. Reuse it only when
                // the exact pinned digest proves it is the archive; otherwise
                // discard the ambiguous full-size prefix before requesting a
                // new range.
                if length == self.compressed_bytes && self.verify(partial).is_ok() {
                    rename_synced(partial, archive)?;
                } else {
                    remove_path_synced(partial)?;
                }
                remove_path_synced(checkpoint)?;
            }
        } else if path_exists(partial) {
            // Do not let a dangling symlink, directory, or other unexpected
            // node reach OpenOptions in the downloader.
            remove_path_synced(partial)?;
            remove_path_synced(checkpoint)?;
        } else {
            remove_path_synced(checkpoint)?;
        }
        Ok(())
    }

    fn download_segments(&self) -> anyhow::Result<Vec<DownloadSegment<'_>>> {
        if self.parts.is_empty() {
            anyhow::ensure!(
                !self.url.is_empty() && self.compressed_bytes > 0,
                "Runtime manifest has no download URL"
            );
            return Ok(vec![DownloadSegment {
                url: &self.url,
                sha256: None,
                compressed_bytes: self.compressed_bytes,
            }]);
        }
        let mut total = 0u64;
        let mut segments = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            anyhow::ensure!(
                !part.url.is_empty() && part.compressed_bytes > 0,
                "Runtime manifest contains an empty part"
            );
            total = total
                .checked_add(part.compressed_bytes)
                .ok_or_else(|| anyhow::anyhow!("Runtime manifest part sizes overflow"))?;
            segments.push(DownloadSegment {
                url: &part.url,
                sha256: (!part.sha256.is_empty()).then_some(part.sha256.as_str()),
                compressed_bytes: part.compressed_bytes,
            });
        }
        anyhow::ensure!(
            total == self.compressed_bytes,
            "Runtime manifest parts ({total} bytes) do not match compressed_bytes ({})",
            self.compressed_bytes
        );
        Ok(segments)
    }

    fn download_archive(
        &self,
        control: &UnpackControl,
        client: &reqwest::blocking::Client,
        archive: &Path,
        partial: &Path,
        checkpoint: &Path,
        report: &impl Fn(ProvisioningSnapshot),
    ) -> anyhow::Result<()> {
        let segments = self.download_segments()?;
        let distro = self.distro().short_name();
        let downloading = |progress: u16, downloaded: u64, message: String| {
            let mut snapshot =
                ProvisioningSnapshot::update(ProvisioningPhase::Downloading, progress, message);
            snapshot.amounts = Some(RuntimeAmounts {
                downloaded,
                unpacked: control.read.load(Ordering::Relaxed),
                total: self.compressed_bytes,
            });
            report(snapshot);
        };
        downloading(
            self.download_progress(partial),
            regular_file_length(partial)
                .unwrap_or(0)
                .min(self.compressed_bytes),
            format!("Downloading {distro} runtime…"),
        );
        let mut actual_length = regular_file_length(partial).unwrap_or(0);
        if path_exists(partial) && regular_file_length(partial).is_none() {
            remove_path_synced(partial)?;
            remove_path_synced(checkpoint)?;
            actual_length = 0;
        } else if actual_length > self.compressed_bytes {
            // A full-size or overlong `.part` is never a valid resume prefix.
            // Discard only this disposable download state; the runtime roots
            // are not touched.
            remove_path_synced(partial)?;
            remove_path_synced(checkpoint)?;
            actual_length = 0;
        }
        let checkpoint_length = fs::read_to_string(checkpoint)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|length| *length <= actual_length && *length <= self.compressed_bytes)
            .unwrap_or(0);
        // A missing/invalid checkpoint means the tail cannot be trusted. It
        // is safer to lose that prefix than to ask the server for bytes after
        // a possibly torn write.
        if actual_length != checkpoint_length {
            let file = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(partial)?;
            file.set_len(checkpoint_length)?;
            file.sync_all()?;
        }
        let mut downloaded = checkpoint_length;
        if downloaded == self.compressed_bytes {
            return self.commit_download(archive, partial, checkpoint, report);
        }
        if downloaded == 0 {
            remove_path_synced(checkpoint)?;
        }
        if let Some(parent) = partial.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut buffer = vec![0u8; 256 * 1024];
        let mut checkpointed = downloaded;
        let mut last = Instant::now();
        let mut seg_start = 0u64;

        for segment in segments {
            let seg_end = seg_start + segment.compressed_bytes;
            if downloaded >= seg_end {
                seg_start = seg_end;
                continue;
            }
            let seg_offset = downloaded - seg_start;
            let mut request = client.get(segment.url);
            if seg_offset > 0 {
                request = request.header(reqwest::header::RANGE, format!("bytes={seg_offset}-"));
            }
            // As a reqwest error, a server's brief 5xx is waited out too.
            let mut response = request.send()?.error_for_status()?;
            let ranged_end =
                download_response_end(&response, seg_offset, segment.compressed_bytes)?;
            let resume = ranged_end.is_some();
            if !resume && seg_offset > 0 {
                // A full response replaces this segment's old prefix. Its
                // checkpoint must rewind before truncation, even if the
                // process dies mid-write.
                if seg_start == 0 {
                    remove_path_synced(checkpoint)?;
                } else {
                    write_atomic(checkpoint, seg_start.to_string().as_bytes())?;
                }
                downloaded = seg_start;
                checkpointed = seg_start;
            }
            let mut file = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(partial)?;
            if !resume && seg_offset > 0 {
                file.set_len(seg_start)?;
                file.sync_all()?;
            }
            file.seek(io::SeekFrom::Start(downloaded))?;

            let seg_limit = seg_start + ranged_end.unwrap_or(segment.compressed_bytes);
            let mut live_hash = if segment.sha256.is_some() && downloaded == seg_start {
                Some(Sha256::new())
            } else {
                None
            };
            let save_checkpoint = |file: &fs::File, length: u64| -> anyhow::Result<()> {
                file.sync_all()?;
                write_atomic(checkpoint, length.to_string().as_bytes())
            };
            loop {
                let count = match response.read(&mut buffer) {
                    Ok(count) => count,
                    Err(error) => {
                        if downloaded > checkpointed {
                            save_checkpoint(&file, downloaded)?;
                        }
                        return Err(error.into());
                    }
                };
                if count == 0 {
                    break;
                }
                downloaded = downloaded.saturating_add(count as u64);
                anyhow::ensure!(
                    downloaded <= seg_limit,
                    "Runtime response exceeds the expected byte range"
                );
                file.write_all(&buffer[..count])?;
                if let Some(hash) = live_hash.as_mut() {
                    hash.update(&buffer[..count]);
                }
                // Checkpoint only after the data file is synced. A process
                // death before the next checkpoint merely loses the current
                // interval; it can never cause a later Range request to skip
                // unknown bytes.
                if downloaded.saturating_sub(checkpointed) >= 4 * 1024 * 1024 {
                    save_checkpoint(&file, downloaded)?;
                    checkpointed = downloaded;
                }
                if control.gate.is_closed() {
                    save_checkpoint(&file, downloaded)?;
                    anyhow::bail!(SetupStopped);
                }
                if last.elapsed() >= Duration::from_secs(1) {
                    let progress = 5
                        + ((downloaded.saturating_mul(40) / self.compressed_bytes.max(1)) as u16)
                            .min(40);
                    downloading(
                        progress,
                        downloaded,
                        format!(
                            "Downloading {distro} runtime: {} / {} MiB",
                            downloaded / 1_048_576,
                            self.compressed_bytes / 1_048_576
                        ),
                    );
                    last = Instant::now();
                }
            }
            if downloaded < seg_end {
                save_checkpoint(&file, downloaded)?;
                // A body that ended cleanly but short (a proxy's
                // Content-Length, a close-delimited cut) must resume like a
                // dropped connection: the streaming unpacker is still waiting
                // for these bytes.
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Runtime download ended before the archive was complete",
                )
                .into());
            }
            if let Some(expected_sha256) = segment.sha256 {
                file.sync_all()?;
                let actual_sha256 = match live_hash {
                    Some(hash) => format!("{:x}", hash.finalize()),
                    None => hash_file_slice(partial, seg_start, segment.compressed_bytes)?,
                };
                if actual_sha256 != expected_sha256 {
                    if seg_start == 0 {
                        remove_path_synced(checkpoint)?;
                    } else {
                        write_atomic(checkpoint, seg_start.to_string().as_bytes())?;
                    }
                    file.set_len(seg_start)?;
                    file.sync_all()?;
                    anyhow::bail!("Runtime part SHA-256 mismatch");
                }
            }
            save_checkpoint(&file, downloaded)?;
            checkpointed = downloaded;
            seg_start = seg_end;
        }
        if downloaded == self.compressed_bytes {
            return self.commit_download(archive, partial, checkpoint, report);
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Runtime download ended before the archive was complete",
        )
        .into())
    }

    fn commit_download(
        &self,
        archive: &Path,
        partial: &Path,
        checkpoint: &Path,
        report: &impl Fn(ProvisioningSnapshot),
    ) -> anyhow::Result<()> {
        let distro = self.distro().short_name();
        Self::emit(
            report,
            ProvisioningPhase::Downloading,
            45,
            format!("{distro} runtime download complete; checking it…"),
        );
        if let Err(error) = self.verify(partial) {
            let _ = remove_path_synced(partial);
            let _ = remove_path_synced(checkpoint);
            return Err(error);
        }
        if path_exists(archive) {
            remove_path_synced(archive)?;
        }
        rename_synced(partial, archive)?;
        remove_path_synced(checkpoint)
    }
}

/// Validate a download's framing before writing to a partial file. A ranged
/// response returns its exclusive end. A full response always starts at zero.
pub(crate) fn download_response_end(
    response: &reqwest::blocking::Response,
    offset: u64,
    expected_size: u64,
) -> anyhow::Result<Option<u64>> {
    let status = response.status();
    if status == reqwest::StatusCode::OK {
        anyhow::ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= expected_size),
            "Download response exceeds the expected size"
        );
        return Ok(None);
    }
    anyhow::ensure!(
        offset > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT,
        "Unexpected download response status {status}"
    );
    let (start, end, total) = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
        .ok_or_else(|| anyhow::anyhow!("Server returned no valid Content-Range"))?;
    anyhow::ensure!(
        start == offset && total == expected_size && end >= start && end < total,
        "Server returned an invalid download range"
    );
    anyhow::ensure!(
        response
            .content_length()
            .is_none_or(|length| length == end - start + 1),
        "Server Content-Length disagrees with Content-Range"
    );
    Ok(Some(end + 1))
}

/// Bytes this process may still write to the file system holding `path`.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn available_bytes(path: &Path) -> anyhow::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `stats` is writable.
    let status = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    anyhow::ensure!(status == 0, "Could not read how full the disk is");
    // SAFETY: statvfs succeeded, so it filled `stats` in.
    let stats = unsafe { stats.assume_init() };
    Ok(stats.f_bavail.saturating_mul(stats.f_frsize))
}

fn hash_file_slice(path: &Path, offset: u64, length: u64) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    file.seek(io::SeekFrom::Start(offset))?;
    let mut hash = Sha256::new();
    let mut remaining = length;
    let mut buffer = vec![0u8; 256 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buffer.len());
        let count = file.read(&mut buffer[..want])?;
        anyhow::ensure!(count > 0, "Unexpected EOF while verifying runtime part");
        hash.update(&buffer[..count]);
        remaining -= count as u64;
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let value = value.trim();
    let value = value.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn reset_staging(staging: &Path) -> anyhow::Result<()> {
    if path_exists(staging) {
        remove_path_synced(staging)?;
    }
    fs::create_dir_all(staging)?;
    sync_parent_directory(staging)?;
    sync_directory(staging)?;
    Ok(())
}

/// Reader over a channel of decoded chunks; a closed channel is the end.
struct ChunkReader {
    chunks: mpsc::Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    position: usize,
}

impl Read for ChunkReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.position == self.chunk.len() {
            match self.chunks.recv() {
                Ok(Ok(chunk)) => {
                    self.chunk = chunk;
                    self.position = 0;
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return Ok(0),
            }
        }
        let count = buf.len().min(self.chunk.len() - self.position);
        buf[..count].copy_from_slice(&self.chunk[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// Largest zstd window accepted (128 MiB of decoder memory); the packager
/// compresses with exactly this long-distance window.
const ZSTD_WINDOW_LOG_MAX: u32 = 27;

type Sniffed<R> = io::Chain<io::Cursor<Vec<u8>>, R>;

/// The runtime stream's compression, told apart by its magic bytes so the
/// cached file names can stay the same across formats.
enum RuntimeDecoder<R: Read> {
    Xz(xz2::read::XzDecoder<Sniffed<R>>),
    Zstd(zstd::stream::read::Decoder<'static, io::BufReader<Sniffed<R>>>),
}

impl<R: Read> RuntimeDecoder<R> {
    fn new(mut input: R) -> io::Result<Self> {
        let mut magic = vec![0u8; ZSTD_MAGIC.len()];
        input.read_exact(&mut magic)?;
        let zstd = magic == ZSTD_MAGIC;
        let input = io::Cursor::new(magic).chain(input);
        Ok(if zstd {
            let mut decoder = zstd::stream::read::Decoder::new(input)?;
            decoder.window_log_max(ZSTD_WINDOW_LOG_MAX)?;
            Self::Zstd(decoder)
        } else {
            Self::Xz(xz2::read::XzDecoder::new(input))
        })
    }

    fn into_inner(self) -> R {
        match self {
            Self::Xz(decoder) => decoder.into_inner().into_inner().1,
            Self::Zstd(decoder) => decoder.finish().into_inner().into_inner().1,
        }
    }
}

impl<R: Read> Read for RuntimeDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Xz(decoder) => decoder.read(buf),
            Self::Zstd(decoder) => decoder.read(buf),
        }
    }
}

/// Decompress on its own thread so decoding and writing files use two cores
/// instead of taking turns on one. The thread hands back `input` once the
/// compressed stream ends; a decode error reaches the reader before it exits.
fn spawn_decoder<R: Read + Send + 'static>(
    input: R,
) -> (ChunkReader, std::thread::JoinHandle<io::Result<R>>) {
    let (sender, chunks) = mpsc::sync_channel::<io::Result<Vec<u8>>>(16);
    let handle = std::thread::Builder::new()
        .name("portal-decode".into())
        .spawn(move || {
            let mut decoder = match RuntimeDecoder::new(input) {
                Ok(decoder) => decoder,
                Err(error) => {
                    let _ = sender.send(Err(io::Error::new(error.kind(), error.to_string())));
                    return Err(error);
                }
            };
            loop {
                let mut chunk = vec![0u8; 1024 * 1024];
                let count = match decoder.read(&mut chunk) {
                    Ok(count) => count,
                    Err(error) => {
                        let _ = sender.send(Err(io::Error::new(error.kind(), error.to_string())));
                        return Err(error);
                    }
                };
                if count == 0 {
                    return Ok(decoder.into_inner());
                }
                chunk.truncate(count);
                if sender.send(Ok(chunk)).is_err() {
                    return Err(io::Error::other("runtime unpacker stopped"));
                }
            }
        })
        .expect("spawn runtime decoder");
    (
        ChunkReader {
            chunks,
            chunk: Vec::new(),
            position: 0,
        },
        handle,
    )
}

/// The download stopped at a closed gate, with its bytes safe on disk.
#[derive(Debug)]
struct SetupStopped;

impl std::fmt::Display for SetupStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Setup was paused")
    }
}

impl std::error::Error for SetupStopped {}

/// Holds the unpacker at the gate, and counts the archive bytes it has read.
#[derive(Clone, Default)]
struct UnpackControl {
    gate: Arc<SetupGate>,
    read: Arc<AtomicU64>,
}

impl UnpackControl {
    fn reader<R>(&self, inner: R) -> GatedReader<R> {
        GatedReader {
            inner,
            control: self.clone(),
        }
    }
}

struct GatedReader<R> {
    inner: R,
    control: UnpackControl,
}

impl<R: Read> Read for GatedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.control
            .gate
            .pass()
            .map_err(|SetupCancelled| io::Error::other(SetupCancelled))?;
        let count = self.inner.read(buf)?;
        self.control.read.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }
}

struct HashingReader<R> {
    inner: R,
    hash: Sha256,
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buf)?;
        self.hash.update(&buf[..count]);
        Ok(count)
    }
}

/// Reads the `.part` file as the download grows it, up to the pinned size,
/// waiting at its end for more bytes. Gives up when cancelled or when the
/// download restarted into a new file.
struct FollowReader {
    partial: PathBuf,
    archive: PathBuf,
    file: Option<fs::File>,
    position: u64,
    length: u64,
    abort: Arc<AtomicBool>,
}

impl Read for FollowReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.length {
            return Ok(0);
        }
        let want = buf.len().min((self.length - self.position) as usize);
        loop {
            if self.abort.load(Ordering::Relaxed) {
                return Err(io::Error::other("streaming extraction cancelled"));
            }
            let Some(file) = self.file.as_mut() else {
                // A finished download has already been renamed.
                match fs::File::open(&self.partial).or_else(|_| fs::File::open(&self.archive)) {
                    Ok(file) => self.file = Some(file),
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
                continue;
            };
            let count = file.read(&mut buf[..want])?;
            if count > 0 {
                self.position += count as u64;
                return Ok(count);
            }
            if !same_file(file, &self.partial) && !same_file(file, &self.archive) {
                return Err(io::Error::other("runtime download restarted"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Give the rootfs owner (Portal's own uid) back read, write and search
/// access to a rootfs directory. The rootfs top directory is the guest's `/`,
/// and a fake-root chmod reaches the real directory: Arch's systemd ships
/// `z / 555` (tmpfiles.d/root.conf), which pacman's tmpfiles hook applies
/// after installs. Real root ignores the missing write bit, but Portal does
/// not, so it could no longer write its markers there.
pub fn restore_owner_access(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = match fs::symlink_metadata(directory) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let mode = metadata.permissions().mode() & 0o7777;
        if metadata.is_dir() && mode & 0o700 != 0o700 {
            fs::set_permissions(directory, fs::Permissions::from_mode(mode | 0o700))?;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
    }
    Ok(())
}

#[cfg(unix)]
fn same_file(file: &fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), fs::metadata(path)) {
        (Ok(open), Ok(named)) => open.dev() == named.dev() && open.ino() == named.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_file: &fs::File, path: &Path) -> bool {
    path_exists(path)
}

/// Unpacks the runtime into staging while it downloads. The compressed bytes
/// are hashed as they are read, and the tree is used only when that hash is
/// the pinned SHA-256: a resumed, rewritten or torn `.part` can at worst cost
/// a normal extraction afterwards, never a wrong image.
struct StreamingExtract {
    abort: Arc<AtomicBool>,
    entries: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<anyhow::Result<String>>>,
}

impl StreamingExtract {
    fn start(
        length: u64,
        partial: &Path,
        archive: &Path,
        staging: &Path,
        control: &UnpackControl,
    ) -> anyhow::Result<Self> {
        reset_staging(staging)?;
        control.read.store(0, Ordering::Relaxed);
        let abort = Arc::new(AtomicBool::new(false));
        let entries = Arc::new(AtomicU64::new(0));
        let follow = FollowReader {
            partial: partial.to_path_buf(),
            archive: archive.to_path_buf(),
            file: None,
            position: 0,
            length,
            abort: abort.clone(),
        };
        let follow = control.reader(follow);
        let staging = staging.to_path_buf();
        let count = entries.clone();
        let handle = std::thread::Builder::new()
            .name("portal-unpack".into())
            .spawn(move || -> anyhow::Result<String> {
                let (reader, decoder) = spawn_decoder(HashingReader {
                    inner: follow,
                    hash: Sha256::new(),
                });
                let mut tar = tar::Archive::new(reader);
                for entry in tar.entries()? {
                    anyhow::ensure!(entry?.unpack_in(&staging)?, "Unsafe runtime archive path");
                    count.fetch_add(1, Ordering::Relaxed);
                }
                io::copy(&mut tar.into_inner(), &mut io::sink())?;
                let mut hashing = decoder
                    .join()
                    .map_err(|_| anyhow::anyhow!("Runtime decoder panicked"))??;
                // Any bytes after the xz stream belong to the archive too.
                io::copy(&mut hashing, &mut io::sink())?;
                Ok(format!("{:x}", hashing.hash.finalize()))
            })?;
        Ok(Self {
            abort,
            entries,
            handle: Some(handle),
        })
    }

    /// Wait for the unpack after the download completed; true when staging
    /// holds exactly the pinned archive's contents.
    fn finish(mut self, sha256: &str, progress: &impl Fn(u64)) -> bool {
        let Some(handle) = self.handle.take() else {
            return false;
        };
        let mut last = Instant::now();
        progress(self.entries.load(Ordering::Relaxed));
        while !handle.is_finished() {
            std::thread::sleep(Duration::from_millis(100));
            if last.elapsed() >= Duration::from_secs(1) {
                progress(self.entries.load(Ordering::Relaxed));
                last = Instant::now();
            }
        }
        match handle.join() {
            Ok(Ok(digest)) if digest == sha256 => true,
            Ok(Ok(_)) => {
                log::warn!("Streamed runtime did not match its SHA-256; unpacking again");
                false
            }
            Ok(Err(error)) => {
                log::warn!("Streamed runtime unpack failed: {error:#}; unpacking again");
                false
            }
            Err(_) => {
                log::warn!("Streamed runtime unpack panicked; unpacking again");
                false
            }
        }
    }
}

impl Drop for StreamingExtract {
    fn drop(&mut self) {
        // Never leave a writer in staging behind for the next attempt.
        self.abort.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn regular_file_length(path: &Path) -> Option<u64> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    Some(metadata.len())
}

fn sync_directory(directory: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(directory)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
    }
    Ok(())
}

/// Persist the directory entry containing path. Android/Linux use a real
/// directory fsync; Windows has no portable equivalent for this host-side
/// test path, so the helper is deliberately a no-op there.
fn sync_parent_directory(path: &Path) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_directory(parent)
}

fn rename_synced(from: &Path, to: &Path) -> anyhow::Result<()> {
    fs::rename(from, to)?;
    sync_parent_directory(from)?;
    sync_parent_directory(to)?;
    Ok(())
}

fn remove_path_synced(path: &Path) -> anyhow::Result<()> {
    if !path_exists(path) {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_dir() {
        remove_dir_tree(path)?;
    } else {
        fs::remove_file(path)?;
    }
    sync_parent_directory(path)
}

/// `remove_dir_all` that also removes a tree whose directories a guest
/// chmod left without owner write (an old runtime with Arch's `/` at 555).
fn remove_dir_tree(path: &Path) -> io::Result<()> {
    if fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    let mut pending = vec![path.to_path_buf()];
    while let Some(directory) = pending.pop() {
        if restore_owner_access(&directory).is_ok() {
            if let Ok(entries) = fs::read_dir(&directory) {
                pending.extend(
                    entries
                        .flatten()
                        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                        .map(|entry| entry.path()),
                );
            }
        }
    }
    fs::remove_dir_all(path)
}

fn next_available_path(base: &Path, prefix: &str) -> PathBuf {
    let first = base.join(prefix);
    if !path_exists(&first) {
        return first;
    }
    for index in 1u64.. {
        let candidate = base.join(format!("{prefix}.{index}"));
        if !path_exists(&candidate) {
            return candidate;
        }
    }
    unreachable!("exhausted Portal recovery path names")
}

fn quarantine_path(base: &Path, source: &Path, prefix: &str) -> anyhow::Result<()> {
    if !path_exists(source) {
        return Ok(());
    }
    let destination = next_available_path(base, prefix);
    rename_synced(source, &destination)
}

/// Shared durable file replacement for Portal-owned native state.
///
/// Renderer selection lives beside the app files rather than inside the
/// Debian tree, but it has the same crash-safety requirements as the runtime
/// markers. Keep both callers on this one implementation so Android/Linux
/// always get same-directory temp creation, atomic rename-over-existing, and
/// parent-directory durability.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    write_atomic_with(path, contents, replace_atomic)
}

fn write_atomic_with<F>(path: &Path, contents: &[u8], replace: F) -> anyhow::Result<()>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Path has no filename: {}", path.display()))?
        .to_string_lossy();
    let temporary = parent.join(format!(".{name}.tmp"));
    let mut file = fs::File::create(&temporary)?;
    file.write_all(contents)?;
    file.sync_all()?;
    // Unix rename replaces the destination as one directory operation. The
    // old marker therefore remains visible if the process dies before this
    // point, and the new marker is the only visible value afterwards. The
    // Windows fallback is isolated because its rename contract differs.
    replace(&temporary, path)?;
    sync_parent_directory(path)?;
    Ok(())
}

#[cfg(not(windows))]
fn replace_atomic(temporary: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(temporary, destination)
}

#[cfg(windows)]
fn replace_atomic(temporary: &Path, destination: &Path) -> io::Result<()> {
    // Windows does not provide the same rename-over-existing behavior used by
    // Android/Linux. This branch is only for host tests and development; the
    // production Android path above never unlinks the old marker first.
    if fs::symlink_metadata(destination).is_ok() {
        fs::remove_file(destination)?;
    }
    fs::rename(temporary, destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(directory: &Path, version: &str) -> (RuntimeArtifact, PathBuf) {
        let archive = directory.join(format!("{version}.tar.xz"));
        let encoder = xz2::write::XzEncoder::new(fs::File::create(&archive).unwrap(), 1);
        let mut tar = tar::Builder::new(encoder);
        for (path, value) in [
            (IMAGE_MARKER, version),
            ("usr/lib/os-release", "ID=debian\nVERSION_ID=\"13\"\n"),
            ("usr/bin/dpkg", "binary"),
            ("usr/bin/apt", "binary"),
            ("usr/bin/bash", "binary"),
            ("usr/bin/kwin_wayland", "binary"),
            ("usr/bin/plasmashell", "binary"),
            ("usr/bin/python3", "binary"),
            ("var/lib/dpkg/status", "Package: dpkg\n"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(value.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, path, value.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        let bytes = fs::read(&archive).unwrap();
        (
            RuntimeArtifact {
                version: version.to_string(),
                url: "http://127.0.0.1:1/not-used".to_string(),
                sha256: format!("{:x}", Sha256::digest(&bytes)),
                compressed_bytes: bytes.len() as u64,
                parts: Vec::new(),
            },
            archive,
        )
    }

    /// The same image recompressed as zstd, the current release format.
    fn zstd_fixture(directory: &Path, version: &str) -> (RuntimeArtifact, PathBuf) {
        let (xz, xz_archive) = fixture(directory, version);
        let mut tar = Vec::new();
        xz2::read::XzDecoder::new(fs::File::open(&xz_archive).unwrap())
            .read_to_end(&mut tar)
            .unwrap();
        let archive = directory.join(format!("{version}.tar.zst"));
        let bytes = zstd::stream::encode_all(&tar[..], 3).unwrap();
        fs::write(&archive, &bytes).unwrap();
        (
            RuntimeArtifact {
                sha256: format!("{:x}", Sha256::digest(&bytes)),
                compressed_bytes: bytes.len() as u64,
                ..xz
            },
            archive,
        )
    }

    #[test]
    fn zstd_runtime_extracts_like_xz() {
        let directory = tempfile::tempdir().unwrap();
        let (artifact, archive) = zstd_fixture(directory.path(), "zstd-image");
        let root = directory.path().join("root");
        extract_image(&artifact, &archive, &root);
        assert!(artifact.is_image_ready(&root));
    }

    #[test]
    fn streaming_extract_follows_a_growing_download() {
        let directory = tempfile::tempdir().unwrap();
        let (artifact, archive) = zstd_fixture(directory.path(), "streamed-image");
        let bytes = fs::read(&archive).unwrap();
        let partial = directory.path().join("download.part");
        let staging = directory.path().join("staging");
        let stream = StreamingExtract::start(
            artifact.compressed_bytes,
            &partial,
            &directory.path().join("download"),
            &staging,
            &UnpackControl::default(),
        )
        .unwrap();
        let mut file = fs::File::create(&partial).unwrap();
        for chunk in bytes.chunks(97) {
            file.write_all(chunk).unwrap();
            file.flush().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(stream.finish(&artifact.sha256, &|_| {}));
        artifact.seal_staging(&staging).unwrap();
        assert!(artifact.is_image_ready(&staging));
    }

    #[test]
    fn streaming_extract_rejects_other_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let (artifact, archive) = zstd_fixture(directory.path(), "rejected-image");
        let partial = directory.path().join("download.part");
        fs::copy(&archive, &partial).unwrap();
        let stream = StreamingExtract::start(
            artifact.compressed_bytes,
            &partial,
            &directory.path().join("download"),
            &directory.path().join("staging"),
            &UnpackControl::default(),
        )
        .unwrap();
        // Same image, but not the pinned digest: the tree must not be used.
        assert!(!stream.finish(&"0".repeat(64), &|_| {}));
    }

    fn extract_image(artifact: &RuntimeArtifact, archive: &Path, root: &Path) {
        artifact.extract(archive, root, &|_| {}).unwrap();
    }

    fn bootable_image(artifact: &RuntimeArtifact, archive: &Path, root: &Path) {
        extract_image(artifact, archive, root);
        artifact.mark_installation_complete(root).unwrap();
    }

    fn legacy_image(artifact: &RuntimeArtifact, archive: &Path, root: &Path) {
        extract_image(artifact, archive, root);
        fs::remove_file(root.join(IMAGE_READY_MARKER)).unwrap();
        fs::write(
            root.join(READY_MARKER),
            format!("{}\n{}\n", artifact.version, artifact.sha256),
        )
        .unwrap();
    }

    fn pending_name(base: &Path) -> PathBuf {
        base.join(PREVIOUS_PENDING_PREFIX)
    }

    #[test]
    fn atomic_legacy_marker_migration_keeps_old_marker_if_replace_is_interrupted() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join(READY_MARKER);
        let old = b"debian-v1\n0000000000000000000000000000000000000000000000000000000000000000\n";
        let new = b"debian-v1\n0000000000000000000000000000000000000000000000000000000000000000\nportal-installation-v1\n";
        fs::write(&marker, old).unwrap();

        let error = write_atomic_with(&marker, new, |_temporary, _destination| {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "fault injected before rename",
            ))
        });
        assert!(error.is_err());
        assert_eq!(fs::read(&marker).unwrap(), old);

        write_atomic(&marker, new).unwrap();
        assert_eq!(fs::read(&marker).unwrap(), new);
        assert!(!path_exists(
            &temp.path().join(".portal-runtime-complete.tmp")
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn atomic_marker_is_either_old_or_new_when_post_rename_durability_fails() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join(READY_MARKER);
        let old = b"debian-v1\n0000000000000000000000000000000000000000000000000000000000000000\n";
        let new = b"debian-v1\n0000000000000000000000000000000000000000000000000000000000000000\nportal-installation-v1\n";
        fs::write(&marker, old).unwrap();

        let error = write_atomic_with(&marker, new, |temporary, destination| {
            fs::rename(temporary, destination)?;
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "fault injected after atomic replacement",
            ))
        });
        assert!(error.is_err());
        // Once Unix rename has happened, the destination is the complete new
        // marker; there is never a missing-marker interval to observe.
        assert_eq!(fs::read(&marker).unwrap(), new);
    }

    #[test]
    fn parent_directory_sync_is_host_testable() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("marker");
        fs::write(&path, b"durable").unwrap();
        sync_parent_directory(&path).unwrap();
        sync_directory(temp.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn installation_marker_is_written_after_the_guest_made_its_root_read_only() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "read-only-root-v1");
        let root = temp.path().join("runtime-B");
        extract_image(&artifact, &archive, &root);
        // systemd-tmpfiles' `z / 555`, applied through the guest engine.
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();

        artifact.mark_installation_complete(&root).unwrap();

        assert!(artifact.is_bootable(&root));
        let mode = fs::metadata(&root).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn runtime_classification_requires_portal_provenance() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "classification-v1");
        let root = temp.path().join("runtime-B");

        extract_image(&artifact, &archive, &root);
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::ValidatedImageOnly
        );

        fs::remove_file(root.join(IMAGE_READY_MARKER)).unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::Unknown,
            "a Debian-shaped tree without a Portal marker is not trusted"
        );

        fs::write(
            root.join(READY_MARKER),
            format!("{}\n{}\n", artifact.version, artifact.sha256),
        )
        .unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::LegacyPortal
        );

        fs::write(
            root.join(READY_MARKER),
            format!(
                "{}\n{}\n{}\n",
                artifact.version, artifact.sha256, INSTALLATION_MARKER
            ),
        )
        .unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::BootablePortal
        );

        fs::remove_file(root.join("usr/bin/apt")).unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::Invalid
        );
    }

    #[test]
    fn a_refused_certificate_is_not_called_offline() {
        for (error, message) in [
            (
                "error sending request: invalid peer certificate: Expired",
                "Waiting for a secure connection…",
            ),
            (
                "error sending request: dns error",
                "Waiting for an internet connection…",
            ),
        ] {
            assert_eq!(waiting_message(error), message);
        }
    }

    #[test]
    fn a_setup_from_an_older_image_starts_over() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let root = base.join("runtime-B");
        let (old, old_archive) = fixture(temp.path(), "debian-v1");
        let (new, new_archive) = fixture(temp.path(), "debian-v2");
        extract_image(&old, &old_archive, &root);
        assert_eq!(new.classify_runtime(&root), RuntimeClassification::Unknown);
        assert!(new.can_set_up(&root));

        // A deletion that was cut short must not block the next attempt.
        fs::create_dir_all(base.join(ABANDONED_RUNTIME).join("usr")).unwrap();
        fs::copy(&new_archive, base.join("portal-runtime.tar.xz")).unwrap();
        new.provision(&base, |_| {}).unwrap();
        assert!(new.is_image_ready(&root));
        let left: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["runtime-B"]);
    }

    #[test]
    fn a_setup_killed_while_changing_packages_starts_over() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("runtime-B");
        let (artifact, archive) = fixture(temp.path(), "debian-v1");
        extract_image(&artifact, &archive, &root);
        fs::remove_file(root.join("usr/bin/bash")).unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::Invalid
        );
        assert!(artifact.can_set_up(&root));
        fs::copy(&archive, temp.path().join("portal-runtime.tar.xz")).unwrap();
        artifact.provision(temp.path(), |_| {}).unwrap();
        assert!(artifact.is_image_ready(&root));
    }

    #[test]
    fn only_portals_own_unfinished_setup_is_replaceable() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "debian-v1");
        let finished = temp.path().join("finished");
        bootable_image(&artifact, &archive, &finished);
        assert!(!RuntimeArtifact::is_unfinished_setup(&finished));
        assert!(!artifact.can_set_up(&finished));
        // Even one whose completion marker is damaged.
        fs::write(finished.join(READY_MARKER), "").unwrap();
        assert!(!RuntimeArtifact::is_unfinished_setup(&finished));

        let foreign = temp.path().join("foreign");
        extract_image(&artifact, &archive, &foreign);
        fs::write(foreign.join(IMAGE_READY_MARKER), "something else").unwrap();
        assert!(!artifact.can_set_up(&foreign));
        fs::remove_file(foreign.join(IMAGE_READY_MARKER)).unwrap();
        assert!(!artifact.can_set_up(&foreign));
    }

    #[test]
    fn unmarked_structural_current_is_quarantined_without_replacing_previous() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "unknown-current-v1");
        let root = temp.path().join("runtime-B");
        let previous = temp.path().join(PREVIOUS_RUNTIME);
        let staging = temp.path().join("runtime-B.staging");

        extract_image(&artifact, &archive, &root);
        fs::remove_file(root.join(IMAGE_READY_MARKER)).unwrap();
        fs::write(root.join("current-user-data"), "keep unknown tree").unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::Unknown
        );

        bootable_image(&artifact, &archive, &previous);
        fs::write(previous.join("previous-only"), "proven-good").unwrap();
        extract_image(&artifact, &archive, &staging);

        artifact
            .promote_staging(temp.path(), &root, &staging)
            .unwrap();

        assert!(artifact.is_image_ready(&root));
        assert_eq!(
            artifact.classify_runtime(&previous),
            RuntimeClassification::BootablePortal
        );
        assert_eq!(
            fs::read_to_string(previous.join("previous-only")).unwrap(),
            "proven-good"
        );
        assert!(!root.join("current-user-data").exists());
        let unknown = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(UNKNOWN_RUNTIME_PREFIX)
            })
            .expect("unknown current must be quarantined");
        assert_eq!(
            fs::read_to_string(unknown.join("current-user-data")).unwrap(),
            "keep unknown tree"
        );
    }

    #[test]
    fn legacy_current_preserves_stronger_bootable_previous() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "legacy-current-v1");
        let root = temp.path().join("runtime-B");
        let previous = temp.path().join(PREVIOUS_RUNTIME);
        let staging = temp.path().join("runtime-B.staging");

        legacy_image(&artifact, &archive, &root);
        fs::write(root.join("legacy-user-data"), "keep legacy tree").unwrap();
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::LegacyPortal
        );
        bootable_image(&artifact, &archive, &previous);
        fs::write(previous.join("modern-recovery"), "keep modern recovery").unwrap();
        extract_image(&artifact, &archive, &staging);

        artifact
            .promote_staging(temp.path(), &root, &staging)
            .unwrap();

        assert!(artifact.is_image_ready(&root));
        assert!(artifact.is_bootable(&previous));
        assert_eq!(
            fs::read_to_string(previous.join("modern-recovery")).unwrap(),
            "keep modern recovery"
        );
        let preserved = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(PRESERVED_LEGACY_RUNTIME_PREFIX)
            })
            .expect("legacy Portal runtime must be preserved separately");
        assert!(artifact.is_legacy_complete(&preserved));
        assert_eq!(
            fs::read_to_string(preserved.join("legacy-user-data")).unwrap(),
            "keep legacy tree"
        );
    }

    #[test]
    fn image_only_current_never_replaces_bootable_previous() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "image-only-current-v1");
        let root = temp.path().join("runtime-B");
        let previous = temp.path().join(PREVIOUS_RUNTIME);
        let staging = temp.path().join("runtime-B.staging");

        extract_image(&artifact, &archive, &root);
        assert_eq!(
            artifact.classify_runtime(&root),
            RuntimeClassification::ValidatedImageOnly
        );
        bootable_image(&artifact, &archive, &previous);
        fs::write(previous.join("previous-only"), "proven-good").unwrap();
        extract_image(&artifact, &archive, &staging);

        artifact
            .promote_staging(temp.path(), &root, &staging)
            .unwrap();

        assert!(artifact.is_image_ready(&root));
        assert!(artifact.is_bootable(&previous));
        assert_eq!(
            fs::read_to_string(previous.join("previous-only")).unwrap(),
            "proven-good"
        );
    }

    #[test]
    fn pending_recovery_with_unknown_current_preserves_previous_and_pending() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "unknown-pending-v1");
        let root = temp.path().join("runtime-B");
        let previous = temp.path().join(PREVIOUS_RUNTIME);
        let pending = pending_name(temp.path());
        let staging = temp.path().join("runtime-B.staging");

        extract_image(&artifact, &archive, &root);
        fs::remove_file(root.join(IMAGE_READY_MARKER)).unwrap();
        fs::write(root.join("unknown-current"), "preserve me").unwrap();
        bootable_image(&artifact, &archive, &previous);
        fs::write(previous.join("previous-only"), "proven-good").unwrap();
        let pending_source = temp.path().join("pending-source");
        bootable_image(&artifact, &archive, &pending_source);
        fs::rename(&pending_source, &pending).unwrap();
        fs::write(pending.join("pending-only"), "proven-pending").unwrap();
        extract_image(&artifact, &archive, &staging);

        artifact
            .promote_staging(temp.path(), &root, &staging)
            .unwrap();

        assert!(artifact.is_image_ready(&root));
        assert!(artifact.is_bootable(&previous));
        assert!(artifact.is_bootable(&pending));
        assert_eq!(
            fs::read_to_string(previous.join("previous-only")).unwrap(),
            "proven-good"
        );
        assert_eq!(
            fs::read_to_string(pending.join("pending-only")).unwrap(),
            "proven-pending"
        );
    }

    #[test]
    fn valid_previous_survives_invalid_current_promotion() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "promotion-v1");
        let root = temp.path().join("runtime-B");
        let previous = temp.path().join(PREVIOUS_RUNTIME);
        let staging = temp.path().join("runtime-B.staging");

        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("untrusted-current"), "keep separate").unwrap();
        bootable_image(&artifact, &archive, &previous);
        fs::write(previous.join("previous-only"), "known-good").unwrap();
        extract_image(&artifact, &archive, &staging);

        artifact
            .promote_staging(temp.path(), &root, &staging)
            .unwrap();

        assert!(artifact.is_image_ready(&root));
        assert!(artifact.is_bootable(&previous));
        assert_eq!(
            fs::read_to_string(previous.join("previous-only")).unwrap(),
            "known-good"
        );
        assert!(!root.join("untrusted-current").exists());
        assert!(!fs::read_dir(temp.path()).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(INVALID_RUNTIME_PREFIX)));
    }

    #[test]
    fn valid_current_and_previous_rotate_only_after_staging_is_validated() {
        let temp = tempfile::tempdir().unwrap();
        let (artifact, archive) = fixture(temp.path(), "promotion-v2");
        let root = temp.path().join("runtime-B");
        let previous = temp.path().join(PREVIOUS_RUNTIME);
        let staging = temp.path().join("runtime-B.staging");

        bootable_image(&artifact, &archive, &root);
        fs::write(root.join("current-only"), "current").unwrap();
        bootable_image(&artifact, &archive, &previous);
        fs::write(previous.join("previous-only"), "previous").unwrap();
        extract_image(&artifact, &archive, &staging);

        artifact
            .promote_staging(temp.path(), &root, &staging)
            .unwrap();

        assert!(artifact.is_image_ready(&root));
        assert!(artifact.is_bootable(&previous));
        assert_eq!(
            fs::read_to_string(previous.join("current-only")).unwrap(),
            "current"
        );
        assert!(!previous.join("previous-only").exists());
        assert!(path_exists(&pending_name(temp.path())));
        artifact.mark_installation_complete(&root).unwrap();
        assert!(!path_exists(&pending_name(temp.path())));
    }

    #[test]
    fn interrupted_promotion_boundaries_converge_without_losing_valid_roots() {
        // Process death after parking the old previous root.
        {
            let temp = tempfile::tempdir().unwrap();
            let (artifact, archive) = fixture(temp.path(), "boundary-park");
            let root = temp.path().join("runtime-B");
            let previous = temp.path().join(PREVIOUS_RUNTIME);
            let staging = temp.path().join("runtime-B.staging");
            bootable_image(&artifact, &archive, &root);
            bootable_image(&artifact, &archive, &previous);
            fs::rename(&previous, pending_name(temp.path())).unwrap();
            extract_image(&artifact, &archive, &staging);

            artifact
                .promote_staging(temp.path(), &root, &staging)
                .unwrap();
            assert!(artifact.is_image_ready(&root));
            assert!(artifact.is_bootable(&previous));
            assert!(path_exists(&pending_name(temp.path())));
            artifact.mark_installation_complete(&root).unwrap();
            assert!(!path_exists(&pending_name(temp.path())));
        }

        // Process death after moving the valid current root to previous.
        {
            let temp = tempfile::tempdir().unwrap();
            let (artifact, archive) = fixture(temp.path(), "boundary-rotate");
            let root = temp.path().join("runtime-B");
            let previous = temp.path().join(PREVIOUS_RUNTIME);
            let pending = pending_name(temp.path());
            let staging = temp.path().join("runtime-B.staging");
            bootable_image(&artifact, &archive, &previous);
            fs::rename(&previous, &pending).unwrap();
            bootable_image(&artifact, &archive, &root);
            extract_image(&artifact, &archive, &staging);
            // The current root is valid, the old valid backup is pending, and
            // the next promotion must keep both until the staged image lands.
            artifact
                .promote_staging(temp.path(), &root, &staging)
                .unwrap();
            assert!(artifact.is_image_ready(&root));
            assert!(artifact.is_bootable(&previous));
            assert!(path_exists(&pending));
            artifact.mark_installation_complete(&root).unwrap();
            assert!(!path_exists(&pending));
        }

        // Process death immediately after staging became the live image.
        {
            let temp = tempfile::tempdir().unwrap();
            let (artifact, archive) = fixture(temp.path(), "boundary-commit");
            let root = temp.path().join("runtime-B");
            let previous = temp.path().join(PREVIOUS_RUNTIME);
            let pending = pending_name(temp.path());
            let staging = temp.path().join("runtime-B.staging");
            let old_previous = temp.path().join("runtime-old-previous");
            bootable_image(&artifact, &archive, &root);
            bootable_image(&artifact, &archive, &previous);
            bootable_image(&artifact, &archive, &old_previous);
            fs::rename(&old_previous, &pending).unwrap();
            fs::remove_dir_all(&root).unwrap();
            extract_image(&artifact, &archive, &staging);
            fs::rename(&staging, &root).unwrap();
            // This is the next-launch recovery path: provision checks the
            // pending rotation before accepting the image-ready live root.
            artifact
                .provision(temp.path(), |_| {
                    panic!("committed staging must not download")
                })
                .unwrap();
            assert!(artifact.is_image_ready(&root));
            assert!(artifact.is_bootable(&previous));
            assert!(path_exists(&pending));
            artifact.mark_installation_complete(&root).unwrap();
            assert!(!path_exists(&pending));
        }
    }
}
