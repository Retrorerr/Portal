//! Compressed (UBWC) window buffers: when to ask for them, and staying on
//! linear ones after the compositor or Android refused.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use super::anw::{self, AnwApi};
use super::consumer::tuning_value;

/// Latched when UBWC allocation or producer import fails on this device, so
/// subsequent surface configures/rebinds stay on the linear fallback.
static FALLBACK_LINEAR: AtomicBool = AtomicBool::new(false);

/// Use linear buffers from here on. False when that was already so.
pub fn fall_back() -> bool {
    !FALLBACK_LINEAR.swap(true, Ordering::AcqRel)
}

/// Whether to ask for UBWC buffers now.
pub fn wanted(software_gl: bool) -> bool {
    if software_gl || FALLBACK_LINEAR.load(Ordering::Acquire) {
        return false;
    }
    match tuning_value("ubwc") {
        Some(choice) => choice != 0,
        None => session_driver().is_some_and(|driver| {
            std::fs::read_to_string(refused_path()).map_or(true, |refused| refused != driver)
        }),
    }
}

/// The driver this workspace's compositor loads, if it can draw into UBWC
/// buffers. One that cannot refuses them, which costs a start 3 s of skipped
/// frames, so it is never asked.
fn session_driver() -> Option<String> {
    use crate::core::mesa_layer::{compressed_buffer_driver, LAYER_LIB_REL};
    let files = std::path::Path::new(crate::core::config::APP_FILES_ROOT);
    if crate::core::config::active_distro().uses_host_mesa_layer() {
        return compressed_buffer_driver(&files.join("mesa-kgsl-layer").join(LAYER_LIB_REL));
    }
    let rootfs = crate::core::config::rootfs();
    // Omarchy keeps Portal's driver beside its own.
    let beside = rootfs.join("usr/local/lib/portal/gpu/current/usr/lib");
    let lib = if beside.is_dir() {
        beside
    } else {
        rootfs.join("usr/lib")
    };
    compressed_buffer_driver(&lib)
}

/// Names the driver that refused UBWC buffers here, so only the first start
/// with it pays for finding out. A new driver is asked again.
fn refused_path() -> std::path::PathBuf {
    std::path::Path::new(crate::core::config::APP_FILES_ROOT).join("ubwc-refused")
}

/// Don't ask this driver again on later starts.
pub fn remember_refusal() {
    if let Some(driver) = session_driver() {
        if let Err(error) = std::fs::write(refused_path(), driver) {
            log::warn!("anland.ubwc cannot remember the refusal: {error}");
        }
    }
}

/// `GRALLOC_USAGE_SW_READ_OFTEN | SW_WRITE_OFTEN`: the usage the CPU connect
/// ritual (`ANativeWindow_lock`) leaves on the window, which linear buffers
/// have always been allocated with.
const USAGE_CPU_RITUAL: u64 = 0x33;

/// Set once UBWC usage was put on a window in this process, so a linear
/// window afterwards gets its original usage back.
static EVER_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Request UBWC allocation for the window's buffers. Returns whether the
/// platform accepted the usage. A linear window keeps the usage it has unless
/// UBWC was requested before, which is undone.
pub fn request_usage(anw: &AnwApi, window: *mut c_void, use_ubwc: bool, what: &str) -> bool {
    if !use_ubwc {
        if EVER_REQUESTED.load(Ordering::Acquire) {
            let usage_res = unsafe { anw.set_usage(window, USAGE_CPU_RITUAL) };
            log::info!(
                "anland.usage {what} linear usage=0x{USAGE_CPU_RITUAL:x} result={usage_res:?}"
            );
        }
        return false;
    }
    EVER_REQUESTED.store(true, Ordering::Release);
    let usage_res = unsafe { anw.set_usage(window, anw::USAGE_GPU_UBWC) };
    let requested = matches!(usage_res, Some(0));
    log::info!(
        "anland.usage {what} requested_ubwc={requested} usage=0x{:x} result={usage_res:?}",
        anw::USAGE_GPU_UBWC
    );
    requested
}
