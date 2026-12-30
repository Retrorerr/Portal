//! Experimental hardware video decoding for the guest (VA-API over `MediaCodec`).
//!
//! The `SoC`'s V4L2 decoder nodes (`/dev/video32`/`33` on SM8750) are
//! `system:camera 0660`, so an app can't drive the hardware decoder directly.
//! `MediaCodec` is the only path: `libportal_va_daemon.so` (termux-va, see
//! `third_party/termux-va`) runs in the app context and decodes for guest
//! clients over a Unix socket in the guest's `/tmp`, handing frames back
//! through a shared-memory slot pool. On the guest side, VA-API clients
//! (`FFmpeg`, mpv, Firefox's RDD process) load the `termuxva` driver, Mesa's
//! VA frontend with the termux-va bridge.
//!
//! The graphics driver brings it (`patches/mesa`). Layers from before the
//! driver had one source don't, so those use the VA layer: a pinned release
//! asset, installed into `files/va-layer` by the setup stage and, for
//! installs that predate it, in the background at launch. On by default;
//! `files/hw-video-decode` containing `off` turns it off. Without the daemon
//! or the driver, `vaInitialize` fails at once and clients fall back to
//! software decoding.

use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::android::utils::application_context::get_application_context;
use crate::core::config;

const DAEMON_LIB: &str = "libportal_va_daemon.so";
const DRIVER_FILE: &str = "termuxva_drv_video.so";

/// The separate driver for older layers, gzip-compressed. Its source is
/// listed in `patches/mesa/README.md`. Every byte is pinned; any mismatch
/// fails closed and retries on a later launch.
pub const LAYER_VERSION: &str = "r1-20261127b";
const LAYER_URL: &str = "https://github.com/Retrorerr/Portal/releases/download/va-layer-r1-20261127b/termuxva_drv_video.so.gz";
const LAYER_COMPRESSED_BYTES: u64 = 3_012_053;
const LAYER_SHA256: &str = "3ac3c51d5c4d06b00e33977633593fd915459486c3eba4bb286377bf9168f963";
/// Upper bound for the decompressed driver.
const LAYER_MAX_BYTES: u64 = 64 << 20;
/// `<version> <sha256>` of the installed driver, beside the layer directory.
const LAYER_MARKER: &str = "va-layer.complete";
/// Guest directory the VA layer is bound over (`LIBVA_DRIVERS_PATH`).
const GUEST_LAYER_DIR: &str = "/usr/local/lib/portal/va";
/// Guest path of the daemon socket; the host side is `<rootfs>/tmp/termux-va`.
const GUEST_SOCKET: &str = "/tmp/termux-va/termux-va.sock";
const SOCKET_NAME: &str = "termux-va.sock";
/// A short link to the socket's directory, in Portal's files.
const SOCKET_LINK: &str = "va-run";

static SUPERVISOR_STARTED: AtomicBool = AtomicBool::new(false);

fn layer_dir() -> PathBuf {
    Path::new(config::APP_FILES_ROOT).join("va-layer")
}

fn files_root() -> PathBuf {
    Path::new(config::APP_FILES_ROOT).to_path_buf()
}

/// Whether hardware video decoding is wanted: on unless
/// `files/hw-video-decode` says `off`. The driver exports decoded frames
/// through KGSL only, so other GPUs keep software decoding.
fn wanted() -> bool {
    Path::new(crate::core::drm_nodes::KGSL_DEVICE).exists()
        && fs::read_to_string(files_root().join("hw-video-decode"))
            .map_or(true, |value| value.trim() != "off")
}

fn marker_line() -> String {
    format!("{LAYER_VERSION} {LAYER_SHA256}")
}

/// The directory of the video driver inside the graphics driver, when that
/// brings one.
fn bundled_driver_dir() -> Option<PathBuf> {
    use crate::core::mesa_layer::{layer_paths, VIDEO_DRIVER_REL};
    crate::android::guest::mesa_layer::is_complete_driver()
        .then(|| layer_paths(&files_root()).target.join(VIDEO_DRIVER_REL))
        .and_then(|driver| driver.parent().map(Path::to_path_buf))
}

