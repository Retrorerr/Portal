//! Hands Android's active network to the guest, where `portal-network`
//! (`assets/portal-network.py`) publishes it as `NetworkManager`.

use jni::{
    objects::{JClass, JString},
    JNIEnv,
};
use std::{path::Path, sync::Mutex};

/// Guest path of the reading, relative to the rootfs.
const GUEST_FILE: &str = "run/portal/network";

/// The latest reading, rewritten into each workspace a session starts in.
static LATEST: Mutex<String> = Mutex::new(String::new());

/// Write the latest reading into `rootfs`, if Android has reported one.
pub fn sync(rootfs: &Path) {
    if let Ok(latest) = LATEST.lock() {
        if !latest.is_empty() {
            super::battery::write_reading(rootfs, GUEST_FILE, &latest);
        }
    }
}

/// The DNS servers Android last reported, or `None` if it has not yet.
pub fn dns_servers() -> Option<Vec<String>> {
    crate::core::guest_dns::servers_in(&LATEST.lock().ok()?)
}

#[no_mangle]
pub extern "system" fn Java_app_polarbear_AndroidNetwork_nativeNetworkChanged(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    reading: JString<'_>,
) {
    let Ok(reading) = env.get_string(&reading).map(String::from) else {
        return;
    };
    if let Ok(mut latest) = LATEST.lock() {
        *latest = reading;
    }
    sync(&crate::core::config::rootfs());
}
