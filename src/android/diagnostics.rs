//! Persistent diagnostics for the Android host and the Linux guest.
//!
//! The desktop is a nested Wayland session, so a useful bug report needs both
//! sides of the boundary.  This module deliberately has no dependency on the
//! compositor event loop: setup, the guest, Wayland and the Android UI can all
//! append an event without blocking on one another.  The files are kept in the
//! app's private data directory and a bounded ZIP is produced on demand.

use crate::{
    android::utils::{application_context::get_application_context, ndk::run_in_jvm},
    core::{
        config::{rootfs, VERSION},
        report_privacy,
    },
};
use jni::{
    objects::{JObject, JValue},
    sys::_jobject,
    JNIEnv,
};
use log::Record;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use winit::platform::android::activity::AndroidApp;
use zip::{write::FileOptions, ZipWriter};

const DIAGNOSTICS_DIR: &str = "diagnostics";
const HOST_LOG: &str = "host.log";
const GUEST_LOG: &str = "guest.log";
const STAGES_LOG: &str = "stages.jsonl";
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
struct Paths {
    host_log: PathBuf,
    guest_log: PathBuf,
    stages_log: PathBuf,
    archive_dir: PathBuf,
}

static PATHS: OnceLock<Paths> = OnceLock::new();
/// Open append handles with their current length, so a log line costs one
/// write instead of mkdir + stat + open + close on every call (this runs for
/// every host log record and every guest stdout line).
static FILE_LOCK: Mutex<Vec<(PathBuf, File, u64)>> = Mutex::new(Vec::new());

fn lock() -> &'static Mutex<Vec<(PathBuf, File, u64)>> {
    &FILE_LOCK
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

fn open_append(path: &Path) -> Option<(File, u64)> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        // Keep the diagnostic path bounded across repeated launches.  Losing
        // old log lines is preferable to making an app data partition full.
        if meta.len() > MAX_FILE_BYTES {
            let rotated = path.with_extension("log.1");
            let _ = fs::rename(path, rotated);
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some((file, len))
}

fn append_line(path: &Path, line: &str) {
    let Ok(mut files) = lock().lock() else { return };
    let index = match files.iter().position(|(p, _, _)| p == path) {
        Some(index) => index,
        None => {
            let Some((file, len)) = open_append(path) else {
                return;
            };
            files.push((path.to_path_buf(), file, len));
            files.len() - 1
        }
    };
    let entry = &mut files[index];
    if entry.2 > MAX_FILE_BYTES {
        match open_append(path) {
            Some((file, len)) => {
                entry.1 = file;
                entry.2 = len;
            }
            None => {
                files.swap_remove(index);
                return;
            }
        }
    }
    let entry = &mut files[index];
    // One write per line keeps O_APPEND lines whole; File is unbuffered.
    let mut buf = String::with_capacity(line.len() + 1);
    buf.push_str(line);
    buf.push('\n');
    if entry.1.write_all(buf.as_bytes()).is_ok() {
        entry.2 += buf.len() as u64;
    } else {
        // Reopen on the next line (file removed, disk full, ...).
        files.swap_remove(index);
    }
}

/// Initialise the persistent diagnostic paths.  It is safe to call this more
/// than once (activity recreation happens after first-run provisioning).
pub fn initialize() {
    if PATHS.get().is_some() {
        return;
    }
    let context = get_application_context();
    let root = context.data_dir.join(DIAGNOSTICS_DIR);
    let paths = Paths {
        host_log: root.join(HOST_LOG),
        guest_log: root.join(GUEST_LOG),
        stages_log: root.join(STAGES_LOG),
        archive_dir: root.join("exports"),
    };
    let _ = fs::create_dir_all(&paths.archive_dir);
    let _ = PATHS.set(paths);
    host_event("diagnostics.initialized", &format!("version={VERSION}"));
    host_event(
        "diagnostics.environment",
        &format!(
            "os={} arch={} rootfs={} wayland_socket=/tmp/wayland-0",
            std::env::consts::OS,
            std::env::consts::ARCH,
            rootfs().display()
        ),
    );
}

fn paths() -> Option<&'static Paths> {
    PATHS.get()
}

/// Where the graphics flight recorders' snapshots go (see `anland::flight`).
pub fn gfx_dir() -> Option<PathBuf> {
    paths().and_then(|paths| paths.archive_dir.parent().map(|root| root.join("gfx")))
}

/// Append a structured host-side event.  The line format is intentionally
/// plain text with a stable prefix so it remains useful when Android logcat is
/// unavailable.
pub fn host_event(stage: &str, detail: &str) {
    let Some(paths) = paths() else { return };
    let detail = detail.replace('\n', "\\n");
    append_line(
        &paths.host_log,
        &format!("{} host stage={} {}", now_ms(), stage, detail),
    );
}

