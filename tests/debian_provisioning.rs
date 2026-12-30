#[path = "../src/core/provisioning.rs"]
#[allow(dead_code)]
pub(crate) mod provisioning;
#[path = "../src/core/runtime.rs"]
#[allow(dead_code)]
mod runtime;

mod core {
    pub(crate) use super::provisioning;
    pub(crate) use localdesktop::core::{config, distro, setup_gate, update_sources};
}

#[path = "../src/android/update_net.rs"]
#[allow(dead_code)]
mod update_net;

use provisioning::{
    ProvisioningPhase, ProvisioningSnapshot, RuntimeArtifact, RuntimeArtifactPart, IMAGE_MARKER,
    IMAGE_READY_MARKER, PARTIAL_ARCHIVE, READY_MARKER,
};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

/// Answers every request the client makes, recording each request head. A
/// hard failure is retried, so a server that only answers once would leave the
/// retry on a closed port, which provisioning waits out as being offline.
fn serve(
    respond: impl Fn(&mut std::net::TcpStream, &str) + Send + 'static,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/runtime", listener.local_addr().unwrap());
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                request.push(byte[0]);
            }
            let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
            seen.lock().unwrap().push(request.clone());
            respond(&mut stream, &request);
        }
    });
    (url, requests)
}

#[test]
fn app_update_reads_small_json_and_rejects_oversized_json() {
    let (url, _) = serve(|stream, _| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
    });
    assert_eq!(
        update_net::get_json::<serde_json::Value>(&url).unwrap()["ok"],
        true
    );

    for chunked in [false, true] {
        let (url, _) = serve(move |stream, _| {
            let limit = 4 * 1024 * 1024;
            if chunked {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                    limit + 1
                );
                let _ = stream.write_all(&vec![b' '; limit + 1]);
                let _ = stream.write_all(b"\r\n0\r\n\r\n");
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    limit + 1
                );
            }
        });
        let error = update_net::get_json::<serde_json::Value>(&url).unwrap_err();
        assert!(
            error.to_string().contains("larger than expected"),
            "{error:#}"
        );
    }
}

#[test]
fn app_update_only_appends_a_verified_partial_response() {
    use core::update_sources::Download;
    use std::time::Duration;

    let payload = b"Portal fixture";
    let offset = 6;
    for valid in [true, false] {
        let (url, requests) = serve(move |stream, _| {
            let start = if valid { offset } else { offset + 1 };
            let _ = write!(
                stream,
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n",
                payload.len() - start,
                payload.len() - 1,
                payload.len(),
            );
            let _ = stream.write_all(&payload[start..]);
        });
        let download = Download {
            url,
            size: payload.len() as u64,
            sha256: format!("{:x}", Sha256::digest(payload)),
        };
        let temp = tempfile::tempdir().unwrap();
        let part = temp.path().join("Portal.apk.part");
        let dest = temp.path().join("Portal.apk");
        fs::write(&part, &payload[..offset]).unwrap();
        let result = update_net::download_verified(&download, &dest, Duration::ZERO, |_, _| {});
        let requests = requests.lock().unwrap();
        assert!(requests
            .iter()
            .all(|r| r.contains(&format!("range: bytes={offset}-"))));
        if valid {
            result.unwrap();
            assert_eq!(requests.len(), 1);
            assert_eq!(fs::read(&dest).unwrap(), payload);
            assert!(!part.exists());
        } else {
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains("invalid download range"),
                "{error:#}"
            );
            assert_eq!(requests.len(), 3);
            assert!(!dest.exists());
            assert_eq!(fs::read(&part).unwrap(), &payload[..offset]);
        }
    }
}

#[test]
fn dropped_response_resumes_even_before_the_first_periodic_checkpoint() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, archive) = fixture(temp.path(), "test-v1");
    let bytes = fs::read(archive).unwrap();
    let offset = bytes.len() / 2;
    let attempts = AtomicUsize::new(0);
    let (url, requests) = serve(move |stream, request| {
        let expected_range = format!("range: bytes={offset}-");
        let (headers, body) = match attempts.fetch_add(1, Ordering::Relaxed) {
            0 => (
                format!("200 OK\r\nContent-Length: {}\r\n", bytes.len()),
                &bytes[..offset],
            ),
            _ if request.contains(&expected_range) => (
                format!(
                    "206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {offset}-{}/{}\r\n",
                    bytes.len() - offset,
                    bytes.len() - 1,
                    bytes.len()
                ),
                &bytes[offset..],
            ),
            _ => (
                format!("200 OK\r\nContent-Length: {}\r\n", bytes.len()),
                bytes.as_slice(),
            ),
        };
        let _ = write!(stream, "HTTP/1.1 {headers}Connection: close\r\n\r\n");
        let _ = stream.write_all(body);
    });
    artifact.url = url;

    artifact.provision(temp.path(), |_| {}).unwrap();

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].contains("range:"));
    assert!(requests[1].contains(&format!("range: bytes={offset}-")));
    assert!(artifact.is_image_ready(&temp.path().join("runtime-B")));
}

