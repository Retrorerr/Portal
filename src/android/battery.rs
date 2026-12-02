//! Hands Android battery readings to the guest (`crate::core::battery`).

use crate::core::battery::{BatteryReading, GUEST_FILE};
use jni::{
    objects::{JObject, JString},
    sys::{jboolean, jint, jlong},
    JNIEnv,
};
use std::{fs, path::Path, sync::Mutex};

/// The latest rendered reading, rewritten into each workspace a session starts in.
static LATEST: Mutex<Option<String>> = Mutex::new(None);

/// Write the latest reading into `rootfs`. Launch calls this, since the
/// workspace may have changed since the last broadcast.
pub fn sync(rootfs: &Path) {
    let latest = LATEST.lock().ok().and_then(|latest| latest.clone());
    if let Some(text) = latest {
        write(rootfs, &text);
    }
}

fn write(rootfs: &Path, text: &str) {
    // Never create a rootfs that setup has not unpacked yet.
    if !rootfs.join("etc").is_dir() {
        return;
    }
    let path = rootfs.join(GUEST_FILE);
    let Some(dir) = path.parent() else { return };
    if fs::read_to_string(&path).is_ok_and(|current| current == text) {
        return;
    }
    let temporary = dir.join(".battery.tmp");
    let result = fs::create_dir_all(dir)
        .and_then(|()| fs::write(&temporary, text))
        .and_then(|()| fs::rename(&temporary, &path));
    if let Err(error) = result {
        log::debug!("Battery reading not written: {error}");
    }
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_app_polarbear_AndroidBattery_nativeBatteryChanged(
    mut env: JNIEnv,
    _class: JObject,
    present: jboolean,
    level: jint,
    scale: jint,
    status: jint,
    plugged: jint,
    temperature: jint,
    voltage: jint,
    technology: JString,
    time_to_full_ms: jlong,
) {
    let technology = if technology.is_null() {
        None
    } else {
        env.get_string(&technology).ok().map(String::from)
    };
    let Some(reading) = BatteryReading::from_android(
        present != 0,
        level,
        scale,
        status,
        plugged,
        temperature,
        voltage,
        technology,
        time_to_full_ms,
    ) else {
        return;
    };
    let text = reading.render();
    if let Ok(mut latest) = LATEST.lock() {
        *latest = Some(text.clone());
    }
    write(&crate::core::config::rootfs(), &text);
}