/// Where the installed video driver comes from, for diagnostics.
pub fn driver_source() -> &'static str {
    if bundled_driver_dir().is_some() {
        "graphics-driver"
    } else {
        LAYER_VERSION
    }
}

/// The graphics driver brings the video driver, or the pinned separate one
/// is in place (marker and file agree).
pub fn layer_installed() -> bool {
    if bundled_driver_dir().is_some() {
        return true;
    }
    fs::read_to_string(files_root().join(LAYER_MARKER))
        .is_ok_and(|marker| marker.trim() == marker_line())
        && layer_dir().join(DRIVER_FILE).is_file()
}

/// Guest environment selecting the termux-va VA driver. Set whenever
/// decoding is wanted, so a driver installed during the session works in
/// apps started after it lands; until then libva fails to load the driver
/// and clients decode in software.
pub fn guest_env() -> Vec<(String, String)> {
    if !wanted() {
        return Vec::new();
    }
    let drivers_path = if config::active_distro().uses_host_va_layer() {
        GUEST_LAYER_DIR
    } else {
        // Arch ships termuxva_drv_video.so natively in its [portal] mesa package.
        "/usr/lib/dri"
    };
    vec![
        ("LIBVA_DRIVER_NAME".into(), "termuxva".into()),
        ("LIBVA_DRIVERS_PATH".into(), drivers_path.into()),
        ("TERMUX_VA_BRIDGE".into(), "1".into()),
        ("TERMUX_VA_GPU_BACKEND".into(), "kgsl".into()),
        ("TERMUX_VA_SOCKET".into(), GUEST_SOCKET.into()),
    ]
}

/// The video driver's directory, bound over [`GUEST_LAYER_DIR`].
pub fn session_binds() -> Vec<crate::core::runtime::BindMount> {
    if !config::active_distro().uses_host_va_layer() || !wanted() {
        return Vec::new();
    }
    let directory = bundled_driver_dir().unwrap_or_else(layer_dir);
    if fs::create_dir_all(&directory).is_err() {
        return Vec::new();
    }
    vec![crate::core::runtime::BindMount::new(
        directory,
        GUEST_LAYER_DIR,
    )]
}

fn socket_dir() -> PathBuf {
    crate::android::runtime::guest::GuestRuntime::active()
        .rootfs_path()
        .join("tmp/termux-va")
}

/// `dir` through a short link: a socket's path may be 107 bytes long, which
/// the folder of a workspace with a long name leaves no room for.
fn short_path(dir: &Path) -> PathBuf {
    let link = files_root().join(SOCKET_LINK);
    let _ = fs::remove_file(&link);
    match std::os::unix::fs::symlink(dir, &link) {
        Ok(()) => link,
        Err(error) => {
            log::warn!("[VideoDecode] link {}: {error}", link.display());
            dir.to_path_buf()
        }
    }
}

/// The running daemon and the socket directory it serves.
static DAEMON_PID: AtomicI32 = AtomicI32::new(0);
static SERVED_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Has the supervisor look at the workspace again.
static WAKE: OnceLock<UnixStream> = OnceLock::new();

/// Whether the socket is the active workspace's and still in place: a switch
/// makes another workspace's `/tmp` the guest's.
fn serves_workspace() -> bool {
    let dir = socket_dir();
    let served = SERVED_DIR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    served.as_ref() == Some(&dir) && dir.join(SOCKET_NAME).exists()
}