#[test]
fn interrupted_download_resumes_and_servers_ignoring_ranges_restart_safely() {
    use std::io::Read;
    for supports_range in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let (mut artifact, archive) = fixture(temp.path(), "test-v1");
        let bytes = fs::read(&archive).unwrap();
        let offset = bytes.len() / 2;
        fs::write(temp.path().join("portal-runtime.tar.xz"), &bytes[..offset]).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        artifact.url = format!("http://{}/runtime", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(String::from_utf8(request)
                .unwrap()
                .to_lowercase()
                .contains(&format!("range: bytes={offset}-")));
            let body = if supports_range {
                &bytes[offset..]
            } else {
                &bytes[..]
            };
            let status = if supports_range {
                "206 Partial Content"
            } else {
                "200 OK"
            };
            // Content-Range is only valid on 206: the 200 fallback must not
            // carry it, so the client's range-ignoring path is genuinely hit.
            let range_header = if supports_range {
                format!(
                    "Content-Range: bytes {offset}-{}/{}\r\n",
                    bytes.len() - 1,
                    bytes.len()
                )
            } else {
                String::new()
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{range_header}Connection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        });
        artifact.provision(temp.path(), |_| {}).unwrap();
        server.join().unwrap();
        let root = temp.path().join("runtime-B");
        assert!(artifact.is_image_ready(&root));
        assert!(!artifact.is_bootable(&root));
        assert!(!temp.path().join(PARTIAL_ARCHIVE).exists());
        artifact.mark_installation_complete(&root).unwrap();
        assert!(artifact.is_bootable(&root));
    }
}

fn fixture(directory: &Path, version: &str) -> (RuntimeArtifact, std::path::PathBuf) {
    let archive = directory.join("image.xz");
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
            version: version.into(),
            url: "portal-test://not-used".into(),
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            compressed_bytes: bytes.len() as u64,
            parts: Vec::new(),
        },
        archive,
    )
}

#[test]
fn interrupted_extraction_is_not_ready_and_retries_from_staging() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let staging = temp.path().join("runtime-B.staging");
    fs::create_dir(&staging).unwrap();
    fs::write(staging.join("partial"), "interrupted").unwrap();
    assert!(!artifact.is_image_ready(&staging));
    artifact.extract(&archive, &staging, &|_| {}).unwrap();
    assert!(!staging.join("partial").exists());
    assert!(artifact.is_image_ready(&staging));
    assert!(!staging.join(READY_MARKER).exists());
    assert!(!artifact.is_bootable(&staging));
    assert!(!temp.path().join("runtime-B").exists());
}

#[test]
fn nonterminal_progress_can_never_claim_completion() {
    let snapshot = ProvisioningSnapshot::update(
        ProvisioningPhase::Finalising,
        100,
        "Finalising Portal installation…",
    );
    assert_eq!(snapshot.progress, 99);
    assert_eq!(snapshot.phase, ProvisioningPhase::Finalising);
    assert_eq!(
        ProvisioningSnapshot::complete("Portal installed").progress,
        100
    );
}

#[test]
fn legacy_completed_runtime_is_migrated_in_place_without_download() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let root = temp.path().join("runtime-B");
    artifact.extract(&archive, &root, &|_| {}).unwrap();
    fs::remove_file(root.join(IMAGE_READY_MARKER)).unwrap();
    fs::write(
        root.join(READY_MARKER),
        format!("{}\n{}\n", artifact.version, artifact.sha256),
    )
    .unwrap();
    fs::write(root.join("user-file"), "keep").unwrap();

    assert!(!artifact.is_bootable(&root));
    assert!(artifact.is_legacy_complete(&root));
    artifact
        .provision(temp.path(), |_| panic!("legacy runtime must not download"))
        .unwrap();
    artifact.mark_installation_complete(&root).unwrap();

    assert!(artifact.is_bootable(&root));
    assert_eq!(fs::read_to_string(root.join("user-file")).unwrap(), "keep");
    assert_eq!(
        fs::read_to_string(root.join(READY_MARKER))
            .unwrap()
            .lines()
            .nth(2),
        Some("portal-installation-v1")
    );
}

#[test]
fn invalid_resume_range_is_rejected_without_mutating_the_partial_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, archive) = fixture(temp.path(), "test-v1");
    let bytes = fs::read(&archive).unwrap();
    let offset = bytes.len() / 2;
    let partial = temp.path().join(PARTIAL_ARCHIVE);
    let prefix = bytes[..offset].to_vec();
    fs::write(&partial, &prefix).unwrap();
    fs::write(
        temp.path().join("portal-runtime.tar.xz.part.offset"),
        format!(
            "{offset}
"
        ),
    )
    .unwrap();

    let (url, requests) = serve(move |stream, _| {
        let _ = write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
            bytes.len() - offset,
            offset + 1,
            bytes.len() - 1,
            bytes.len()
        );
        let _ = stream.write_all(&bytes[offset..]);
    });
    artifact.url = url;

    assert!(artifact.provision(temp.path(), |_| {}).is_err());
    let requests = requests.lock().unwrap();
    assert!(!requests.is_empty());
    assert!(requests
        .iter()
        .all(|request| request.contains(&format!("range: bytes={offset}-"))));
    assert_eq!(fs::read(&partial).unwrap(), prefix);
    assert!(!temp.path().join("portal-runtime.tar.xz").exists());
    assert!(!temp.path().join("runtime-B").exists());
}

