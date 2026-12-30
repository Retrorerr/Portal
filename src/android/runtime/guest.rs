use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "android")]
use std::os::unix::process::CommandExt;

use crate::android::diagnostics;
use crate::android::utils::application_context::get_application_context;
use crate::android::utils::thread::spawn_named;
use crate::core::config;
use crate::core::guest_fonts;
use crate::core::runtime::output::GuestOutput;
use crate::core::runtime::{LogCallback, ProcessSpec};
use crate::core::signal::{self, Signal};
use winit::platform::android::activity::AndroidApp;

pub(super) const SUPPORT_CHECK_BINARY: &str = "ld-linux-aarch64.so.1";
/// Host directory (under the app's files) that Portal's game panel writes
/// `game.conf` / `app-<appid>.conf` into, and where the guest sees it.
/// Must match `GameSettings.DIR` / `GameSettings.GUEST_DIR` in Kotlin.
const GAME_SETTINGS_DIR: &str = "game-settings";
const GAME_SETTINGS_GUEST: &str = "/usr/local/lib/portal/settings";
/// `sh -c` script for a session with system services: `$0` is the
/// session command, `$1` its user (see `ProcessSpec::system_services`).
const SESSION_WITH_SYSTEM_SERVICES: &str = r#"services=/usr/local/sbin/portal-system-services
[ -x "$services" ] && "$services" start
runuser -u "$1" -- sh -c "$0"
status=$?
[ -x "$services" ] && "$services" stop
exit $status"#;

/// The guest runtime: runs guest commands under tawcroot.
#[derive(Debug, Clone)]
pub struct GuestRuntime {
    rootfs: PathBuf,
}

impl GuestRuntime {
    pub fn new(rootfs: impl Into<PathBuf>) -> Self {
        Self {
            rootfs: rootfs.into(),
        }
    }

    pub fn active() -> Self {
        Self::new(config::rootfs())
    }

    pub fn is_supported(android_app: &AndroidApp) -> bool {
        // tawcroot needs seccomp trapping and memfd (Android 8+ kernels). Its
        // verdict is cached for the process, so it must first be made here,
        // after the probe binary exists.
        let supported = if Self::ensure_support_probe_rootfs(android_app).is_some() {
            super::tawcroot::usable()
        } else {
            log::info!("Support probe asset missing or could not be extracted");
            false
        };

        if !supported {
            // This capability check runs before first-run provisioning. Keep
            // its diagnostic on the Android side rather than creating files
            // inside runtime-B, which must remain absent until a plan is
            // accepted.
            diagnostics::host_event(
                "support-probe-failed",
                "tawcroot did not complete the loader probe; device cannot run the ARM64 guest",
            );
            log::error!("⚡️ Device Unsupported");
        }
        supported
    }

    fn ensure_support_probe_rootfs(android_app: &AndroidApp) -> Option<()> {
        let context = get_application_context();
        let probe_exec = context.data_dir.join(SUPPORT_CHECK_BINARY);

        let asset_name = std::ffi::CString::new(SUPPORT_CHECK_BINARY).ok()?;
        let mut asset = android_app.asset_manager().open(&asset_name)?;

        let mut bytes = Vec::with_capacity(asset.length());
        asset.read_to_end(&mut bytes).ok()?;
        // Usually there from the last start. Writing it again would fail on a
        // full disk and pass for a device that can't run Portal.
        if fs::read(&probe_exec).is_ok_and(|current| current == bytes) {
            return Some(());
        }
        fs::write(&probe_exec, bytes).ok()?;
        fs::set_permissions(&probe_exec, fs::Permissions::from_mode(0o755)).ok()?;

        Some(())
    }
}