/// After a workspace switch, end the daemon that serves the old one and have
/// the supervisor listen in the new one.
fn follow_workspace() {
    let Some(mut wake) = WAKE.get() else { return };
    if serves_workspace() {
        return;
    }
    let pid = DAEMON_PID.load(Ordering::Acquire);
    if pid > 0 {
        log::info!("[VideoDecode] ending the daemon of another workspace");
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
    let _ = wake.write_all(b"x");
}

/// Install the pinned driver when it is missing, then take connections for
/// the decode daemon. Runs in the background; a failed download retries on
/// the next launch.
pub fn spawn_after_ready() {
    if !wanted() {
        return;
    }
    follow_workspace();
    if !config::active_distro().uses_host_va_layer() || layer_installed() {
        spawn_supervisor();
        return;
    }
    thread::spawn(|| match install_layer() {
        Ok(()) => spawn_supervisor(),
        Err(error) => log::warn!("[VideoDecode] VA layer unavailable: {error:#}"),
    });
}

/// Setup stage: install the driver before the desktop first starts. Never
/// fails setup; the launch path retries.
pub fn install_for_setup() {
    if !config::active_distro().uses_host_va_layer() {
        return;
    }
    if wanted() && !layer_installed() {
        if let Err(error) = install_layer() {
            log::warn!("[VideoDecode] VA layer install deferred to launch: {error:#}");
        }
    }
}

fn install_layer() -> anyhow::Result<()> {
    static INSTALLING: Mutex<()> = Mutex::new(());
    let _guard = INSTALLING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if layer_installed() {
        return Ok(());
    }
    let mut attempt = 0;
    loop {
        attempt += 1;
        match install_attempt() {
            Ok(()) => {
                log::info!("[VideoDecode] VA layer {LAYER_VERSION} installed");
                return Ok(());
            }
            Err(error) if attempt < 3 => {
                log::warn!("[VideoDecode] VA layer attempt {attempt}/3 failed: {error:#}");
                thread::sleep(Duration::from_secs(5 * attempt));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Download, verify (size and SHA-256 of the compressed asset), decompress
/// beside the driver and rename it into place, then write the marker. The
/// marker goes first so an interrupted replacement never counts as current.
fn install_attempt() -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(crate::core::provisioning::DOWNLOAD_STALL_TIMEOUT)
        .build()?;
    let mut response = client.get(LAYER_URL).send()?.error_for_status()?;
    let mut compressed = Vec::with_capacity(LAYER_COMPRESSED_BYTES as usize);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        compressed.extend_from_slice(&buf[..n]);
        anyhow::ensure!(
            compressed.len() as u64 <= LAYER_COMPRESSED_BYTES,
            "download exceeds {LAYER_COMPRESSED_BYTES} bytes"
        );
    }
    anyhow::ensure!(
        compressed.len() as u64 == LAYER_COMPRESSED_BYTES,
        "size mismatch: got {}, expected {LAYER_COMPRESSED_BYTES}",
        compressed.len()
    );
    let digest = format!("{:x}", Sha256::digest(&compressed));
    anyhow::ensure!(digest == LAYER_SHA256, "SHA-256 mismatch: got {digest}");

    let dir = layer_dir();
    fs::create_dir_all(&dir)?;
    let _ = fs::remove_file(files_root().join(LAYER_MARKER));
    let staging = dir.join(format!("{DRIVER_FILE}.partial"));
    let mut driver = Vec::new();
    flate2::read::GzDecoder::new(compressed.as_slice())
        .take(LAYER_MAX_BYTES + 1)
        .read_to_end(&mut driver)?;
    anyhow::ensure!(
        driver.len() as u64 <= LAYER_MAX_BYTES && driver.starts_with(b"\x7fELF"),
        "decompressed driver is not a plausible ELF library"
    );
    let mut file = fs::File::create(&staging)?;
    file.write_all(&driver)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&staging, dir.join(DRIVER_FILE))?;
    crate::core::mesa_layer::sync_dir_best_effort(&dir);

    let marker = files_root().join(LAYER_MARKER);
    let temporary = marker.with_extension("tmp");
    fs::write(&temporary, marker_line())?;
    fs::rename(&temporary, &marker)?;
    crate::core::mesa_layer::sync_dir_best_effort(&files_root());
    Ok(())
}

/// Copy the daemon's log to the host log, the only record of a decoder stall
/// after the fact. A page full of short clips opens sessions quickly, so lines
/// beyond the budget are counted and dropped.
fn forward_daemon_log(stderr: impl Read) {
    const LINES_PER_MINUTE: u32 = 240;
    let mut window = Instant::now();
    let (mut lines, mut dropped) = (0u32, 0u32);
    for line in std::io::BufRead::lines(std::io::BufReader::new(stderr)).map_while(Result::ok) {
        if window.elapsed() >= Duration::from_secs(60) {
            if dropped > 0 {
                log::warn!("[VideoDecode] daemon: {dropped} log lines dropped");
            }
            window = Instant::now();
            (lines, dropped) = (0, 0);
        }
        lines += 1;
        if lines <= LINES_PER_MINUTE {
            log::info!("[VideoDecode] daemon: {line}");
        } else {
            dropped += 1;
        }
    }
}

/// The daemon's socket in `dir`, open to every guest user, and the short path
/// it was bound at.
fn listen(dir: &Path) -> std::io::Result<(UnixListener, PathBuf)> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o1777))?;
    let socket = short_path(dir).join(SOCKET_NAME);
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o666))?;
    listener.set_nonblocking(true)?;
    Ok((listener, socket))
}