#[test]
fn incorrect_response_size_is_rejected_before_any_archive_is_committed() {
    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, archive) = fixture(temp.path(), "test-v1");
    let bytes = fs::read(&archive).unwrap();
    let (url, _) = serve(move |stream, _| {
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len() + 1
        );
        let _ = stream.write_all(&bytes);
    });
    artifact.url = url;

    assert!(artifact.provision(temp.path(), |_| {}).is_err());
    assert!(!temp.path().join("portal-runtime.tar.xz").exists());
    assert!(!temp.path().join(PARTIAL_ARCHIVE).exists());
    assert!(!temp.path().join("runtime-B").exists());
}

#[test]
fn completed_image_reuses_without_network_and_preserves_user_files() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let root = temp.path().join("runtime-B");
    artifact.extract(&archive, &root, &|_| {}).unwrap();
    artifact.mark_installation_complete(&root).unwrap();
    fs::write(root.join("user-file"), "keep").unwrap();
    artifact
        .provision(temp.path(), |_| panic!("Ready runtime must not download"))
        .unwrap();
    assert_eq!(fs::read_to_string(root.join("user-file")).unwrap(), "keep");
    assert!(artifact.is_bootable(&root));
}

#[test]
fn compatible_runtime_survives_artifact_revision_and_preserves_user_files() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let root = temp.path().join("runtime-B");
    artifact.extract(&archive, &root, &|_| {}).unwrap();
    artifact.mark_installation_complete(&root).unwrap();
    fs::write(root.join("user-installed-package"), "keep").unwrap();

    // The image is still a complete Debian 13 installation, but the APK now
    // points at a newer exact artifact identity.  Mutable runtime-B must be
    // reused without a download or rotation.
    let mut newer = fixture(temp.path(), "test-v2").0;
    newer.url = "portal-test://not-used".into();
    assert!(!newer.is_image_ready(&root));
    assert!(newer.is_bootable(&root));
    newer
        .provision(temp.path(), |_| {
            panic!("compatible runtime must not download")
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("user-installed-package")).unwrap(),
        "keep"
    );
}

#[test]
fn marked_but_corrupt_runtime_is_rejected_without_destructive_reprovisioning() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let root = temp.path().join("runtime-B");
    artifact.extract(&archive, &root, &|_| {}).unwrap();
    artifact.mark_installation_complete(&root).unwrap();
    fs::write(root.join("user-installed-package"), "keep").unwrap();
    fs::remove_file(root.join("usr/bin/bash")).unwrap();

    let error = artifact.provision(temp.path(), |_| {
        panic!("corrupt marked runtime must not download")
    });
    assert!(error.is_err());
    assert!(root.join(READY_MARKER).exists());
    assert!(!root.join("usr/bin/bash").exists());
    assert_eq!(
        fs::read_to_string(root.join("user-installed-package")).unwrap(),
        "keep"
    );
}

#[test]
fn rejects_wrong_version_and_corrupt_download_without_completion_marker() {
    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, archive) = fixture(temp.path(), "test-v1");
    let stage = temp.path().join("staging");
    artifact.version = "test-v2".into();
    assert!(artifact.extract(&archive, &stage, &|_| {}).is_err());
    assert!(!stage.join(READY_MARKER).exists());
    fs::OpenOptions::new()
        .append(true)
        .open(&archive)
        .unwrap()
        .write_all(b"corrupt")
        .unwrap();
    assert!(artifact.verify(&archive).is_err());
}

#[test]
fn malformed_completion_marker_is_never_bootable_and_valid_image_can_repair_it() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let root = temp.path().join("runtime-B");
    artifact.extract(&archive, &root, &|_| {}).unwrap();
    fs::write(root.join(READY_MARKER), "not-a-marker\n").unwrap();
    assert!(!artifact.is_bootable(&root));
    artifact
        .provision(temp.path(), |_| panic!("validated image needs no download"))
        .unwrap();
    artifact.mark_installation_complete(&root).unwrap();
    assert!(artifact.is_bootable(&root));
}

#[test]
fn a_damaged_system_still_counts_as_installed() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    let root = temp.path().join("runtime-B");
    artifact.extract(&archive, &root, &|_| {}).unwrap();
    assert!(!RuntimeArtifact::is_installed(&root));
    artifact.mark_installation_complete(&root).unwrap();
    // An update that was cut off between removing and writing a file.
    fs::remove_file(root.join("usr/bin/kwin_wayland")).unwrap();
    assert!(!artifact.is_bootable(&root));
    assert!(RuntimeArtifact::is_installed(&root));
    // So it is opened, not offered a setup that could replace or delete it.
    assert!(localdesktop::core::workspaces::system_ready(&root));
}

