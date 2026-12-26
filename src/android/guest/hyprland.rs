//! What Hyprland has to know about apps Portal puts to sleep.
//!
//! It asks every window for a sign of life each 1.5 s and opens an
//! "application not responding" dialog for one that stays silent. A sleeping
//! app cannot answer, so `portal-hyprland-sleep.lua` pauses that while the
//! marker file exists.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const REQUEST: &[u8] = b"eval if _G.portal_apps_changed then _G.portal_apps_changed() end";
/// It answers within a frame, or is stuck.
const PATIENCE: Duration = Duration::from_secs(1);

/// Call before the first app sleeps, and once all of them go on.
pub fn apps_asleep(asleep: bool) {
    static ASLEEP: AtomicBool = AtomicBool::new(false);
    if ASLEEP.swap(asleep, Ordering::Relaxed) == asleep {
        return;
    }
    let runtime = crate::core::config::rootfs().join("run/user/1000");
    // Only there when the desktop is, or was, Hyprland.
    let Ok(instance) = fs::read_to_string(runtime.join("portal-hyprland")) else {
        return;
    };
    let marker = runtime.join("portal-apps-asleep");
    let noted = if asleep {
        fs::write(marker, "")
    } else {
        fs::remove_file(marker)
    };
    let told = noted.and_then(|()| tell(&runtime.join("hypr").join(instance.trim())));
    if let Err(error) = told {
        log::info!("Hyprland was not told that apps sleep ({asleep}): {error}");
    }
}

fn tell(instance: &Path) -> io::Result<()> {
    // The path itself is longer than a socket address may be.
    let directory = File::open(instance)?;
    let address = format!("/proc/self/fd/{}/.socket.sock", directory.as_raw_fd());
    let mut socket = UnixStream::connect(address)?;
    socket.set_read_timeout(Some(PATIENCE))?;
    socket.set_write_timeout(Some(PATIENCE))?;
    socket.write_all(REQUEST)?;
    let mut answer = [0; 64];
    let length = socket.read(&mut answer)?;
    match &answer[..length] {
        b"ok" => Ok(()),
        other => Err(io::Error::other(String::from_utf8_lossy(other))),
    }
}