/// Wait until a client connects (`true`) or [`follow_workspace`] calls.
fn client_waits(listener: &UnixListener, mut wake: &UnixStream) -> bool {
    let mut waited = [listener.as_raw_fd(), wake.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // SAFETY: the array outlives the call.
    unsafe { libc::poll(waited.as_mut_ptr(), 2, -1) };
    if waited[1].revents != 0 {
        let _ = wake.read(&mut [0; 16]);
        return false;
    }
    waited[0].revents != 0
}

/// Run the daemon for the connections waiting on `listener`, until it has
/// had none for a while.
fn run_daemon(binary: &Path, listener: &UnixListener, socket: &Path) -> std::io::Result<()> {
    let mut command = Command::new(binary);
    command
        .arg("--activated")
        .arg("--sock")
        .arg(socket)
        .stdin(Stdio::from(OwnedFd::from(listener.try_clone()?)))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::android::utils::child_fds::close_inherited_fds(&mut command);
    let mut child = command.spawn()?;
    DAEMON_PID.store(child.id() as i32, Ordering::Release);
    if let Some(stderr) = child.stderr.take() {
        thread::spawn(move || forward_daemon_log(stderr));
    }
    let waited = child.wait();
    DAEMON_PID.store(0, Ordering::Release);
    match waited? {
        status if status.success() => Ok(()),
        status => Err(std::io::Error::other(format!("exited: {status}"))),
    }
}

/// Listen for the guest's video players. The daemon loads Android's media
/// libraries (17 MB), so it runs only while one is connected.
fn spawn_supervisor() {
    if SUPERVISOR_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let binary = get_application_context()
        .native_library_dir
        .join(DAEMON_LIB);
    if !binary.exists() {
        log::warn!("[VideoDecode] {DAEMON_LIB} missing; hardware video decoding unavailable");
        return;
    }
    let wake = match UnixStream::pair() {
        Ok((sender, receiver)) => {
            let _ = WAKE.set(sender);
            receiver
        }
        Err(error) => {
            log::error!("[VideoDecode] socket pair: {error}");
            return;
        }
    };
    thread::spawn(move || {
        let mut backoff = Duration::from_secs(1);
        loop {
            let dir = socket_dir();
            let (listener, socket) = match listen(&dir) {
                Ok(listening) => listening,
                Err(error) => {
                    log::error!("[VideoDecode] listen in {}: {error}", dir.display());
                    thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    continue;
                }
            };
            backoff = Duration::from_secs(1);
            *SERVED_DIR
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir);
            while serves_workspace() {
                if !client_waits(&listener, &wake) {
                    continue;
                }
                if let Err(error) = run_daemon(&binary, &listener, &socket) {
                    log::warn!("[VideoDecode] {DAEMON_LIB}: {error}");
                    // Those still waiting decode in software.
                    while listener.accept().is_ok() {}
                }
            }
        }
    });
}