#[test]
fn full_size_wrong_hash_and_overlong_partial_are_discarded_before_retry() {
    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, archive) = fixture(temp.path(), "test-v1");
    let bytes = fs::read(&archive).unwrap();
    let mut wrong = bytes.clone();
    wrong[0] ^= 0xFF;
    fs::write(temp.path().join("portal-runtime.tar.xz"), wrong).unwrap();
    fs::write(
        temp.path().join(PARTIAL_ARCHIVE),
        vec![0u8; bytes.len() + 1],
    )
    .unwrap();
    artifact.url = "portal-test://not-used".into();
    let error = artifact.provision(temp.path(), |_| {});
    assert!(error.is_err());
    assert!(!temp.path().join("portal-runtime.tar.xz").exists());
    assert!(!temp.path().join(PARTIAL_ARCHIVE).exists());
    assert!(!temp.path().join("runtime-B").exists());
}

#[test]
fn crashed_rename_promotes_ready_staging_without_redownload() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "test-v1");
    // Simulate a crash between `rename(root, previous)` and
    // `rename(staging, root)`: no live root, but a READY-marked staging dir.
    let staging = temp.path().join("runtime-B.staging");
    artifact.extract(&archive, &staging, &|_| {}).unwrap();
    assert!(artifact.is_image_ready(&staging));
    artifact
        .provision(temp.path(), |snapshot| {
            let msg = snapshot.message;
            assert!(
                !msg.to_lowercase().contains("download"),
                "Ready staging must not download: {msg}"
            );
        })
        .unwrap();
    let root = temp.path().join("runtime-B");
    assert!(artifact.is_image_ready(&root));
    assert!(!artifact.is_bootable(&root));
    artifact.mark_installation_complete(&root).unwrap();
    assert!(artifact.is_bootable(&root));
    assert!(!staging.exists());
}

/// Unpacking overlaps the download, so a stopped download can leave a tree
/// that passes the layout check without its last files.
#[test]
fn staging_without_image_marker_is_unpacked_again() {
    let temp = tempfile::tempdir().unwrap();
    let (artifact, archive) = fixture(temp.path(), "validated-staging-v1");
    let staging = temp.path().join("runtime-B.staging");
    artifact.extract(&archive, &staging, &|_| {}).unwrap();
    fs::remove_file(staging.join(IMAGE_READY_MARKER)).unwrap();
    fs::write(staging.join("leftover"), "").unwrap();
    fs::copy(&archive, temp.path().join("portal-runtime.tar.xz")).unwrap();

    artifact.provision(temp.path(), |_| {}).unwrap();

    let root = temp.path().join("runtime-B");
    assert!(artifact.is_image_ready(&root));
    assert!(!root.join("leftover").exists());
    assert!(!staging.exists());
}

#[test]
fn successful_provision_quarantines_unmarked_current_and_invalid_previous() {
    use std::io::Read;
    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, archive) = fixture(temp.path(), "test-v1");
    let bytes = fs::read(&archive).unwrap();
    // Seed a live runtime plus a stale `.previous` slot, then remove the
    // live marker so provision must re-extract. The live tree is structurally
    // Debian-compatible but unmarked, so it must be quarantined rather than
    // promoted as a recovery runtime.
    // (The version string stays test-v1: the fixture bytes only validate as
    // test-v1.)
    artifact
        .extract(&archive, &temp.path().join("runtime-B"), &|_| {})
        .unwrap();
    artifact
        .mark_installation_complete(&temp.path().join("runtime-B"))
        .unwrap();
    fs::create_dir_all(temp.path().join("runtime-B.previous")).unwrap();
    fs::write(temp.path().join("runtime-B.previous/stale"), "old").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    artifact.url = format!("http://{}/runtime", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        while !request.ends_with(b"\r\n\r\n") {
            if stream.read_exact(&mut byte).is_err() {
                break;
            }
            request.push(byte[0]);
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        )
        .unwrap();
        use std::io::Write;
        stream.write_all(&bytes).unwrap();
    });
    // Invalidate the live root so provision must re-extract, then confirm the
    // replacement is committed without trusting either unmarked/invalid tree.
    fs::remove_file(temp.path().join(format!("runtime-B/{READY_MARKER}"))).unwrap();
    fs::remove_file(temp.path().join(format!("runtime-B/{IMAGE_READY_MARKER}"))).unwrap();
    artifact.provision(temp.path(), |_| {}).unwrap();
    server.join().unwrap();
    let root = temp.path().join("runtime-B");
    assert!(artifact.is_image_ready(&root));
    artifact.mark_installation_complete(&root).unwrap();
    assert!(artifact.is_bootable(&root));
    assert!(!temp.path().join("runtime-B.previous").exists());
    let unknown = temp.path().join("runtime-B.unknown");
    assert!(unknown.exists());
    assert!(unknown.join("usr/bin/bash").exists());
    assert!(!unknown.join(READY_MARKER).exists());
}