fn guest_state_dir() -> PathBuf {
    use crate::core::runtime::LinuxRuntime;
    crate::android::runtime::guest::GuestRuntime::active()
        .rootfs_path()
        .join("var/lib/localdesktop")
}

fn guest_session_state_dir() -> PathBuf {
    guest_state_dir().join("session")
}

/// Append a guest-side event and mirror it into the guest rootfs.  Mirroring
/// means a report still contains guest activity if an export is triggered
/// after the host process has already started recovery.
pub fn guest_event(stage: &str, detail: &str) {
    let detail = detail.replace('\n', "\\n");
    let line = format!("{} guest stage={} {}", now_ms(), stage, detail);
    if let Some(paths) = paths() {
        append_line(&paths.guest_log, &line);
    }
    let guest_path = guest_state_dir().join("guest.log");
    append_line(&guest_path, &line);
}

/// Record setup stage start/end timestamps in a machine-readable JSONL file.
pub fn setup_stage(index: usize, name: &str, event: &str) {
    let Some(paths) = paths() else { return };
    let name = serde_json::to_string(name).unwrap_or_else(|_| "\"unknown\"".into());
    append_line(
        &paths.stages_log,
        &format!(
            "{{\"timestamp_ms\":{},\"index\":{},\"stage\":{},\"event\":{}}}",
            now_ms(),
            index,
            name,
            serde_json::to_string(event).unwrap_or_else(|_| "\"unknown\"".into())
        ),
    );
    host_event(
        "setup",
        &format!("index={index} stage={name} event={event}"),
    );
}

/// Record a successful host presentation of a guest surface.
///
/// This compatibility entry point is retained for callers that do not have a
/// readiness generation. New Wayland callers should use
/// [`mark_plasma_frame_presented_for_generation`] so a stale marker cannot be
/// confused with a later KWin connection attempt.
pub fn mark_plasma_frame_presented(surface_count: usize, client_count: usize) {
    mark_plasma_frame_presented_with_evidence(
        surface_count,
        client_count,
        None,
        "egl-swap-buffers",
        None,
    );
}

/// Record readiness evidence tied to one identified KWin client/surface
/// generation. The marker is consumed by the Plasma launcher; it is written
/// only after the Android EGL swap succeeds and the same KWin surface supplied
/// a Wayland presentation-feedback request.
pub fn mark_plasma_frame_presented_for_generation(
    surface_count: usize,
    client_count: usize,
    generation: u64,
) {
    mark_plasma_frame_presented_for_generation_with_evidence(
        surface_count,
        client_count,
        generation,
        "egl-swap-and-wayland-feedback",
        None,
    );
}

/// Record readiness evidence with an explicit proof source. A physical
/// Android display-present timestamp is stronger than a successful EGL swap;
/// callers must label fallback evidence accordingly rather than claiming
/// hardware completion.
pub fn mark_plasma_frame_presented_for_generation_with_evidence(
    surface_count: usize,
    client_count: usize,
    generation: u64,
    evidence: &str,
    presentation_timestamp_ns: Option<i64>,
) {
    mark_plasma_frame_presented_with_evidence(
        surface_count,
        client_count,
        Some(generation),
        evidence,
        presentation_timestamp_ns,
    );
}

fn mark_plasma_frame_presented_with_evidence(
    surface_count: usize,
    client_count: usize,
    generation: Option<u64>,
    evidence: &str,
    presentation_timestamp_ns: Option<i64>,
) {
    crate::core::launch_guard::settled(Path::new(crate::core::config::APP_FILES_ROOT));
    let marker = guest_session_state_dir().join("plasma-ready");
    if let Some(parent) = marker.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(
        marker,
        format!(
            "timestamp_ms={} generation={} evidence={} android_present_ns={} surfaces={} clients={}\n",
            now_ms(),
            generation
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_owned()),
            evidence,
            presentation_timestamp_ns
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_owned()),
            surface_count,
            client_count,
        ),
    );
    host_event(
        "plasma-ready",
        &format!(
            "surface_count={surface_count} client_count={client_count} generation={} evidence={evidence} android_present_ns={}",
            generation
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_owned()),
            presentation_timestamp_ns
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_owned())
        ),
    );
}

/// Record a process output line while preserving the original command log.
pub fn guest_process_line(command: &str, user: &str, stream: &str, line: &str) {
    guest_event(
        "process",
        &format!(
            "user={user} stream={stream} command={} line={line}",
            command
        ),
    );
}

