//! Android's network, time zone and certificates as a Linux system reads them.

use super::assets::normalize_guest_text;
use crate::{
    android::utils::application_context::get_application_context,
    core::{config::rootfs, guest_dns, guest_file},
};
use std::{
    fs, os::unix::fs::symlink, path::Path, sync::mpsc, sync::mpsc::Sender, thread,
    thread::JoinHandle, time::Duration,
};

/// Follow Android's timezone on every launch (the APK is authoritative for it). A zone the
/// guest cannot represent, or an unexpected /etc/localtime, keeps the current guest timezone
/// rather than failing the launch.
pub(super) fn sync_android_timezone(fs_root: &Path) {
    use crate::core::guest_timezone::{sync_guest_timezone, TimezoneSync};

    let override_path = fs_root.join("var/lib/localdesktop/timezone");
    let Some(zone_id) = fs::read_to_string(override_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| get_application_context().get_timezone_id())
    else {
        log::warn!("Android timezone was unavailable; retaining the guest timezone");
        return;
    };
    match sync_guest_timezone(fs_root, &zone_id) {
        Ok(TimezoneSync::Updated) => {
            log::info!("Synchronized guest timezone from Android: {zone_id}");
        }
        Ok(TimezoneSync::Unchanged) => {}
        Err(error) => log::warn!("Retaining the guest timezone: {error}"),
    }
}

/// Keep guest network routes and configuration synchronized with Android.
pub fn sync_guest_network_config(fs_root: &Path) {
    let context = get_application_context();
    let (active_servers, routes) = context.get_active_network();
    let dns_servers = crate::android::network::dns_servers().unwrap_or(active_servers);
    crate::android::guest_procfs::sync_network_routes(&routes);

    let etc_dir = fs_root.join("etc");
    let _ = fs::create_dir_all(&etc_dir);

    let resolv_conf = etc_dir.join("resolv.conf");
    // A link to a service the guest doesn't run (systemd-resolved) leaves it
    // without DNS. One whose target exists in the guest is the user's.
    if let Ok(target) = fs::read_link(&resolv_conf) {
        let in_guest = match target.strip_prefix("/") {
            Ok(relative) => fs_root.join(relative),
            Err(_) => etc_dir.join(&target),
        };
        if in_guest.is_file() {
            return finish_guest_network_config(fs_root, &etc_dir);
        }
        let _ = fs::remove_file(&resolv_conf);
    }
    let current_content = fs::read_to_string(&resolv_conf).unwrap_or_default();
    if let Some(content) = guest_dns::update(&current_content, &dns_servers) {
        // Replaced whole: a lookup during the update never reads half a file.
        match guest_file::replace_if_changed(&resolv_conf, content.as_bytes(), 0o644) {
            Ok(_) => log::info!("Updated guest /etc/resolv.conf with active DNS: {dns_servers:?}"),
            Err(error) => log::warn!("Could not update guest /etc/resolv.conf: {error}"),
        }
    }
    finish_guest_network_config(fs_root, &etc_dir);
}

fn finish_guest_network_config(fs_root: &Path, etc_dir: &Path) {
    // Ensure /etc/nsswitch.conf exists with standard host resolution
    let nsswitch = etc_dir.join("nsswitch.conf");
    if !nsswitch.exists() {
        let nsswitch_content = "passwd:         files\ngroup:          files\nshadow:         files\ngshadow:        files\n\nhosts:          files dns\nnetworks:       files\n\nprotocols:      db files\nservices:       db files\nethers:         db files\nrpc:            db files\n\nnetgroup:       nis\n";
        let _ = fs::write(&nsswitch, normalize_guest_text(nsswitch_content));
        log::info!("Seeded guest /etc/nsswitch.conf");
    }

    // Ensure /etc/hosts exists with localhost definitions
    let hosts = etc_dir.join("hosts");
    if !hosts.exists() {
        let hosts_content =
            "127.0.0.1       localhost\n::1             localhost ip6-localhost ip6-loopback\n";
        let _ = fs::write(&hosts, normalize_guest_text(hosts_content));
        log::info!("Seeded guest /etc/hosts");
    }

    // Ensure SSL CA certificates are present
    sync_guest_ssl_certificates(fs_root);
}

/// Ensure OpenSSL and standard Linux tools inside the guest have access to valid CA certificates.
fn sync_guest_ssl_certificates(fs_root: &Path) {
    let certs_dir = fs_root.join("etc/ssl/certs");
    let _ = fs::create_dir_all(&certs_dir);
    let ca_bundle = certs_dir.join("ca-certificates.crt");

    if !ca_bundle.exists() || fs::metadata(&ca_bundle).map_or(0, |m| m.len()) == 0 {
        let mut bundle_data = Vec::new();
        for dir in [
            "/system/etc/security/cacerts",
            "/apex/com.android.conscrypt/cacerts",
        ] {
            let path = Path::new(dir);
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    if let Ok(content) = fs::read(entry.path()) {
                        bundle_data.extend_from_slice(&content);
                        if !content.ends_with(b"\n") {
                            bundle_data.push(b'\n');
                        }
                    }
                }
            }
        }
        if !bundle_data.is_empty() {
            let _ = fs::write(&ca_bundle, &bundle_data);
            log::info!(
                "Bundled Android system CA certificates into {}",
                ca_bundle.display()
            );
        }
    }

    // Symlink /etc/ssl/cert.pem -> certs/ca-certificates.crt
    let cert_pem = fs_root.join("etc/ssl/cert.pem");
    if !cert_pem.exists() {
        let _ = symlink("certs/ca-certificates.crt", &cert_pem);
    }

    // Symlink /usr/lib/ssl -> /etc/ssl
    let usr_lib = fs_root.join("usr/lib");
    let _ = fs::create_dir_all(&usr_lib);
    let usr_lib_ssl = usr_lib.join("ssl");
    if !usr_lib_ssl.exists() {
        let _ = symlink("/etc/ssl", &usr_lib_ssl);
    }
}

/// Keeps the guest's DNS servers on Android's active network while the setup
/// stages run. Each download stage used to take one snapshot when it began,
/// so a network that changed under it (mobile data giving way to Wi-Fi or a
/// VPN after a restart) left the guest asking servers it could no longer
/// reach, and the stage sat in resolver timeouts. A desktop session follows
/// the network the same way from its watch thread.
pub(super) struct GuestDnsFollower {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl GuestDnsFollower {
    const INTERVAL: Duration = Duration::from_secs(3);

    pub(super) fn start() -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("setup-dns".to_owned())
            .spawn(move || {
                let root = &rootfs();
                sync_guest_network_config(root);
                while stopped.recv_timeout(Self::INTERVAL) == Err(mpsc::RecvTimeoutError::Timeout) {
                    sync_guest_network_config(root);
                }
            })
            .ok();
        Self {
            stop: Some(stop),
            thread,
        }
    }
}

impl Drop for GuestDnsFollower {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