#[test]
fn source_routes_only_release_image_and_preserves_session_handoff() {
    let setup = include!("support/guest_setup.rs");
    let provisioning = include_str!("../src/core/provisioning.rs");
    let run = include_str!("../src/android/app/run.rs");
    let compose = include_str!("../src/android/kotlin/app/polarbear/ComposeOverlay.kt");
    let setup_screen =
        include_str!("../src/android/kotlin/app/polarbear/setup/PortalSetupScreen.kt");
    let config_full = include_str!("../src/core/config.rs");
    // Production defaults live above the unit-test module; legacy migration
    // fixtures below `#[cfg(test)]` intentionally mention old managers.
    let config = config_full
        .split("mod tests {")
        .next()
        .unwrap_or(config_full);
    for removed in ["setup_arch_fs", "ARCH_FS_ARCHIVE", "install_dependencies"] {
        assert!(!setup.contains(removed), "{removed} remains in setup");
        assert!(!config.contains(removed), "{removed} remains in defaults");
    }
    assert!(setup.contains("Box::new(setup_debian_runtime)"));
    assert!(setup.contains("sync_session_runtime_files(fs_root)"));
    assert!(setup.contains("migrate_multiarch_dpkg_info"));
    assert!(setup.contains("dpkg-info-multiarch-v1"));
    assert!(setup.contains("dpkg-info-unqualified-v1"));
    assert!(setup.contains("pam-auth-update --package --force"));
    assert!(setup.contains("sync_base_files_defaults"));
    assert!(setup.contains("repair_base_files_runtime_links"));
    for function in [
        "sync_android_timezone(fs_root)",
        "sync_guest_network_config(fs_root)",
        "sync_firefox_config(fs_root)",
        "PORTAL_IME_BRIDGE",
    ] {
        assert!(setup.contains(function));
    }
    assert!(setup.contains("on_complete();"));
    assert!(setup.contains("artifact.provision_through("));
    assert!(setup.contains("mark_installation_complete"));
    assert!(setup.contains("build_committed_wayland_backend"));
    assert!(setup.contains("run_all_stages(stages(), &options, &registration)"));
    assert!(setup.contains("pub fn begin_install(plan_json: &str) -> bool"));
    assert!(setup.contains("persist_plan_before_start(Some(proposed), false)"));
    assert!(compose.contains("nativeBeginInstall"));
    assert!(compose.contains("updateInstallState"));
    assert!(compose.contains("dismissForRuntimeRecovery"));
    assert!(setup_screen.contains("ComposeOverlay.beginInstall(plan)"));
    assert!(setup_screen.contains("InstallPlan.fromSelections("));
    assert!(!setup_screen.contains("FAKE_INSTALL_DURATION_MS"));
    assert!(provisioning.contains("replace_atomic"));
    assert!(provisioning.contains("sync_parent_directory"));
    assert!(provisioning.contains("PREVIOUS_PENDING_PREFIX"));
    assert!(provisioning.contains("quarantine_path"));
    assert!(provisioning.contains("RuntimeClassification"));
    assert!(provisioning.contains("is_trusted_recovery"));
    assert!(provisioning.contains("UNKNOWN_RUNTIME_PREFIX"));
    assert!(provisioning.contains("PRESERVED_LEGACY_RUNTIME_PREFIX"));
    assert!(!provisioning.contains("is_known_valid_runtime"));
    assert!(run.contains("build_committed_wayland_backend"));
    assert!(run.contains("enter_committed_install_runtime_error"));
    assert!(run.contains("pending_runtime_error_page"));
    assert!(run.contains("dismiss_for_runtime_recovery"));
    let handoff = run
        .split("fn handle_setup_complete")
        .nth(1)
        .and_then(|source| source.split("impl ApplicationHandler").next())
        .expect("setup handoff function must remain present");
    assert!(
        !handoff.contains("guest::setup::setup("),
        "immediate first-install handoff must not replay setup stages"
    );
    assert!(!handoff.contains("run_all_stages"));
    assert!(handoff.contains("let resume_failed"));
    assert!(handoff.contains("!resume_wayland"));
    assert!(handoff.contains("enter_committed_install_runtime_error"));
    let lifecycle = include_str!("../src/android/app/build.rs");
    assert!(lifecycle.contains("webview_handoff::complete_setup"));
    assert!(include_str!("../src/android/guest/launch.rs")
        .contains("RuntimeArtifact::is_installed(rootfs)"));
    let main = include_str!("../src/android/main.rs");
    // The workspace is chosen before anything derives a path from it, and
    // Portal starts without reading keyboard data the workspace may lack.
    assert!(main.find("workspaces::activate(") < main.find("ApplicationContext::build"));
    assert!(!main.contains("XKB_CONFIG_ROOT"));
    let keymap = localdesktop::core::keymap::US;
    assert!(keymap.starts_with("xkb_keymap {") && !keymap.contains("include \""));
    let support = include_bytes!("../assets/guest-arm64/localdesktop-crash-handler.so");
    assert_eq!(&support[..4], b"\x7fELF");
    assert_eq!(u16::from_le_bytes([support[18], support[19]]), 183); // AArch64
                                                                     // sigaction is interposed so KCrash's handler runs after the report.
    for symbol in [
        b"fstat\0".as_slice(),
        b"fstat64\0".as_slice(),
        b"sigaction\0".as_slice(),
        b"LOCALDESKTOP_CRASH_EXE\0".as_slice(),
    ] {
        assert!(support.windows(symbol.len()).any(|bytes| bytes == symbol));
    }
    assert!(setup.contains("CRASH_HANDLER_BINARY"));
    assert!(!setup.contains("command -v gcc"));
    assert!(setup.contains("\"tmp/.X11-unix\""));
    assert!(setup.contains("\"tmp/.ICE-unix\""));
}