/// A pidfd for `pid` when the platform allows them (Android 12+; older
/// app seccomp filters kill the process on unknown syscalls).
#[cfg(target_os = "android")]
fn open_pidfd(pid: u32) -> Option<OwnedFd> {
    if crate::android::utils::ndk::api_level() < 31 {
        return None;
    }
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    // SAFETY: a fresh descriptor the caller alone owns.
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

#[cfg(not(target_os = "android"))]
fn open_pidfd(_pid: u32) -> Option<OwnedFd> {
    None
}

/// Sleep until the child may have exited: on its pidfd, which the exit
/// wakes, or else on a poll that slows down once the command has run a
/// while. `stop` and `limit` end the sleep too.
fn wait_for_exit(
    pidfd: Option<&OwnedFd>,
    running: Duration,
    stop: Option<&Signal>,
    limit: Option<Duration>,
) {
    let Some(pidfd) = pidfd else {
        let quick = running < Duration::from_secs(2);
        thread::sleep(Duration::from_millis(if quick { 20 } else { 250 }));
        return;
    };
    signal::wait(stop.as_slice(), &[pidfd.as_raw_fd()], limit);
}

fn drain_stream<R>(
    reader: R,
    command: String,
    user: String,
    stream: &'static str,
    log_lines: bool,
    callback: Option<LogCallback>,
    stop: Arc<Signal>,
) -> Vec<u8>
where
    R: Read + AsRawFd + Send + 'static,
{
    let fd = reader.as_raw_fd();
    let mut reader = BufReader::new(reader);
    let file_transfer = command.contains("portal-file-transfer");
    let mut output = GuestOutput::new(file_transfer && stream == "stderr");

    while !stop.is_raised() {
        let at_eof = match reader.fill_buf() {
            Ok([]) => true,
            Ok(buffer) => {
                let newline = buffer.iter().position(|&byte| byte == b'\n');
                let count = newline.map_or(buffer.len(), |index| index + 1);
                output.push_chunk(&buffer[..count]);
                reader.consume(count);
                if newline.is_none() {
                    continue;
                }
                false
            }
            // An incomplete line stays buffered until the next successful read.
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                signal::wait(&[&stop], &[fd], None);
                continue;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                let text = format!("stream-read-error={error}");
                diagnostics::guest_process_line(&command, &user, stream, &text);
                log::warn!("Failed to drain guest {stream}: {error}");
                break;
            }
        };
        if let Some(text) = output.finish_line() {
            if !file_transfer && log_lines {
                diagnostics::guest_process_line(&command, &user, stream, &text);
            }
            if stream == "stderr" && !text.is_empty() {
                log::debug!("guest-stderr: {text}");
            }
            if let Some(callback) = &callback {
                callback(text);
            }
        }
        if at_eof {
            break;
        }
    }

    output.into_bytes()
}

#[cfg(target_os = "android")]
fn set_nonblocking<R: AsRawFd>(reader: &R) -> std::io::Result<()> {
    let fd = reader.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "android")]
fn signal_process_group(process_group: Option<libc::pid_t>, signal: libc::c_int) -> bool {
    let Some(process_group) = process_group.filter(|group| *group > 1) else {
        return false;
    };
    unsafe { libc::kill(-process_group, signal) == 0 }
}

/// A tawcroot `-b` bind; `dst` defaults to `src`.
fn bind(src: &str, dst: Option<&str>) -> [String; 2] {
    ["-b".to_string(), format!("{src}:{}", dst.unwrap_or(src))]
}

impl GuestRuntime {
    /// The guest's root directory on Android's storage.
    pub fn rootfs_path(&self) -> &Path {
        &self.rootfs
    }

    /// Run a guest command to its end and collect its output, which `log`
    /// also gets line by line. Raising `cancel` ends it early.
    pub fn execute(
        &self,
        spec: ProcessSpec,
        log: Option<LogCallback>,
        cancel: Option<Arc<Signal>>,
    ) -> Output {
        self.execute_with_streams(spec, None, None, log, None, cancel)
    }

