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
use std::time::Duration;

const REQUEST: &[u8] = b"eval if _G.portal_apps_changed then _G.portal_apps_changed() end";
/// It answers within a frame, unless the device is short of memory. The user
/// may come back while the first is waited for, but not the second.
const PATIENCE_ASLEEP: Duration = Duration::from_secs(3);
const PATIENCE_AWAKE: Duration = Duration::from_secs(10);

/// Call before apps sleep, and once all of them go on. The marker tells what
/// this Hyprland knows, so each change is told once: a new session starts
/// without it.
pub fn apps_asleep(asleep: bool) {
    let runtime = crate::core::config::rootfs().join("run/user/1000");
    // Only there when the desktop is, or was, Hyprland.
    let Ok(instance) = fs::read_to_string(runtime.join("portal-hyprland")) else {
        return;
    };
    let instance = runtime.join("hypr").join(instance.trim());
    let marker = runtime.join("portal-apps-asleep");
    let told = if asleep {
        if File::create_new(&marker).is_err() {
            return;
        }
        // Told again with the next apps that sleep.
        tell(&instance, PATIENCE_ASLEEP).inspect_err(|_| drop(fs::remove_file(marker)))
    } else {
        if fs::remove_file(marker).is_err() {
            return;
        }
        tell(&instance, PATIENCE_AWAKE)
    };
    if let Err(error) = told {
        log::info!("Hyprland was not told that apps sleep ({asleep}): {error}");
    }
}

fn tell(instance: &Path, patience: Duration) -> io::Result<()> {
    // The path itself is longer than a socket address may be.
    let directory = File::open(instance)?;
    let address = format!("/proc/self/fd/{}/.socket.sock", directory.as_raw_fd());
    let mut socket = UnixStream::connect(address)?;
    socket.set_read_timeout(Some(patience))?;
    socket.set_write_timeout(Some(patience))?;
    socket.write_all(REQUEST)?;
    let mut answer = [0; 64];
    let length = socket.read(&mut answer)?;
    match &answer[..length] {
        b"ok" => Ok(()),
        other => Err(io::Error::other(String::from_utf8_lossy(other))),
    }
}