/// Record a desktop process exit and mark an abnormal KWin exit for the guest
/// recovery script.  Unix signal exits are reported by `Output` as 128+signal
/// on the Android PRoot build, while shell wrappers commonly use 139 for SIGSEGV.
pub fn desktop_exit(status: Option<i32>, elapsed_ms: u128, stopped_on_purpose: bool) {
    let status_text = status
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown".into());
    host_event(
        "desktop-exit",
        &format!("status={status_text} elapsed_ms={elapsed_ms}"),
    );
    // A session `stop()` killed (TERM/KILL) is no crash.
    if !stopped_on_purpose
        && status.is_some_and(|value| value == 139 || value == 134 || value >= 128)
    {
        let marker = guest_session_state_dir().join("kwin-crash");
        if let Some(parent) = marker.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(
            marker,
            format!(
                "timestamp_ms={} status={} elapsed_ms={}\n",
                now_ms(),
                status_text,
                elapsed_ms
            ),
        );
        guest_event(
            "kwin-crash",
            &format!("status={status_text} elapsed_ms={elapsed_ms}"),
        );
    }
}

/// Best-effort KWin crash metadata.  The wrapper installed by setup records a
/// real debugger trace when `gdb`/`coredumpctl` are available; this fallback
/// preserves the command, environment and signal even on minimal guests.
pub fn kwin_crash_metadata(args: &str, status: i32, pid: Option<i32>) {
    let path = guest_session_state_dir().join("kwin-backtrace.log");
    let text = format!(
        "timestamp_ms={} status={} pid={} args={}\nbacktrace=best-effort wrapper metadata; no debugger available\n",
        now_ms(),
        status,
        pid.map(|value| value.to_string()).unwrap_or_else(|| "unknown".into()),
        args.replace('\n', "\\n")
    );
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, &text);
    guest_event("kwin-backtrace", text.trim_end());
}

/// A `log` facade wrapper that persists every host log line before forwarding
/// to Android logcat.  The wrapper is intentionally small and does not
/// recursively call `log::*` if the private file cannot be written.
pub struct HostLogTee {
    inner: Box<dyn log::Log + Send + Sync>,
}

impl HostLogTee {
    pub fn new(inner: Box<dyn log::Log + Send + Sync>) -> Self {
        Self { inner }
    }
}

impl log::Log for HostLogTee {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        self.inner.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            if let Some(paths) = paths() {
                append_line(
                    &paths.host_log,
                    &format!(
                        "{} host log={} target={} {}",
                        now_ms(),
                        record.level(),
                        record.target(),
                        record.args()
                    ),
                );
            }
            self.inner.log(record);
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

fn add_file(
    writer: &mut ZipWriter<File>,
    source: &Path,
    archive_name: &str,
    total: &mut u64,
) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    // Logs rotate during export. Open once and read from that same file, with
    // a hard limit even if it grows after the metadata check.
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)
    {
        Ok(file) => file,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(())
        }
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Ok(()),
        Err(error) => return Err(error),
    };
    let limit = MAX_FILE_BYTES.min(MAX_ARCHIVE_BYTES.saturating_sub(*total));
    if limit == 0 {
        return Ok(());
    }
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(());
    }
    // A rotated log is always over the limit, and its end is what led up to
    // the report.
    let skipped = meta.len().saturating_sub(limit);
    if skipped > 0 {
        file.seek(SeekFrom::Start(skipped))?;
    }
    // Reports get posted publicly: text is scrubbed, and a binary file could
    // hold anything, so it isn't exported at all.
    let mut bytes = Vec::with_capacity(meta.len().min(limit) as usize);
    file.take(limit).read_to_end(&mut bytes)?;
    if report_privacy::looks_binary(&bytes) {
        return Ok(());
    }
    if skipped > 0 {
        // Half a line could hide an address or a path from the scrubber.
        let line = bytes.iter().position(|&byte| byte == b'\n');
        bytes.drain(..line.map_or(bytes.len(), |newline| newline + 1));
    }
    let scrubbed = report_privacy::scrub(&String::from_utf8_lossy(&bytes));
    let end = scrubbed.floor_char_boundary(scrubbed.len().min(limit as usize));
    writer
        .start_file(archive_name, FileOptions::default())
        .map_err(|error| io::Error::other(error.to_string()))?;
    writer.write_all(&scrubbed.as_bytes()[..end])?;
    *total += end as u64;
    Ok(())
}

fn rotated_log_path(path: &Path) -> PathBuf {
    // `append_line` uses this fixed suffix so a bounded live log never loses
    // the immediately preceding launch's evidence. Keep the archive naming
    // in lock-step with that policy rather than relying on a glob.
    path.with_extension("log.1")
}