    /// Execute through the selected engine with binary stdin/stdout. Control
    /// messages stay on stderr; binary output never reaches the line logger.
    pub fn execute_with_streams(
        &self,
        spec: ProcessSpec,
        input: Option<fs::File>,
        output: Option<fs::File>,
        log: Option<LogCallback>,
        progress: Option<LogCallback>,
        cancel: Option<Arc<Signal>>,
    ) -> Output {
        let context = get_application_context();
        let user = spec.user.as_deref().unwrap_or("root");
        let log_stdout = spec.log_stdout;
        let command = spec.command;
        let user = user.to_string();
        let guest_home = if user == "root" {
            PathBuf::from("/root")
        } else {
            PathBuf::from("/home").join(&user)
        };
        let working_dir = guest_home;

        // Game pads: `/dev/input` is Portal's pty-backed pads, and tawcroot
        // answers their evdev ioctls (see `android::gamepad`), finding the
        // registry beside the bound input directory.
        let pad_input = crate::android::gamepad::input_dir();
        let pad_registry = crate::android::gamepad::registry_dir();
        let pads_ready =
            fs::create_dir_all(&pad_input).is_ok() && fs::create_dir_all(&pad_registry).is_ok();

        let rootfs_str = self.rootfs.to_string_lossy().to_string();
        // Without a marker the process-group kill still covers everything
        // but daemons that called setsid.
        let instance = super::tawcroot::Instance::new()
            .inspect_err(|error| log::warn!("No tawcroot instance marker for {command}: {error}"))
            .ok();
        let mut process = Command::new(super::tawcroot::binary());
        process.arg("-r").arg(&self.rootfs);
        if let Some(instance) = &instance {
            process.args(bind(
                &instance.bind_source().to_string_lossy(),
                Some(super::tawcroot::INSTANCE_GUEST_PATH),
            ));
        }
        super::tawcroot::ensure_dev_links(&self.rootfs);
        // Guests use the real umask, and Android starts apps at 077.
        #[cfg(target_os = "android")]
        unsafe {
            process.pre_exec(|| {
                libc::umask(0o022);
                Ok(())
            });
        }
        process
            .args(bind("/dev", None))
            .args(bind("/proc", None))
            .args(bind("/sys", None))
            .args(bind(&format!("{rootfs_str}/tmp"), Some("/dev/shm")))
            .args(bind("/dev/tty", Some("/dev/tty")));

        if pads_ready {
            process.args(bind(&pad_input.display().to_string(), Some("/dev/input")));
        }

        // Game settings from Portal's game panel (gaming/GameSettings.kt),
        // read by the Steam compatibility tools at each launch.
        // Only into an unpacked rootfs: the bind needs the guest directory.
        let game_settings = Path::new(config::APP_FILES_ROOT).join(GAME_SETTINGS_DIR);
        if self.rootfs.join("usr").is_dir()
            && fs::create_dir_all(&game_settings).is_ok()
            && fs::create_dir_all(
                self.rootfs
                    .join(GAME_SETTINGS_GUEST.trim_start_matches('/')),
            )
            .is_ok()
        {
            process.args(bind(
                &game_settings.display().to_string(),
                Some(GAME_SETTINGS_GUEST),
            ));
        }

        if self.rootfs.join("usr").is_dir()
            && fs::create_dir_all(
                self.rootfs
                    .join(guest_fonts::GUEST_FONTS.trim_start_matches('/')),
            )
            .is_ok()
        {
            process.args(bind(
                guest_fonts::ANDROID_FONTS,
                Some(guest_fonts::GUEST_FONTS),
            ));
        }

        let shared_storage = context.permission_all_files_access.then_some("/android");
        if let Some((host, guest)) = crate::android::documents::bind(&self.rootfs, shared_storage) {
            process.args(bind(&host, Some(guest)));
        }

        if context.permission_all_files_access {
            process
                .args(bind("/sdcard", Some("/android")))
                .args(bind("/sdcard", Some("/root/Android")));
            for (host, guest) in crate::android::drives::binds(&self.rootfs) {
                process.args(bind(host, Some(guest)));
            }
        }

        process
            .args(bind("/dev/urandom", Some("/dev/random")))
            // Android denies unprivileged reads of /proc/version. The guest
            // already seeds this file; bind it over the real one
            // so ordinary Debian launchers can probe the kernel.
            .args(bind(
                &format!("{rootfs_str}/proc/.version"),
                Some("/proc/version"),
            ));
        process
            .args(bind(
                &format!("{rootfs_str}/proc/.sysctl_entry_cap_last_cap"),
                Some("/proc/sys/kernel/cap_last_cap"),
            ))
            .args(bind(
                &format!("{rootfs_str}/proc/.sysctl_inotify_max_user_watches"),
                Some("/proc/sys/fs/inotify/max_user_watches"),
            ))
            .args(bind(
                &format!("{rootfs_str}/sys/.empty"),
                Some("/sys/fs/selinux"),
            ));

        for extra in &spec.extra_binds {
            process.args(bind(
                &extra.host_path.display().to_string(),
                Some(&extra.guest_path.display().to_string()),
            ));
        }

        #[cfg(target_os = "android")]
        process.process_group(0);
        // Children inherit the spawning thread's nice value, and Android runs
        // a foreground app's main thread at -10, above SystemUI's and the
        // launcher's main threads (0). The whole guest then outranked them: a busy guest starved them of
        // input handling until Android declared them not responding. Start
        // the guest at the normal priority for app work instead. Guests
        // cannot raise it again (RLIMIT_NICE is 0), only lower it.
        #[cfg(target_os = "android")]
        unsafe {
            process.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS, 0, 0);
                Ok(())
            });
        }

        process.arg("--");
        // Debug tooling must enter the same engine/rootfs/graphics mounts as
        // the desktop. Reconstructing these in Python silently tested the
        // wrong engine as root and stock (software) Mesa.
        #[cfg(feature = "portal-debug")]
        if spec.system_services {
            let record = serde_json::json!({
                "version": 1,
                "host_pid": std::process::id(),
                "engine": "tawcroot",
                "rootfs": self.rootfs,
                "user": user,
                "program": process.get_program().to_string_lossy(),
                "args": process.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>(),
                "env": process.get_envs().filter_map(|(key, value)| value.map(|value| (
                    key.to_string_lossy().into_owned(), value.to_string_lossy().into_owned()
                ))).collect::<std::collections::BTreeMap<_, _>>(),
            });
            let directory = context.data_dir.join("diagnostics");
            let temporary = directory.join("guest-launch.json.tmp");
            let saved = fs::create_dir_all(&directory)
                .and_then(|()| fs::write(&temporary, record.to_string()))
                .and_then(|()| fs::rename(&temporary, directory.join("guest-launch.json")));
            if let Err(error) = saved {
                log::warn!("Debug guest launch record unavailable: {error}");
            }
        }
        process.arg("/usr/bin/env").arg("-i");
        if user == "root" {
            process.arg("HOME=/root");
        } else {
            process.arg(format!("HOME=/home/{user}"));
        }

        process
            .arg("LANG=C.UTF-8")
            .arg("SHELL=/bin/bash")
            .arg("TERM=xterm-256color")
            .arg("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/games:/usr/games")
            .arg("TMPDIR=/tmp")
            .arg(format!("USER={user}"))
            .arg(format!("LOGNAME={user}"));

        for (k, v) in &spec.env {
            process.arg(format!("{k}={v}"));
        }

        process.arg(format!("PWD={}", working_dir.display()));

        let run_command = super::tawcroot::with_working_dir(&command, &working_dir);

        if user == "root" {
            process.arg("sh").arg("-c").arg(&run_command);
        } else if spec.system_services {
            // D-Bus and polkit tell clients apart by SO_PEERCRED, which the
            // engine fakes only within one instance: the system bus has to
            // run as root in this very instance, ahead of the user. It is
            // stopped afterwards so the instance can exit with the session.
            process
                .arg("sh")
                .arg("-c")
                .arg(SESSION_WITH_SYSTEM_SERVICES)
                .arg(&run_command)
                .arg(&user);
        } else {
            process
                .arg("runuser")
                .arg("-u")
                .arg(&user)
                .arg("--")
                .arg("sh")
                .arg("-c")
                .arg(&run_command);
        }

        use std::os::unix::process::ExitStatusExt;
        if let Some(input) = input {
            process.stdin(Stdio::from(input));
        }
        process.stdout(output.map_or_else(Stdio::piped, Stdio::from));
        process.stderr(Stdio::piped());
        // The session outlives the surface it starts on: a guest holding the
        // first one's buffers (~350 MB on a tablet) kept them after a resume.
        crate::android::utils::child_fds::close_inherited_fds(&mut process);
        let mut child = match process.spawn() {
            Ok(child) => child,
            Err(error) => {
                return Output {
                    status: std::process::ExitStatus::from_raw(126 << 8),
                    stdout: Vec::new(),
                    stderr: error.to_string().into_bytes(),
                }
            }
        };

        #[cfg(target_os = "android")]
        let process_group = {
            let child_pid = child.id() as libc::pid_t;
            let group = unsafe { libc::getpgid(child_pid) };
            (group == child_pid && group > 1).then_some(group)
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take().expect("stderr was not piped");
        #[cfg(target_os = "android")]
        {
            if let Some(stdout) = &stdout {
                if let Err(error) = set_nonblocking(stdout) {
                    log::warn!("Failed to make guest stdout nonblocking: {error}");
                }
            }
            if let Err(error) = set_nonblocking(&stderr) {
                log::warn!("Failed to make guest stderr nonblocking: {error}");
            }
        }
        let reader_stop = Arc::new(Signal::new());
        let stdout_command = command.clone();
        let stdout_user = user.clone();
        let stdout_callback = log;
        let stdout_stop = reader_stop.clone();
        let stdout_thread = spawn_named("guest-stdout", move || {
            let Some(stdout) = stdout else {
                return Vec::new();
            };
            drain_stream(
                stdout,
                stdout_command,
                stdout_user,
                "stdout",
                log_stdout,
                stdout_callback,
                stdout_stop,
            )
        });

        let stderr_command = command.clone();
        let stderr_user = user;
        let stderr_stop = reader_stop.clone();
        let stderr_thread = spawn_named("guest-stderr", move || {
            drain_stream(
                stderr,
                stderr_command,
                stderr_user,
                "stderr",
                true,
                progress,
                stderr_stop,
            )
        });

        let exit_fd = open_pidfd(child.id());
        let started = Instant::now();
        let held = super::tawcroot::held();
        let ran = || {
            let held = super::tawcroot::held().saturating_sub(held);
            started.elapsed().saturating_sub(held)
        };
        let mut terminate_deadline = None;
        let mut terminating = false;
        let status = loop {
            let cancelled = cancel.as_ref().is_some_and(|cancel| cancel.is_raised());
            let overdue = spec.time_limit.is_some_and(|limit| ran() >= limit);
            if (cancelled || overdue) && !terminating {
                #[cfg(target_os = "android")]
                let signalled_group = signal_process_group(process_group, libc::SIGTERM);
                #[cfg(not(target_os = "android"))]
                let signalled_group = false;
                if !signalled_group {
                    let _ = child.kill();
                }
                reader_stop.raise();
                terminating = true;
                if overdue {
                    log::error!(
                        "Guest command stopped after {:?}: {command}",
                        started.elapsed()
                    );
                }
                terminate_deadline = Some(Instant::now() + Duration::from_secs(2));
                diagnostics::host_event(
                    "guest-cancel",
                    &format!(
                        "command={} pid={} process_group={:?} signal=TERM",
                        command,
                        child.id(),
                        process_group,
                    ),
                );
            }

            match child.try_wait() {
                Ok(Some(status)) => {
                    // Nothing the command started outlives it: tawcroot has
                    // no tracer to kill its processes on exit.
                    #[cfg(target_os = "android")]
                    {
                        signal_process_group(process_group, libc::SIGKILL);
                        let killed = instance
                            .as_ref()
                            .map_or(0, super::tawcroot::Instance::kill_members);
                        if killed > 0 {
                            diagnostics::host_event(
                                "guest-exit-sweep",
                                &format!("command={command} killed={killed}"),
                            );
                        }
                    }
                    if terminate_deadline.is_some() {
                        #[cfg(target_os = "android")]
                        let signalled_group = signal_process_group(process_group, libc::SIGKILL);
                        #[cfg(not(target_os = "android"))]
                        let signalled_group = false;
                        if !signalled_group {
                            let _ = child.kill();
                        }
                        diagnostics::host_event(
                            "guest-cancel",
                            &format!(
                                "command={} pid={} process_group={:?} signal=KILL-after-exit",
                                command,
                                child.id(),
                                process_group,
                            ),
                        );
                    }
                    break status;
                }
                Ok(None) => {
                    if terminate_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                        #[cfg(target_os = "android")]
                        let signalled_group = signal_process_group(process_group, libc::SIGKILL);
                        #[cfg(not(target_os = "android"))]
                        let signalled_group = false;
                        if !signalled_group {
                            let _ = child.kill();
                        }
                        diagnostics::host_event(
                            "guest-cancel",
                            &format!(
                                "command={} pid={} process_group={:?} signal=KILL",
                                command,
                                child.id(),
                                process_group,
                            ),
                        );
                        terminate_deadline = None;
                    }
                    let running = started.elapsed();
                    if terminating {
                        // Until it is killed, or has gone after that.
                        let left = terminate_deadline
                            .map(|deadline| deadline.saturating_duration_since(Instant::now()));
                        wait_for_exit(exit_fd.as_ref(), running, None, left);
                    } else {
                        let left = spec.time_limit.map(|limit| limit.saturating_sub(ran()));
                        wait_for_exit(exit_fd.as_ref(), running, cancel.as_deref(), left);
                    }
                }
                Err(error) => {
                    log::error!("Failed to poll guest command {command}: {error}");
                    reader_stop.raise();
                    let _ = child.kill();
                    break child
                        .wait()
                        .unwrap_or_else(|_| std::process::ExitStatus::from_raw(126 << 8));
                }
            }
        };
        // Let the readers reach EOF so a command's last lines (apt's error,
        // the "network" cause setup classifies) are not dropped; a daemon
        // that inherited the pipes only gets a short grace.
        let drain_deadline = Instant::now() + Duration::from_millis(250);
        while !(stdout_thread.is_finished() && stderr_thread.is_finished())
            && Instant::now() < drain_deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        reader_stop.raise();
        let stdout = stdout_thread.join().unwrap_or_default();
        let stderr = stderr_thread.join().unwrap_or_default();

        Output {
            status,
            stdout,
            stderr,
        }
    }
}