#[test]
fn production_runtime_artifact_matches_manifest_and_archive_verification() {
    let artifact = RuntimeArtifact::production();
    assert_eq!(artifact.version, "debian13-arm64-2026.12.09.1");
    assert_eq!(
        artifact.sha256,
        "b0ba73390d9b7eb47effb13464b7cdd8f804ba163e6e7654730387f1e7e9d655"
    );
    assert_eq!(artifact.compressed_bytes, 893_333_978);
    assert!(artifact.url.starts_with("https://github.com/Retrorerr/Portal/releases/download/runtime-debian13-arm64-2026.12.09.1/"));
    let archive_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/portal-debian13-arm64-2026.12.09.1.tar.zst");
    if archive_path.exists() {
        artifact
            .verify(&archive_path)
            .expect("RuntimeArtifact::verify failed on target archive");
    }
}

#[test]
fn omarchy_runtime_manifest_is_published_with_consistent_parts() {
    let artifact = RuntimeArtifact::for_distro(core::distro::GuestDistro::Omarchy);
    assert!(artifact.is_published());
    assert!(artifact.version.starts_with("omarchy-arm64-"));
    assert_eq!(artifact.sha256.len(), 64);
    assert!(artifact
        .url
        .starts_with("https://github.com/Retrorerr/ArchPortal/releases/download/"));
    if !artifact.parts.is_empty() {
        let sum: u64 = artifact.parts.iter().map(|p| p.compressed_bytes).sum();
        assert_eq!(sum, artifact.compressed_bytes);
        for part in &artifact.parts {
            assert!(part.compressed_bytes > 0);
            assert!(part.compressed_bytes < 2 * 1024 * 1024 * 1024);
            assert_eq!(part.sha256.len(), 64);
            assert!(part
                .url
                .starts_with("https://github.com/Retrorerr/ArchPortal/releases/download/"));
        }
    }
}

#[test]
fn runtime_manifest_ignores_unknown_fields_and_parts_are_optional() {
    let whole: RuntimeArtifact = serde_json::from_str(
        r#"{"version":"v","url":"u","sha256":"s","compressed_bytes":1,"future_field":42}"#,
    )
    .unwrap();
    assert!(whole.parts.is_empty());
    let split: RuntimeArtifact = serde_json::from_str(
        r#"{"version":"v","url":"u0","sha256":"s","compressed_bytes":3,"parts":[{"url":"u0","sha256":"a","compressed_bytes":2},{"url":"u1","sha256":"b","compressed_bytes":1}]}"#,
    )
    .unwrap();
    assert_eq!(split.parts.len(), 2);
    assert_eq!(split.parts[0].compressed_bytes, 2);
    assert_eq!(split.parts[1].url, "u1");
}

fn zstd_fixture(directory: &Path, version: &str) -> (RuntimeArtifact, Vec<u8>) {
    let (xz, xz_archive) = fixture(directory, version);
    let mut tar = Vec::new();
    std::io::Read::read_to_end(
        &mut xz2::read::XzDecoder::new(fs::File::open(&xz_archive).unwrap()),
        &mut tar,
    )
    .unwrap();
    let bytes = zstd::stream::encode_all(&tar[..], 3).unwrap();
    let artifact = RuntimeArtifact {
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        compressed_bytes: bytes.len() as u64,
        ..xz
    };
    (artifact, bytes)
}

fn split_parts(
    base_url: &str,
    bytes: &[u8],
    cuts: &[usize],
) -> (Vec<RuntimeArtifactPart>, Vec<Vec<u8>>) {
    let mut parts = Vec::new();
    let mut slices = Vec::new();
    let mut start = 0;
    for (idx, &end) in cuts.iter().chain(std::iter::once(&bytes.len())).enumerate() {
        let slice = bytes[start..end].to_vec();
        parts.push(RuntimeArtifactPart {
            url: format!("{base_url}/part{idx:02}"),
            sha256: format!("{:x}", Sha256::digest(&slice)),
            compressed_bytes: slice.len() as u64,
        });
        slices.push(slice);
        start = end;
    }
    (parts, slices)
}

