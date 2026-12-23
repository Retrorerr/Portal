//! Hands Android battery readings to the guest (`crate::core::battery`).

use crate::core::battery::{
    current_amperes, normalize_current_ua, proves_microamps, BatteryCounters, BatteryReading,
    GUEST_FILE,
};
use jni::{
    objects::{JObject, JString},
    sys::{jboolean, jint, jlong},
    JNIEnv,
};
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

/// The latest rendered reading, rewritten into each workspace a session starts in.
static LATEST: Mutex<Option<(String, String)>> = Mutex::new(None);
/// Whether this device has reported a battery current only microamps can
/// explain; until then small values are read as milliamps (e.g. OnePlus/OPLUS).
static REPORTS_MICROAMPS: AtomicBool = AtomicBool::new(false);
/// Log the first raw sample for comparison with device diagnostics.
static CURRENT_LOGGED: AtomicBool = AtomicBool::new(false);

/// Write the latest reading into `rootfs`. Launch calls this, since the
/// workspace may have changed since the last broadcast.
pub fn sync(rootfs: &Path) {
    if let Ok(latest) = LATEST.lock() {
        if let Some((battery, system)) = latest.as_ref() {
            write_reading(rootfs, GUEST_FILE, battery);
            write_reading(rootfs, "run/portal/android-system", system);
        }
    }
}

/// Replace a reading in the guest in one step, unless it is unchanged.
pub(super) fn write_reading(rootfs: &Path, relative: &str, text: &str) {
    // Never create a rootfs that setup has not unpacked yet.
    if !rootfs.join("etc").is_dir() {
        return;
    }
    let path = rootfs.join(relative);
    let Some(dir) = path.parent() else { return };
    if fs::read_to_string(&path).is_ok_and(|current| current == text) {
        return;
    }
    let temporary = path.with_extension("tmp");
    let result = fs::create_dir_all(dir)
        .and_then(|()| fs::write(&temporary, text))
        .and_then(|()| fs::rename(&temporary, &path));
    if let Err(error) = result {
        log::debug!("{relative} not written: {error}");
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
    current: jint,
    average: jint,
    charge: jint,
    energy: jlong,
    cycles: jint,
    health: jint,
    extras: JString,
    system: JString,
) {
    let technology = if technology.is_null() {
        None
    } else {
        env.get_string(&technology).ok().map(String::from)
    };
    if proves_microamps(current) || proves_microamps(average) {
        REPORTS_MICROAMPS.store(true, Ordering::Relaxed);
    }
    let reports_microamps = REPORTS_MICROAMPS.load(Ordering::Relaxed);
    let current_ua = normalize_current_ua(current, reports_microamps).unwrap_or(i32::MIN);
    let average_ua = normalize_current_ua(average, reports_microamps).unwrap_or(i32::MIN);
    let counters = BatteryCounters::new(current_ua, average_ua, charge, energy, cycles, health);
    let amperes = counters
        .current_ua
        .or(counters.average_ua)
        .and_then(current_amperes);
    if !CURRENT_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!(
            "Battery current: raw {current}, average {average} -> {amperes:?} A (microamps proven: {reports_microamps}) at {voltage} mV"
        );
    }
    let Some(mut reading) = BatteryReading::from_android(
        present != 0,
        level,
        scale,
        status,
        plugged,
        temperature,
        voltage,
        technology,
        time_to_full_ms,
        amperes,
    ) else {
        return;
    };
    if reading.present {
        reading.counters = counters;
    }
    let mut text = reading.render();
    if reading.present {
        if let Ok(extra) = env.get_string(&extras) {
            text.push_str(&String::from(extra));
        }
    }
    let system = env
        .get_string(&system)
        .map(String::from)
        .unwrap_or_default();
    if let Ok(mut latest) = LATEST.lock() {
        *latest = Some((text, system));
    }
    crate::android::guest_procfs::sync_power_supply(&reading);
    sync(&crate::core::config::rootfs());
}