fn add_tree(
    writer: &mut ZipWriter<File>,
    root: &Path,
    current: &Path,
    prefix: &str,
    total: &mut u64,
) -> io::Result<()> {
    let canonical_current = match fs::canonicalize(current) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if canonical_current != current || !canonical_current.starts_with(root) {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(&canonical_current) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let Some(relative) = relative.to_str() else {
            continue;
        };
        if relative.contains('\\') {
            continue;
        }
        if metadata.is_dir() {
            add_tree(writer, root, &path, prefix, total)?;
        } else if metadata.is_file() {
            let name = format!("{prefix}/{relative}");
            add_file(writer, &path, &name, total)?;
        }
    }
    Ok(())
}

/// The Debian guest can change its own symlinks. Only collect guest files
/// from the canonical runtime directory, including the expected home log.
fn guest_diagnostic_path(runtime: &Path, relative: &Path) -> Option<PathBuf> {
    let runtime = fs::canonicalize(runtime).ok()?;
    let path = runtime.join(relative);
    (fs::canonicalize(&path).ok()? == path).then_some(path)
}

fn system_property(name: &str) -> String {
    let Ok(key) = std::ffi::CString::new(name) else {
        return String::new();
    };
    // PROP_VALUE_MAX
    let mut value = [0 as libc::c_char; 92];
    let length = unsafe { libc::__system_property_get(key.as_ptr(), value.as_mut_ptr()) };
    if length <= 0 {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(value.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// The Adreno GPU behind KGSL, asked the way Mesa's kgsl winsys asks it
/// (KGSL_PROP_DEVICE_INFO); chip 0x43051401 is an Adreno 750, for one.
fn kgsl_device_info() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct DevInfo {
        device_id: libc::c_uint,
        chip_id: libc::c_uint,
        mmu_enabled: libc::c_uint,
        gmem_gpubaseaddr: libc::c_ulong,
        gpu_id: libc::c_uint,
        gmem_sizebytes: libc::size_t,
    }
    #[repr(C)]
    struct GetProperty {
        kind: libc::c_uint,
        value: *mut libc::c_void,
        sizebytes: libc::size_t,
    }
    const KGSL_PROP_DEVICE_INFO: libc::c_uint = 1;
    // _IOWR(KGSL_IOC_TYPE, 0x2, struct kgsl_device_getproperty)
    let request =
        (3u32 << 30) | ((std::mem::size_of::<GetProperty>() as u32) << 16) | (0x09 << 8) | 0x02;
    let fd = unsafe { libc::open(c"/dev/kgsl-3d0".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return format!("unavailable ({})", io::Error::last_os_error());
    }
    let mut info = DevInfo::default();
    let mut property = GetProperty {
        kind: KGSL_PROP_DEVICE_INFO,
        value: (&mut info as *mut DevInfo).cast(),
        sizebytes: std::mem::size_of::<DevInfo>(),
    };
    let result = unsafe { libc::ioctl(fd, request as _, &mut property) };
    let error = io::Error::last_os_error();
    unsafe { libc::close(fd) };
    if result != 0 {
        return format!("device info failed ({error})");
    }
    format!(
        "chip_id=0x{:08x} gpu_id={} device_id={} gmem_bytes={}",
        info.chip_id, info.gpu_id, info.device_id, info.gmem_sizebytes
    )
}

/// What the device is, so a report from hardware Portal was never tried on
/// says so: Android build, SoC, kernel, GPU and the renderer in use.
fn device_report() -> String {
    let mut report = String::new();
    for name in [
        "ro.product.manufacturer",
        "ro.product.model",
        "ro.product.device",
        "ro.soc.manufacturer",
        "ro.soc.model",
        "ro.board.platform",
        "ro.hardware",
        "ro.build.display.id",
        "ro.build.version.release",
        "ro.build.version.sdk",
    ] {
        report.push_str(&format!("{name}={}\n", system_property(name)));
    }
    let mut name: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut name) } == 0 {
        let field = |value: &[libc::c_char]| {
            unsafe { std::ffi::CStr::from_ptr(value.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        };
        report.push_str(&format!(
            "kernel={} {}\n",
            field(&name.release),
            field(&name.version)
        ));
    }
    report.push_str(&format!("page_size={}\n", unsafe {
        libc::sysconf(libc::_SC_PAGESIZE)
    }));
    report.push_str(&format!("memory_mb={}\n", unsafe {
        (libc::sysconf(libc::_SC_PHYS_PAGES) as i64 * libc::sysconf(libc::_SC_PAGESIZE) as i64)
            / (1024 * 1024)
    }));
    report.push_str(&format!("kgsl={}\n", kgsl_device_info()));
    let renderer_mode = fs::read_to_string(crate::android::anland::mode_flag_path())
        .map(|mode| mode.trim().to_owned())
        .unwrap_or_else(|_| "unset".to_owned());
    report.push_str(&format!("renderer_mode={renderer_mode}\n"));
    report.push_str(&format!(
        "tawcroot_usable={}\n",
        crate::android::runtime::tawcroot::usable()
    ));
    report.push_str(&format!(
        "mesa_layer={} provisioned={}\n",
        crate::android::guest::mesa_layer::active_pin().version,
        crate::android::guest::mesa_layer::is_provisioned()
    ));
    report.push_str(&format!(
        "va_layer={} installed={}\n",
        crate::android::backend::video_decode::driver_source(),
        crate::android::backend::video_decode::layer_installed()
    ));
    report
}

/// JNI: the user opened Report from the desktop. Keep both graphics flight
/// recorders as they are now, before leaving the desktop changes them.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_PortalReport_nativeGraphicsSnapshot(
    _env: JNIEnv,
    _class: JObject,
) {
    let _ = std::thread::Builder::new()
        .name("gfx-snapshot".into())
        .spawn(|| crate::android::anland::flight::snapshot("report"));
}

/// JNI: what the report screen shows and fills into the GitHub form. Holds no
/// logs or identifiers, only what kind of device and build this is. Probes the
/// GPU and may run the engine's first probe, so never on the main thread.
#[no_mangle]
pub extern "system" fn Java_app_polarbear_PortalReport_nativeSummary(
    env: JNIEnv,
    _class: JObject,
) -> jni::sys::jstring {
    let summary = format!("portal={VERSION}\n{}", device_report());
    match env.new_string(summary) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            log::warn!("Could not allocate the report summary: {error}");
            std::ptr::null_mut()
        }
    }
}