#[test]
fn multipart_zstd_runtime_resumes_across_parts_and_handles_non_ranged_fallback() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    for part1_supports_range in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let (mut artifact, bytes) = zstd_fixture(temp.path(), "split-v1");
        let cut1 = bytes.len() / 3;
        let cut2 = (bytes.len() * 2) / 3;
        let p0_drop = cut1 / 2;
        let p1_len = cut2 - cut1;
        let p1_drop = p1_len / 2;

        let part0 = bytes[..cut1].to_vec();
        let part1 = bytes[cut1..cut2].to_vec();
        let part2 = bytes[cut2..].to_vec();
        let p0_hits = AtomicUsize::new(0);
        let p1_hits = AtomicUsize::new(0);

        let (base_url, requests) = serve(move |stream, request| {
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("");
            let (slice, hits, drop_at, allow_range) = if path.ends_with("/part00") {
                (&part0, Some(&p0_hits), p0_drop, true)
            } else if path.ends_with("/part01") {
                (&part1, Some(&p1_hits), p1_drop, part1_supports_range)
            } else if path.ends_with("/part02") {
                (&part2, None, 0, true)
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                return;
            };
            let attempt = hits.map_or(0, |h| h.fetch_add(1, Ordering::Relaxed));
            if hits.is_some() && attempt == 0 {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = stream.write_all(&slice[..drop_at]);
                return;
            }
            let expected_range = format!("range: bytes={drop_at}-");
            if allow_range && request.contains(&expected_range) {
                let body = &slice[drop_at..];
                let _ = write!(
                    stream,
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {drop_at}-{}/{}\r\nConnection: close\r\n\r\n",
                    body.len(),
                    slice.len() - 1,
                    slice.len(),
                );
                let _ = stream.write_all(body);
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = stream.write_all(slice);
            }
        });
        let base_root = base_url.trim_end_matches("/runtime");
        let (parts, _) = split_parts(base_root, &bytes, &[cut1, cut2]);
        artifact.url = parts[0].url.clone();
        artifact.parts = parts;

        artifact.provision(temp.path(), |_| {}).unwrap();

        let requests = requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            5,
            "expected p0(drop), p0(resume), p1(drop), p1(retry), p2: {requests:?}"
        );
        assert!(requests[0].contains("/part00 ") && !requests[0].contains("range:"));
        assert!(
            requests[1].contains("/part00 ")
                && requests[1].contains(&format!("range: bytes={p0_drop}-"))
        );
        assert!(requests[2].contains("/part01 ") && !requests[2].contains("range:"));
        assert!(
            requests[3].contains("/part01 ")
                && requests[3].contains(&format!("range: bytes={p1_drop}-"))
        );
        assert!(requests[4].contains("/part02 ") && !requests[4].contains("range:"));
        let root = temp.path().join("runtime-B");
        assert!(artifact.is_image_ready(&root));
        assert!(!temp.path().join(PARTIAL_ARCHIVE).exists());
    }
}

#[test]
fn multipart_corrupt_part_rewinds_only_that_part_and_recovers() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, bytes) = zstd_fixture(temp.path(), "split-corrupt-v1");
    let cut = bytes.len() / 2;
    let part0 = bytes[..cut].to_vec();
    let part1 = bytes[cut..].to_vec();
    let mut bad_part1 = part1.clone();
    bad_part1[0] ^= 0xff;
    let p1_hits = AtomicUsize::new(0);

    let (base_url, requests) = serve(move |stream, request| {
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("");
        let body = if path.ends_with("/part00") {
            &part0
        } else if path.ends_with("/part01") {
            if p1_hits.fetch_add(1, Ordering::Relaxed) == 0 {
                &bad_part1
            } else {
                &part1
            }
        } else {
            let _ = write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            return;
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    });
    let base_root = base_url.trim_end_matches("/runtime");
    let (parts, _) = split_parts(base_root, &bytes, &[cut]);
    artifact.url = parts[0].url.clone();
    artifact.parts = parts;

    artifact.provision(temp.path(), |_| {}).unwrap();

    let requests = requests.lock().unwrap();
    // Part 0 must only be downloaded once; corrupt part 1 rewinds to cut and succeeds on retry.
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(requests[0].contains("/part00 "));
    assert!(requests[1].contains("/part01 ") && !requests[1].contains("range:"));
    assert!(requests[2].contains("/part01 ") && !requests[2].contains("range:"));
    assert!(artifact.is_image_ready(&temp.path().join("runtime-B")));
}

#[test]
fn multipart_manifest_rejects_mismatched_part_total_immediately() {
    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, bytes) = zstd_fixture(temp.path(), "split-bad-sum");
    artifact.parts = vec![RuntimeArtifactPart {
        url: "http://127.0.0.1:1/part00".into(),
        sha256: "a".repeat(64),
        compressed_bytes: (bytes.len() as u64) - 1,
    }];
    let error = artifact.provision(temp.path(), |_| {}).unwrap_err();
    assert!(
        error.to_string().contains("do not match compressed_bytes"),
        "{error:#}"
    );
}

