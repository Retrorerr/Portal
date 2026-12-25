//! USB drives and SD cards for the guest. Android mounts them and says so
//! (`RemovableDrives.kt`); the guest's `portal-udisks`
//! (`assets/portal-udisks.py`) shows them to Linux.

use jni::{
    objects::{JClass, JString},
    JNIEnv,
};
use std::{ffi::CString, fs, path::Path, sync::Mutex};

/// Guest path of the list, relative to the rootfs.
const GUEST_FILE: &str = "run/portal/drives.json";

/// Where Android mounts drives, and where the guest reaches them. Binding the
/// parents covers a drive plugged in while the desktop runs. Android gives
/// apps SD cards under the first and USB drives under the second.
const PARENTS: [(&str, &str); 2] = [
    ("/storage", "/run/portal/drives/storage"),
    ("/mnt/media_rw", "/run/portal/drives/mnt/media_rw"),
];

/// The latest list, rewritten into each workspace a session starts in.
static LATEST: Mutex<String> = Mutex::new(String::new());

/// Write the latest list into `rootfs`, if Android has reported one.
pub fn sync(rootfs: &Path) {
    if let Ok(latest) = LATEST.lock() {
        if !latest.is_empty() {
            super::battery::write_reading(rootfs, GUEST_FILE, &latest);
        }
    }
}

/// The host and guest directories to bind. Portal needs All files access to
/// look inside; without it Android refuses each drive.
pub fn binds(rootfs: &Path) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    let unpacked = rootfs.join("usr").is_dir();
    PARENTS.into_iter().filter(move |(host, guest)| {
        unpacked
            && CString::new(*host)
                .is_ok_and(|host| unsafe { libc::access(host.as_ptr(), libc::X_OK) } == 0)
            && fs::create_dir_all(rootfs.join(guest.trim_start_matches('/'))).is_ok()
    })
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_RemovableDrives_nativeDrivesChanged(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    drives: JString<'_>,
) {
    let Ok(drives) = env.get_string(&drives).map(String::from) else {
        return;
    };
    if let Ok(mut latest) = LATEST.lock() {
        *latest = drives;
    }
    sync(&crate::core::config::rootfs());
}