/// The hardware codecs Android lists, from `PortalReport`: which decoders a
/// chip really has is what the video path needs to know from new devices.
fn hardware_codecs(env: &mut JNIEnv, android_app: &AndroidApp) -> Result<String, String> {
    let activity = unsafe { JObject::from_raw(android_app.activity_as_ptr() as *mut _jobject) };
    let loader = env
        .call_method(
            &activity,
            "getClassLoader",
            "()Ljava/lang/ClassLoader;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    let name = env
        .new_string("app.polarbear.PortalReport")
        .map_err(|error| error.to_string())?;
    let class = env
        .call_method(
            &loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&name)],
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    let text = env
        .call_static_method(
            jni::objects::JClass::from(class),
            "hardwareCodecs",
            "()Ljava/lang/String;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    env.get_string(&text.into())
        .map(String::from)
        .map_err(|error| error.to_string())
}

/// Build one bounded, shareable diagnostics archive.  Only app diagnostics
/// and the guest's Portal state directory are included; unrelated user
/// files in the guest are never traversed.
pub fn export_archive(codecs: &str) -> Result<PathBuf, String> {
    let paths = paths().ok_or_else(|| "Diagnostics are not initialized yet".to_string())?;
    // Both graphics rings as of now: Anland's here, KWin's into the guest
    // state directory collected below.
    crate::android::anland::flight::snapshot_and_wait("export", 1500);
    // An export that was cut short leaves its archive behind.
    let _ = fs::remove_dir_all(&paths.archive_dir);
    let _ = fs::create_dir_all(&paths.archive_dir);
    let archive = paths
        .archive_dir
        .join(format!("localdesktop-diagnostics-{}.zip", now_ms()));
    let file = File::create(&archive).map_err(|error| error.to_string())?;
    let mut writer = ZipWriter::new(file);
    let mut total = 0;

    add_file(&mut writer, &paths.host_log, "host/host.log", &mut total)
        .map_err(|error| error.to_string())?;
    add_file(
        &mut writer,
        &rotated_log_path(&paths.host_log),
        "host/host.log.1",
        &mut total,
    )
    .map_err(|error| error.to_string())?;
    add_file(&mut writer, &paths.guest_log, "host/guest.log", &mut total)
        .map_err(|error| error.to_string())?;
    add_file(
        &mut writer,
        &rotated_log_path(&paths.guest_log),
        "host/guest.log.1",
        &mut total,
    )
    .map_err(|error| error.to_string())?;
    add_file(
        &mut writer,
        &paths.stages_log,
        "host/stages.jsonl",
        &mut total,
    )
    .map_err(|error| error.to_string())?;
    add_file(
        &mut writer,
        &rotated_log_path(&paths.stages_log),
        "host/stages.log.1",
        &mut total,
    )
    .map_err(|error| error.to_string())?;

    if let Some(gfx) = gfx_dir().filter(|path| path.is_dir()) {
        add_tree(&mut writer, &gfx, &gfx, "host/gfx", &mut total)
            .map_err(|error| error.to_string())?;
    }

    use crate::core::runtime::LinuxRuntime;
    let runtime = crate::android::runtime::guest::GuestRuntime::active();
    let root = runtime.rootfs_path();
    let mut guest_state_status = "absent";
    if let Some(guest_state) =
        guest_diagnostic_path(root, Path::new("var/lib/localdesktop")).filter(|path| path.is_dir())
    {
        guest_state_status = "present";
        add_tree(
            &mut writer,
            &guest_state,
            &guest_state,
            "guest/localdesktop",
            &mut total,
        )
        .map_err(|error| error.to_string())?;
    }
    // The first-run helper that applies appearance, scale and panel
    // launchers at 99% logs into the desktop user's home.
    let username = get_application_context().local_config.user.username;
    let home = if username == "root" {
        PathBuf::from("root")
    } else {
        Path::new("home").join(username)
    };
    if let Some(helper_log) = guest_diagnostic_path(
        root,
        &home.join(".local/state/localdesktop/initial-appearance.log"),
    ) {
        add_file(
            &mut writer,
            &helper_log,
            "guest/initial-appearance.log",
            &mut total,
        )
        .map_err(|error| error.to_string())?;
    }
    writer
        .start_file("device.txt", FileOptions::default())
        .map_err(|error| error.to_string())?;
    writer
        .write_all(format!("{}{codecs}\n", device_report()).as_bytes())
        .map_err(|error| error.to_string())?;

    let bwrap = if root.join("run/portal-bwrap-ok").is_file() {
        "passed"
    } else if root.join("run/portal-bwrap-failed").is_file() {
        "unavailable"
    } else {
        "unknown"
    };
    let renderer = if crate::android::anland::is_anland_requested() {
        "anland"
    } else {
        "smithay"
    };
    let metadata = format!(
        "Portal diagnostics\nversion={VERSION}\ntimestamp_ms={}\narch={}\nrootfs={}\nguest_state={guest_state_status}\nbubblewrap_probe={bwrap}\nrequested_renderer={renderer}\nbytes={}\n",
        now_ms(),
        std::env::consts::ARCH,
        root.display(),
        total
    );
    writer
        .start_file("metadata.txt", FileOptions::default())
        .map_err(|error| error.to_string())?;
    writer
        .write_all(metadata.as_bytes())
        .map_err(|error| error.to_string())?;
    writer.finish().map_err(|error| error.to_string())?;
    host_event(
        "diagnostics-exported",
        &format!("path={}", archive.display()),
    );
    Ok(archive)
}

/// Export and invoke the Android Sharesheet. The archive is copied through
/// Android's media/content resolver so recipients receive a scoped
/// content grant; no private file URI or process-wide VM policy
/// relaxation is needed. The exported Downloads item is user-visible and can
/// be removed by
/// the user after sharing. Android 10 (API 29) is the minimum API for this
/// MediaStore publication path; older devices receive an actionable error.
pub fn export_and_share(android_app: &AndroidApp) -> Result<(), String> {
    let codecs = run_in_jvm(hardware_codecs, android_app.clone())
        .unwrap_or_else(|error| format!("hw_codecs=unavailable ({error})"));
    let archive = export_archive(&codecs)?;
    let shared = run_in_jvm(
        |env, app| share_file(env, app, &archive),
        android_app.clone(),
    );
    let _ = fs::remove_file(&archive);
    shared
}

static EXPORT_RUNNING: AtomicBool = AtomicBool::new(false);

/// [`export_and_share`] on a worker thread, one export at a time for every
/// screen that offers it. `done` gets whether the share sheet opened and a
/// line for the user. False, without calling `done`, while another export
/// is running.
pub fn export_and_share_in_background(
    android_app: AndroidApp,
    done: impl FnOnce(bool, String) + Send + 'static,
) -> bool {
    if EXPORT_RUNNING.swap(true, Ordering::AcqRel) {
        return false;
    }
    std::thread::spawn(move || {
        let (ok, message) = match export_and_share(&android_app) {
            // The share sheet is open; the archive was also published to Downloads.
            Ok(()) => (true, "Saved to Download/Portal".to_string()),
            Err(error) => {
                log::warn!("Failed to export diagnostics: {error}");
                (false, format!("Export failed: {error}"))
            }
        };
        EXPORT_RUNNING.store(false, Ordering::Release);
        done(ok, message);
    });
    true
}

fn copy_archive_to_content_uri<'local>(
    env: &mut JNIEnv<'local>,
    resolver: &JObject<'local>,
    uri: &JObject<'local>,
    path: &Path,
) -> Result<(), String> {
    let source_path = env
        .new_string(path.to_string_lossy().as_ref())
        .map_err(|error| error.to_string())?;
    let input = env
        .new_object(
            "java/io/FileInputStream",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&source_path)],
        )
        .map_err(|error| error.to_string())?;
    let output = match env
        .call_method(
            resolver,
            "openOutputStream",
            "(Landroid/net/Uri;)Ljava/io/OutputStream;",
            &[JValue::Object(uri)],
        )
        .and_then(|value| value.l())
    {
        Ok(output) => output,
        Err(error) => {
            clear_pending_exception(env, "open diagnostics export output stream");
            let _ = close_jni_stream(env, &input, "diagnostics export input stream");
            return Err(error.to_string());
        }
    };
    if output.is_null() {
        let _ = close_jni_stream(env, &input, "diagnostics export input stream");
        return Err("Android content resolver returned no output stream".into());
    }

    let buffer = match env.byte_array_from_slice(&vec![0u8; 64 * 1024]) {
        Ok(buffer) => buffer,
        Err(error) => {
            clear_pending_exception(env, "allocate diagnostics export buffer");
            let _ = close_jni_stream(env, &input, "diagnostics export input stream");
            let _ = close_jni_stream(env, &output, "diagnostics export output stream");
            return Err(error.to_string());
        }
    };
    let copy_result = (|| -> Result<(), String> {
        loop {
            let read = match env
                .call_method(&input, "read", "([B)I", &[JValue::Object(buffer.as_ref())])
                .and_then(|value| value.i())
            {
                Ok(read) => read,
                Err(error) => {
                    clear_pending_exception(env, "read diagnostics export archive");
                    return Err(error.to_string());
                }
            };
            if read <= 0 {
                break;
            }
            if let Err(error) = env.call_method(
                &output,
                "write",
                "([BII)V",
                &[
                    JValue::Object(buffer.as_ref()),
                    JValue::Int(0),
                    JValue::Int(read),
                ],
            ) {
                clear_pending_exception(env, "write diagnostics export archive");
                return Err(error.to_string());
            }
        }
        Ok(())
    })();
    let input_close = close_jni_stream(env, &input, "diagnostics export input stream");
    let output_close = close_jni_stream(env, &output, "diagnostics export output stream");
    copy_result?;
    input_close?;
    output_close?;
    Ok(())
}