#[test]
fn runtime_builder_pins_lfdevs_anland_stack_and_publish_validates_it() {
    // The canonical runtime must be Anland-capable: the builder hard-pins the
    // lfdevs KWin/XWayland bundle (URL + size + SHA-256, fail closed) and the
    // publisher refuses any non-legacy runtime whose KWin fell back to stock.
    let builder = include_str!("../scripts/build_debian_rootfs.py");
    for pin in [
        "kwin_anland-5.13-debian-4_6.3.6-95.zip",
        "10604606",
        "56ce1da27b640c977bad5ca0b7b13196e609b5fc419703429e51805ec05e4ee4",
        "xwayland_24.1.6-91_arm64.deb",
        "825848",
        "59f9c7486d6a10ad50a13622bf1d1bbf5accd015d630e4b2b0152a80577dcc64",
        "prepare_locked_packages_with_anland",
        "assert_overlay_payload_safe",
    ] {
        assert!(
            builder.contains(pin),
            "builder missing lfdevs pin/guard: {pin}"
        );
    }
    let publisher = include_str!("../scripts/publish_runtime_release.py");
    for guard in [
        "ANLAND_KWIN_WAYLAND_SHA256",
        "4ad23a5aefbde02dae70ec270423b75205906be8ef8b0fd473fd32a11424bdbf",
        "ANLAND_LIBKWIN_BACKEND_MARKER",
        "ANLAND_XWAYLAND_SHA256",
        "3a25266671b7615740a7da602bd6a645bc8966be04d1a69c3536f09e67df2f87",
        "STOCK_FALLBACK_VERSIONS",
        "validate_anland_capable",
    ] {
        assert!(
            publisher.contains(guard),
            "publisher missing Anland fail-closed guard: {guard}"
        );
    }
}

#[test]
fn plasma_startup_does_not_time_out_while_portal_has_no_window() {
    let launcher = include_str!("../assets/localdesktop-startplasma.sh");
    let host = include_str!("../src/android/guest/launch.rs");
    assert!(launcher.contains("display_paused=\"$state_dir/display-paused\""));
    assert!(
        launcher.contains("if [ ! -e \"$display_paused\" ]; then\n        waited=$((waited + 1))")
    );
    assert!(host.contains("var/lib/localdesktop/session/display-paused"));
    let run = include_str!("../src/android/app/run.rs");
    assert!(run.contains("set_display_paused(true)"));
    assert_eq!(run.matches("set_display_paused(false)").count(), 2);
}

/// A server whose first answer stalls halfway until `go`, for stopping a
/// download in the middle.
fn stalling_server(
    bytes: Vec<u8>,
    go: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::sync::atomic::Ordering;
    serve(move |stream, request| {
        let half = bytes.len() / 2;
        let from = request
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("range: bytes=")
                    .map(str::to_owned)
            })
            .and_then(|range| range.trim_end_matches('-').parse::<usize>().ok());
        if let Some(from) = from {
            let _ = write!(
                stream,
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\nConnection: close\r\n\r\n",
                bytes.len() - from,
                bytes.len() - 1,
                bytes.len(),
            );
            let _ = stream.write_all(&bytes[from..]);
            return;
        }
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(&bytes[..half]);
        let _ = stream.flush();
        while !go.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = stream.write_all(&bytes[half..half + 1]);
        let _ = stream.flush();
        std::thread::sleep(std::time::Duration::from_millis(300));
    })
}

#[test]
fn a_paused_download_goes_on_from_its_last_byte() {
    use localdesktop::core::setup_gate::SetupGate;
    use std::sync::{atomic::AtomicBool, atomic::Ordering, Arc};
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, bytes) = zstd_fixture(temp.path(), "pause-v1");
    let half = bytes.len() / 2;
    let go = Arc::new(AtomicBool::new(false));
    let (url, requests) = stalling_server(bytes, go.clone());
    artifact.url = url;
    let artifact = Arc::new(artifact);
    let gate = Arc::new(SetupGate::new());
    let base = temp.path().to_path_buf();
    let worker = std::thread::spawn({
        let (gate, artifact) = (gate.clone(), artifact.clone());
        move || artifact.provision_through(&gate, &base, |_| {})
    });
    std::thread::sleep(Duration::from_millis(200));
    gate.pause();
    go.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(700));
    assert!(!worker.is_finished());
    assert_eq!(requests.lock().unwrap().len(), 1, "a pause starts nothing");
    gate.resume();
    worker.join().unwrap().unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(
        requests[1].contains(&format!("bytes={}-", half + 1)),
        "{requests:?}"
    );
    assert!(artifact.is_image_ready(&temp.path().join("runtime-B")));
}

#[test]
fn a_cancelled_download_ends_even_while_paused() {
    use localdesktop::core::setup_gate::{SetupCancelled, SetupGate};
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let (mut artifact, bytes) = zstd_fixture(temp.path(), "cancel-v1");
    let (url, _) = stalling_server(bytes, Arc::new(AtomicBool::new(true)));
    artifact.url = url;
    let gate = Arc::new(SetupGate::new());
    let base = temp.path().to_path_buf();
    let worker = std::thread::spawn({
        let gate = gate.clone();
        move || artifact.provision_through(&gate, &base, |_| {})
    });
    gate.pause();
    std::thread::sleep(Duration::from_millis(200));
    gate.cancel();
    let error = worker.join().unwrap().unwrap_err();
    assert!(
        error.downcast_ref::<SetupCancelled>().is_some(),
        "{error:#}"
    );
    assert!(!temp.path().join("runtime-B").exists());
}