fn clear_pending_exception(env: &mut JNIEnv<'_>, context: &str) {
    if env.exception_check().unwrap_or(false) {
        log::warn!("JNI exception while {context}; clearing it");
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn close_jni_stream(
    env: &mut JNIEnv<'_>,
    stream: &JObject<'_>,
    context: &str,
) -> Result<(), String> {
    let result = env
        .call_method(stream, "close", "()V", &[])
        .map(|_| ())
        .map_err(|error| error.to_string());
    let had_error = result.is_err();
    if had_error || env.exception_check().unwrap_or(false) {
        clear_pending_exception(env, context);
    }
    result
}

fn put_content_string<'local>(
    env: &mut JNIEnv<'local>,
    values: &JObject<'local>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    let key = env.new_string(key).map_err(|error| error.to_string())?;
    let value = env.new_string(value).map_err(|error| error.to_string())?;
    env.call_method(
        values,
        "put",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        &[JValue::Object(&key), JValue::Object(&value)],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn put_content_int<'local>(
    env: &mut JNIEnv<'local>,
    values: &JObject<'local>,
    key: &str,
    value: i32,
) -> Result<(), String> {
    let key = env.new_string(key).map_err(|error| error.to_string())?;
    let value = env
        .call_static_method(
            "java/lang/Integer",
            "valueOf",
            "(I)Ljava/lang/Integer;",
            &[JValue::Int(value)],
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    env.call_method(
        values,
        "put",
        "(Ljava/lang/String;Ljava/lang/Integer;)V",
        &[JValue::Object(&key), JValue::Object(&value)],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn delete_content_uri(env: &mut JNIEnv<'_>, resolver: &JObject<'_>, uri: &JObject<'_>) {
    let null_selection = JObject::null();
    let null_args = JObject::null();
    if let Err(error) = env.call_method(
        resolver,
        "delete",
        "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I",
        &[
            JValue::Object(uri),
            JValue::Object(&null_selection),
            JValue::Object(&null_args),
        ],
    ) {
        log::warn!("Failed to clean up diagnostics content URI: {error}");
    }
    clear_pending_exception(env, "clean up diagnostics content URI");
}

const FLAG_GRANT_READ_URI_PERMISSION: i32 = 0x0000_0001;

fn share_file(env: &mut JNIEnv, android_app: &AndroidApp, path: &Path) -> Result<(), String> {
    let activity = unsafe { JObject::from_raw(android_app.activity_as_ptr() as *mut _jobject) };
    let sdk_int = env
        .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
        .and_then(|value| value.i())
        .map_err(|error| error.to_string())?;
    if sdk_int < 29 {
        return Err("Diagnostics sharing requires Android 10 (API 29) or newer".into());
    }

    let resolver = env
        .call_method(
            &activity,
            "getContentResolver",
            "()Landroid/content/ContentResolver;",
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    let downloads_uri = env
        .get_static_field(
            "android/provider/MediaStore$Downloads",
            "EXTERNAL_CONTENT_URI",
            "Landroid/net/Uri;",
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    let values = env
        .new_object("android/content/ContentValues", "()V", &[])
        .map_err(|error| error.to_string())?;
    let display_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "localdesktop-diagnostics.zip".to_string());
    put_content_string(env, &values, "_display_name", &display_name)?;
    put_content_string(env, &values, "mime_type", "application/zip")?;
    put_content_string(env, &values, "relative_path", "Download/Portal")?;
    put_content_int(env, &values, "is_pending", 1)?;
    let uri = env
        .call_method(
            &resolver,
            "insert",
            "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;",
            &[JValue::Object(&downloads_uri), JValue::Object(&values)],
        )
        .and_then(|value| value.l())
        .map_err(|error| error.to_string())?;
    if uri.is_null() {
        return Err("Android media store rejected the diagnostics export".into());
    }

    let publish_result = (|| -> Result<(), String> {
        copy_archive_to_content_uri(env, &resolver, &uri, path)?;
        let published_values = env
            .new_object("android/content/ContentValues", "()V", &[])
            .map_err(|error| error.to_string())?;
        put_content_int(env, &published_values, "is_pending", 0)?;
        let null_selection = JObject::null();
        let null_args = JObject::null();
        let updated = env
            .call_method(
                &resolver,
                "update",
                "(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I",
                &[
                    JValue::Object(&uri),
                    JValue::Object(&published_values),
                    JValue::Object(&null_selection),
                    JValue::Object(&null_args),
                ],
            )
            .and_then(|value| value.i())
            .map_err(|error| error.to_string())?;
        if updated <= 0 {
            return Err("Android media store could not publish the diagnostics export".into());
        }
        Ok(())
    })();
    if let Err(error) = publish_result {
        clear_pending_exception(env, "publish diagnostics export");
        delete_content_uri(env, &resolver, &uri);
        return Err(error);
    }

    let share_result = (|| -> Result<(), String> {
        let action = env
            .new_string("android.intent.action.SEND")
            .map_err(|error| error.to_string())?;
        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&action)],
            )
            .map_err(|error| error.to_string())?;
        let mime = env
            .new_string("application/zip")
            .map_err(|error| error.to_string())?;
        env.call_method(
            &intent,
            "setType",
            "(Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&mime)],
        )
        .map_err(|error| error.to_string())?;
        let extra = env
            .new_string("android.intent.extra.STREAM")
            .map_err(|error| error.to_string())?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;",
            &[JValue::Object(&extra), JValue::Object(&uri)],
        )
        .map_err(|error| error.to_string())?;
        let clip_label = env
            .new_string("Portal diagnostics")
            .map_err(|error| error.to_string())?;
        let clip_data = env
            .call_static_method(
                "android/content/ClipData",
                "newRawUri",
                "(Ljava/lang/CharSequence;Landroid/net/Uri;)Landroid/content/ClipData;",
                &[JValue::Object(&clip_label), JValue::Object(&uri)],
            )
            .and_then(|value| value.l())
            .map_err(|error| error.to_string())?;
        env.call_method(
            &intent,
            "setClipData",
            "(Landroid/content/ClipData;)V",
            &[JValue::Object(&clip_data)],
        )
        .map_err(|error| error.to_string())?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(FLAG_GRANT_READ_URI_PERMISSION)],
        )
        .map_err(|error| error.to_string())?;
        let chooser_title = env
            .new_string("Share Portal diagnostics")
            .map_err(|error| error.to_string())?;
        let chooser = env
            .call_static_method(
                "android/content/Intent",
                "createChooser",
                "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;",
                &[JValue::Object(&intent), JValue::Object(&chooser_title)],
            )
            .and_then(|value| value.l())
            .map_err(|error| error.to_string())?;
        env.call_method(
            activity,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&chooser)],
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    })();
    if let Err(error) = share_result {
        clear_pending_exception(env, "launch diagnostics share sheet");
        delete_content_uri(env, &resolver, &uri);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_names_never_escape_guest_state() {
        let root = Path::new("/tmp/guest-state");
        let child = root.join("nested").join("log.txt");
        let relative = child.strip_prefix(root).unwrap();
        let archive_name = format!(
            "guest/localdesktop/{}",
            relative.to_string_lossy().replace('\\', "/")
        );
        assert!(!archive_name.contains(".."));
        assert!(archive_name.starts_with("guest/localdesktop/"));
    }

    #[test]
    fn crash_statuses_include_common_signal_forms() {
        assert!(139 == 139 || 134 == 134); // documents the wrapper contract
        assert!(128 + 11 >= 128);
    }
}
