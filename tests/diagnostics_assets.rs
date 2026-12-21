const KWIN_WRAPPER: &str = include_str!("../assets/localdesktop-kwin-wrapper-v2.sh");
const PLASMA_LAUNCHER: &str = include_str!("../assets/localdesktop-startplasma.sh");
const RECOVERY: &str = include_str!("../assets/localdesktop-recovery.sh");
const RETRY: &str = include_str!("../assets/localdesktop-retry-plasma.sh");
const KONSOLE_PROFILE: &str = include_str!("../assets/konsole/LocalDesktop.profile");
const GUEST_RUNTIME: &str = include_str!("../src/android/runtime/guest.rs");
const CRASH_HANDLER: &str = include_str!("../assets/localdesktop-crash-handler.c");
const PLASMASHELL_SUPERVISOR: &str =
    include_str!("../assets/localdesktop-plasmashell-supervisor.sh");
const SETUP: &str = include_str!("../src/android/guest/setup.rs");
const DIAGNOSTICS: &str = include_str!("../src/android/diagnostics.rs");
const DIAGNOSTICS_DOC: &str = include_str!("../docs/diagnostics-integration.md");
const GIT_ATTRIBUTES: &str = include_str!("../.gitattributes");
const RECOVERY_SCREEN: &str = include_str!("../src/android/kotlin/app/polarbear/RecoveryScreen.kt");
const RECOVERY_BRIDGE: &str = include_str!("../src/android/utils/recovery_screen.rs");
const COMPOSE_OVERLAY: &str = include_str!("../src/android/kotlin/app/polarbear/ComposeOverlay.kt");
const COMPOSE_BRIDGE: &str = include_str!("../src/android/utils/compose_overlay.rs");
const SETUP_SCREEN: &str =
    include_str!("../src/android/kotlin/app/polarbear/setup/PortalSetupScreen.kt");
const SETUP_STATUS_PANEL: &str =
    include_str!("../src/android/kotlin/app/polarbear/setup/components/InstallStatusPanel.kt");
const ANDROID_MAIN: &str = include_str!("../src/android/main.rs");
const DRMSHIM_SOURCE: &str = include_str!("../assets/guest-arm64/drmshim.c");
const DRMSHIM_BINARY: &[u8] = include_bytes!("../assets/guest-arm64/drmshim.so");
const AUDIO_SUPERVISOR: &str = include_str!("../src/android/backend/pipewire_standalone_aaudio.rs");
const AUDIO_PLAYER: &str = include_str!("../src/android/backend/aaudio_player.rs");
const LOGIN_HELPER: &str = include_str!("../assets/localdesktop-prepare-login.py");
const ROOTFS_BUILDER: &str = include_str!("../scripts/build_debian_rootfs.py");
const PLASMA_SETUP: &str = include_str!("../assets/portal-setup-plasma.sh");
const CAELESTIA_SETUP: &str = include_str!("../assets/portal-setup-caelestia.sh");
const NOCTALIA_SETUP: &str = include_str!("../assets/portal-setup-noctalia.sh");
const NEXTKDE_SETUP: &str = include_str!("../assets/portal-setup-nextkde.sh");
const ARCH_SHELL_SELECTOR: &str =
    include_str!("../src/android/kotlin/app/polarbear/setup/components/ArchShellSelector.kt");
const RETURN_WORKSPACE_SETTINGS_PANEL: &str =
    include_str!("../src/android/kotlin/app/polarbear/setup/ReturnWorkspaceSettingsPanel.kt");

#[test]
fn graphical_login_is_nonroot_and_keeps_privileged_install_plan_separate() {
    assert!(LOGIN_HELPER.contains("UID = GID = 1000"));
    assert!(LOGIN_HELPER.contains("HOME = Path(\"/home\") / USER"));
    assert!(LOGIN_HELPER.contains("RUNTIME = Path(\"/run/user/1000\")"));
    assert!(LOGIN_HELPER.contains("SESSION = Path(\"/var/lib/localdesktop/session\")"));
    assert!(LOGIN_HELPER.contains("if destination.exists() or destination.is_symlink():"));
    assert!(LOGIN_HELPER.contains("merge(child, destination / child.name"));
    assert!(LOGIN_HELPER.contains("write_marker(*result)"));
    assert!(PLASMA_LAUNCHER.contains("XDG_RUNTIME_DIR=/run/user/1000"));
    assert!(PLASMA_LAUNCHER.contains("WAYLAND_DISPLAY=/tmp/wayland-0"));
    assert!(PLASMA_LAUNCHER.contains("state_dir=/var/lib/localdesktop/session"));
    assert!(KWIN_WRAPPER.contains("state_dir=/var/lib/localdesktop/session"));
    assert!(!PLASMA_LAUNCHER.contains("state_dir=/var/lib/localdesktop\n"));
    assert!(ROOTFS_BUILDER.contains("desktop:x:1000:1000"));
    assert!(SETUP.contains(".with_user(&active_user)"));
}

#[test]
fn audio_supervisor_recovers_dead_or_disconnected_backend_without_changing_guest_sockets() {
    // A dead sink is restarted by the supervisor; a disconnected Android
    // stream (route change) is reopened by the player itself.
    assert!(AUDIO_SUPERVISOR.contains("; restarting the AAudio sink"));
    assert!(AUDIO_PLAYER.contains(
        "if DISCONNECTED.swap(false, Ordering::AcqRel) {\n            player.reopen()?;"
    ));
    // The stream belongs to the app's process, not the sink's, so Android
    // lists Portal as what is playing.
    assert!(AUDIO_SUPERVISOR.contains("aaudio_player::serve("));
    assert!(AUDIO_SUPERVISOR.contains("SocketCleanupOnError"));
    assert!(AUDIO_SUPERVISOR.contains("schedule_start(android_app)"));
    assert!(AUDIO_SUPERVISOR.contains("AAUDIO_OPERATION.lock()"));
    assert!(AUDIO_SUPERVISOR.contains(".join(\"tmp\")"));
    assert!(PLASMA_LAUNCHER.contains("PULSE_SERVER=unix:/tmp/pulse/native"));
    assert!(PLASMA_LAUNCHER.contains("audio_connects"));
    assert!(AUDIO_SUPERVISOR.contains("!pulse_bin.exists()"));
}

#[test]
fn kwin_wrapper_does_not_make_gdb_a_release_requirement() {
    assert!(KWIN_WRAPPER.contains("LOCALDESKTOP_GDB_BACKTRACE:-0"));
    assert!(KWIN_WRAPPER.contains("run_normally=1"));
    assert!(KWIN_WRAPPER.contains("ptrace"));
    assert!(KWIN_WRAPPER.contains("status=139"));
    assert!(KWIN_WRAPPER.contains("crash-summary"));
    assert!(KWIN_WRAPPER.contains("Do not remove it here"));
    assert!(KWIN_WRAPPER.contains("libSegFault"));
    assert!(KWIN_WRAPPER.contains("localdesktop-crash-handler.so"));
    assert!(KWIN_WRAPPER.contains("LOCALDESKTOP_CRASH_LOG"));
    assert!(KWIN_WRAPPER.contains("during startup program exited"));
    assert!(KWIN_WRAPPER.contains("tee -a \"$log_file\""));
    // Waiting on the tee pipeline would wait for every child KWin left behind.
    assert!(KWIN_WRAPPER.contains("> >(tee -a \"$log_file\") 2>&1"));
    assert!(!KWIN_WRAPPER.contains("PIPESTATUS"));
}

#[test]
fn crash_handler_captures_registers_before_unwinding() {
    assert!(CRASH_HANDLER.contains("sigaction"));
    assert!(CRASH_HANDLER.contains("uc_mcontext"));
    assert!(CRASH_HANDLER.contains("fault_address"));
    assert!(CRASH_HANDLER.contains("write_pointer(fd, \"pc\""));
    assert!(CRASH_HANDLER.contains("write_maps(fd)"));
    assert!(CRASH_HANDLER.contains("backtrace_symbols_fd"));
    assert!(CRASH_HANDLER.contains("LOCALDESKTOP_ATTEMPT_ID"));
    assert!(CRASH_HANDLER.contains("localdesktop-crash-handler-start"));
    assert!(CRASH_HANDLER.contains("readlink(\"/proc/self/exe\""));
    assert!(CRASH_HANDLER.contains("sigprocmask(SIG_UNBLOCK"));
    assert!(CRASH_HANDLER.contains("pid="));
}

#[test]
fn crash_handler_reports_before_the_programs_own_handler() {
    // KCrash installs its handler after the preload: it is chained, not lost.
    assert!(CRASH_HANDLER.contains("int sigaction(int signal_number"));
    assert!(CRASH_HANDLER.contains("dlsym(RTLD_NEXT, \"sigaction\")"));
    assert!(CRASH_HANDLER.contains("chained[index] = *action;"));
    assert!(CRASH_HANDLER.contains("*old_action = previous;"));
    assert!(CRASH_HANDLER.contains("LOCALDESKTOP_CRASH_EXE"));
    // Programs KWin starts inherit the preload but keep their own handlers.
    assert_eq!(
        KWIN_WRAPPER
            .matches("LOCALDESKTOP_CRASH_EXE=/usr/bin/kwin_wayland")
            .count(),
        2
    );
}

#[test]
fn plasmashell_supervisor_captures_crashes_and_adopts_kcrash_restarts() {
    assert!(PLASMASHELL_SUPERVISOR.contains("/usr/local/lib/localdesktop-crash-handler.so"));
    assert!(PLASMASHELL_SUPERVISOR
        .contains("LOCALDESKTOP_CRASH_LOG=\"$trace\" LOCALDESKTOP_CRASH_EXE=\"$shell_bin\""));
    assert!(PLASMASHELL_SUPERVISOR.contains("shell_bin=/usr/bin/plasmashell"));
    assert!(PLASMASHELL_SUPERVISOR.contains("shell_proc=plasmashell"));
    assert!(PLASMASHELL_SUPERVISOR.contains("plasmashell-backtrace.log"));
    // A KCrash restart runs outside the loop: watch it, never start a rival
    // that exits 0 and ends supervision.
    assert!(PLASMASHELL_SUPERVISOR.contains("pgrep -o -x \"$shell_proc\""));
    assert!(PLASMASHELL_SUPERVISOR
        .contains("if [ \"$status\" -eq 0 ] && [ -z \"$(running_shell)\" ]; then"));
}

#[test]
fn crash_handler_intercepts_fstat_and_fstat64_for_proot_sockets() {
    assert!(CRASH_HANDLER.contains("int fstat(int fd, struct stat *buf)"));
    assert!(CRASH_HANDLER.contains("int fstat64(int fd, struct stat64 *buf)"));
    assert!(CRASH_HANDLER.contains("dlsym(RTLD_NEXT, \"fstat\")"));
    assert!(CRASH_HANDLER.contains("dlsym(RTLD_NEXT, \"fstat64\")"));
    assert!(CRASH_HANDLER.contains("AT_EMPTY_PATH"));
    assert!(CRASH_HANDLER.contains("ret < 0 && errno == ENOENT"));
}

#[test]
fn plasma_launcher_waits_for_host_presented_marker() {
    assert!(PLASMA_LAUNCHER.contains("plasma-ready"));
    assert!(PLASMA_LAUNCHER.contains("launcher=/usr/bin/startplasma-wayland"));
    assert!(PLASMA_LAUNCHER.contains("launcher=/usr/local/lib/portal/portal-omarchy-session"));
    assert!(
        PLASMA_LAUNCHER.contains("dbus-run-session -- /usr/local/bin/portal-logout \"$launcher\"")
    );
    assert!(PLASMA_LAUNCHER.contains("KDE_USE_SYSTEMD=0"));
    assert!(!PLASMA_LAUNCHER.contains("systemdBoot false"));
    assert!(!PLASMA_LAUNCHER.contains("loginMode emptySession"));
    assert!(!PLASMA_LAUNCHER.contains("pgrep plasmashell"));
    assert!(
        PLASMA_LAUNCHER.contains("rm -f \"$ready_marker\" \"$failure_marker\" \"$crash_marker\"")
    );
    assert!(PLASMA_LAUNCHER.contains("attempt=$attempt_id"));
    assert!(PLASMA_LAUNCHER.contains("WAYLAND_DEBUG=${WAYLAND_DEBUG:-0}"));
    assert!(PLASMA_LAUNCHER.contains("stage=backend compositor=kwin_wayland"));
    assert!(PLASMA_LAUNCHER.contains("package in kwin-wayland plasma-workspace"));
    assert!(PLASMA_LAUNCHER.contains("signal_tree \"$session_pid\" KILL"));
    assert!(PLASMA_LAUNCHER
        .contains("LOCALDESKTOP_GDB_BACKTRACE=${LOCALDESKTOP_GDB_BACKTRACE:-@GDB_BACKTRACE@}"));
}

#[test]
fn plasma_launcher_leaves_konsole_profile_selection_to_provisioning() {
    assert!(!PLASMA_LAUNCHER.contains("Profile 1.profile"));
    assert!(!PLASMA_LAUNCHER.contains("DefaultProfile"));
}

#[test]
fn guest_processes_start_with_debian_shell_defaults() {
    assert!(GUEST_RUNTIME.contains("tawcroot::with_working_dir(&command, &working_dir)"));
    assert!(GUEST_RUNTIME.contains("let working_dir"));
    assert!(GUEST_RUNTIME.contains("SHELL=/bin/bash"));
    assert!(GUEST_RUNTIME.contains(
        "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/games:/usr/games"
    ));
    assert!(!GUEST_RUNTIME.contains("/system/bin:/system/xbin"));
}

#[test]
fn preinstall_support_probe_keeps_diagnostics_out_of_runtime_b() {
    let support_check = GUEST_RUNTIME
        .split("pub fn is_supported")
        .nth(1)
        .and_then(|source| source.split("fn ensure_support_probe_rootfs").next())
        .expect("support check must remain present");
    assert!(support_check.contains("diagnostics::host_event("));
    assert!(!support_check.contains("diagnostics::guest_event("));
}

#[test]
fn electron_helper_remains_available_without_automatic_desktop_rewrites() {
    assert!(SETUP.contains("resources/app.asar"));
    // Chromium's sandbox stays on wherever the engine emulates its namespaces.
    assert!(SETUP.contains("[ -L /proc/self/ns/user ] || no_sandbox=1"));
    assert!(SETUP.contains(".replace(\" --no-sandbox\", \"\")"));
    assert!(!SETUP.contains("--no-stdio-init"));
    assert!(!SETUP.contains("--ozone-platform=wayland"));
    assert!(SETUP.contains("retire_electron_launch_options"));
    assert!(!PLASMA_LAUNCHER.contains("localdesktop-no-sandbox-entries"));
    let package_setup = SETUP
        .split("fn sync_debian_package_management(")
        .nth(1)
        .and_then(|source| source.split("fn ").next())
        .expect("Debian package setup must exist");
    assert!(!package_setup.contains("99portal-desktop-integration"));
    assert!(SETUP.contains("$dst.portal-tmp.$$"));
}

#[test]
fn kwin_wrapper_disables_guest_screenlocker() {
    assert!(KWIN_WRAPPER.contains("/usr/bin/kwin_wayland --no-lockscreen"));
}

#[test]
fn first_setup_seeds_guest_screenlocker_defaults_without_rewriting_them_at_launch() {
    assert!(!PLASMA_LAUNCHER.contains("kwriteconfig6"));
    assert!(!PLASMA_LAUNCHER.contains("Desktop/"));
    assert!(!PLASMA_LAUNCHER.contains("plasma-systemmonitor"));
    assert!(!PLASMA_LAUNCHER.contains("action/lock_screen"));
    assert!(!PLASMA_LAUNCHER.contains("Autolock false"));
    assert!(SETUP.contains("action/lock_screen"));
    assert!(SETUP.contains("kscreenlockerrc"));
}

#[test]
fn plasma_launcher_and_setup_do_not_force_scale_1() {
    assert!(!PLASMA_LAUNCHER.contains("\"scale\": 1"));
    assert!(!PLASMA_LAUNCHER.contains("QT_SCALE_FACTOR"));
}

#[test]
fn recovery_is_graphical_and_never_autostarts_a_terminal() {
    assert!(RECOVERY.contains("kdialog"));
    assert!(!RECOVERY.contains("konsole"));
    assert!(!RECOVERY.contains("pkill"));
    assert!(RETRY.contains("labwc.pid"));
    assert!(!RETRY.contains("pkill"));
    assert!(RECOVERY.contains("while true; do"));
    assert!(RECOVERY.contains("output_mode"));
    assert!(RECOVERY.contains("output_scale"));
    assert!(RECOVERY.contains("QT_SCALE_FACTOR"));
    assert!(RECOVERY.contains("<mode>${output_mode}</mode>"));
    assert!(RECOVERY.contains("<scale>${output_scale}</scale>"));
}

#[test]
fn setup_installs_versioned_classic_startup_assets_and_profile() {
    assert!(SETUP.contains("startplasma-localdesktop"));
    assert!(SETUP.contains("kwin_wayland"));
    assert!(SETUP.contains("start-localdesktop-recovery"));
    assert!(SETUP.contains("localdesktop-retry-plasma"));
    assert!(SETUP.contains("setup_with_completion"));
    assert!(SETUP.contains("systemdBoot"));
    assert!(SETUP.contains("@GDB_BACKTRACE@"));
    assert!(SETUP.contains("CRASH_HANDLER_BINARY"));
    assert!(!SETUP.contains("command -v gcc"));
    assert!(SETUP.contains("localdesktop-crash-handler.c"));
    assert!(SETUP.contains("localdesktop-crash-handler.so"));
    assert!(SETUP.contains("handler.with_extension(\"so.tmp\")"));
    assert!(SETUP.contains("fs::rename(&temporary, &handler)"));
    assert!(SETUP.contains("join(\"konsolerc\")"));
    assert!(SETUP.contains(".local/share/konsole"));
    assert!(SETUP.contains("migrate_konsole_profile"));
    assert!(SETUP.contains("konsole-profile-v2"));
    assert!(KONSOLE_PROFILE.contains("Command=/bin/bash"));
    assert!(KONSOLE_PROFILE.contains("Directory=@HOME@"));
    assert!(SETUP.contains("fn normalize_guest_text"));
    assert!(SETUP.contains("replace(\"\\r\\n\", \"\\n\")"));
    assert!(SETUP.contains("replace('\\r', \"\\n\")"));
    assert!(GIT_ATTRIBUTES.contains("*.sh text eol=lf"));
}

#[test]
fn diagnostics_export_keeps_rotated_logs_and_guest_absence_metadata() {
    assert!(DIAGNOSTICS.contains("guest_state_status"));
    assert!(DIAGNOSTICS.contains("guest_state={guest_state_status}"));
    assert!(DIAGNOSTICS.contains("rotated_log_path"));
    assert!(DIAGNOSTICS.contains("host/host.log.1"));
    assert!(DIAGNOSTICS.contains("host/guest.log.1"));
    assert!(DIAGNOSTICS.contains("mark_plasma_frame_presented_for_generation"));
}

#[test]
fn diagnostics_export_uses_scoped_content_grants_and_cleans_up_failures() {
    let share_file = DIAGNOSTICS
        .split_once("fn share_file")
        .map(|(_, body)| body)
        .expect("share_file implementation is present");
    assert!(share_file.contains("Build$VERSION"));
    assert!(share_file.contains("MediaStore$Downloads"));
    assert!(share_file.contains("copy_archive_to_content_uri"));
    assert!(share_file.contains("is_pending"));
    assert!(share_file.contains("setClipData"));
    assert!(share_file.contains("FLAG_GRANT_READ_URI_PERMISSION"));
    assert!(share_file.contains("delete_content_uri"));
    assert!(!DIAGNOSTICS.contains("StrictMode"));
    assert!(!DIAGNOSTICS.contains("file://"));
    assert!(!DIAGNOSTICS_DOC.contains("Sentry"));
    assert!(DIAGNOSTICS_DOC.contains("MediaStore"));
    assert!(DIAGNOSTICS_DOC.contains("API 29"));
}

#[test]
fn recovery_screen_offers_one_tap_export() {
    assert!(RECOVERY_SCREEN.contains("Export diagnostics"));
    assert!(RECOVERY_SCREEN.contains("nativeExportDiagnostics()"));
    assert!(RECOVERY_BRIDGE.contains("Java_app_polarbear_RecoveryScreen_nativeExportDiagnostics"));
    assert!(RECOVERY_BRIDGE.contains("diagnostics::export_and_share_in_background("));
    let background = DIAGNOSTICS
        .split_once("pub fn export_and_share_in_background(")
        .map(|(_, body)| body)
        .expect("one shared background export");
    assert!(background.contains("export_and_share(&android_app)"));
    assert!(background.contains("EXPORT_RUNNING.swap(true"));
}

#[test]
fn paused_setup_offers_the_same_export() {
    // A first install that stops before Plasma ever ran has no recovery
    // screen, so the paused setup card exports the same archive.
    assert!(SETUP_STATUS_PANEL.contains("Export diagnostics →"));
    assert!(SETUP_SCREEN.contains("ComposeOverlay::exportDiagnostics"));
    assert!(COMPOSE_OVERLAY.contains("nativeExportDiagnostics()"));
    assert!(COMPOSE_OVERLAY.contains("fun onDiagnosticsExportResult("));
    assert!(COMPOSE_BRIDGE.contains("Java_app_polarbear_ComposeOverlay_nativeExportDiagnostics"));
    assert!(COMPOSE_BRIDGE.contains("diagnostics::export_and_share_in_background("));
    assert!(COMPOSE_BRIDGE.contains("\"onDiagnosticsExportResult\""));
    // The archive says what the device is and carries the 99% helper's log.
    assert!(DIAGNOSTICS.contains("\"device.txt\""));
    assert!(DIAGNOSTICS.contains("KGSL_PROP_DEVICE_INFO"));
    assert!(DIAGNOSTICS.contains("\"guest/initial-appearance.log\""));
}

#[test]
fn drmshim_reports_version_with_correct_drm_version_layout() {
    // struct drm_version is INTERLEAVED (len+pointer per field). A grouped
    // layout keeps the 64-byte size (ioctl number still matches) but
    // misplaces every field after name_len, so Mesa's version query fails
    // and KWin dies at "Failed to create gbm device" (proven on-device).
    // The checked-in C source may be materialized with CRLF by a Windows
    // checkout. Normalize only the test view; the source and staged binary
    // remain byte-for-byte behaviorally unchanged.
    let source = DRMSHIM_SOURCE.replace("\r\n", "\n");
    assert!(source.contains("size_t name_len;\n    char *name;"));
    assert!(source.contains("size_t date_len;\n    char *date;"));
    assert!(source.contains("size_t desc_len;\n    char *desc;"));
    assert!(source.contains("_Static_assert(sizeof(struct drm_version) == 64"));
    assert!(source.contains("KGSL-backed DRM node (portal-shimmed)"));
    // close() must stay uninterposed: a raw-SVC close replacement breaks
    // processes under PRoot (proven by bisect: EFAULT after successful
    // reads with close-only interposition).
    assert!(!source.contains("int close("));
    assert!(source.contains("close() is deliberately"));
    assert!(source.contains("register long r0 __asm__(\"x0\")"));
    // KGSL-backed render node: the fake fd is a real /dev/kgsl-3d0 open so
    // the kgsl winsys probe succeeds against real hardware; the reported
    // DRM version name steers Mesa away from the MSM winsys (whose GEM
    // ioctls need an unobtainable real render node). Dups of fake fds stay
    // fake (Mesa dups via fcntl64); non-DRM ioctls pass through to the real
    // device instead of failing.
    assert!(source.contains("/dev/kgsl-3d0"));
    assert!(source.contains("version_name[] = \"kgsl\""));
    assert!(source.contains("int fcntl64("));
    assert!(source.contains("int dup3("));
    assert!(source.contains("int openat64("));
    // The staged binary matches the source contract: AArch64 shared object
    // exporting exactly open/open64/openat/openat64/ioctl/dup/fcntl-family
    // (never close).
    assert_eq!(&DRMSHIM_BINARY[..4], b"\x7fELF");
    assert_eq!(
        u16::from_le_bytes([DRMSHIM_BINARY[18], DRMSHIM_BINARY[19]]),
        183
    );
    for symbol in [
        b"\x00open\x00".as_slice(),
        b"\x00open64\x00".as_slice(),
        b"\x00openat\x00".as_slice(),
        b"\x00openat64\x00".as_slice(),
        b"\x00ioctl\x00".as_slice(),
        b"\x00dup\x00".as_slice(),
        b"\x00dup3\x00".as_slice(),
        b"\x00fcntl\x00".as_slice(),
        b"\x00fcntl64\x00".as_slice(),
    ] {
        assert!(
            DRMSHIM_BINARY.windows(symbol.len()).any(|w| w == symbol),
            "staged drmshim.so must export {}",
            String::from_utf8_lossy(symbol)
        );
    }
    assert!(
        !DRMSHIM_BINARY.windows(7).any(|w| w == b"\x00close\x00"),
        "staged drmshim.so must not interpose close()"
    );
    assert!(SETUP.contains("DRMSHIM_BINARY"));
}

#[test]
fn android_logging_is_local_and_warn_in_release() {
    assert!(!ANDROID_MAIN.contains("sentry::init"));
    assert!(!ANDROID_MAIN.contains("SentryLogger"));
    assert!(ANDROID_MAIN.contains("android_logger::AndroidLogger::default()"));
    assert!(ANDROID_MAIN.contains("log::LevelFilter::Warn"));
    assert!(ANDROID_MAIN.contains("log::LevelFilter::Info"));
    assert!(ANDROID_MAIN.contains("cfg!(debug_assertions)"));
    assert!(!ANDROID_MAIN.contains("LevelFilter::Debug"));
    assert!(!ANDROID_MAIN.contains("LevelFilter::Trace"));
}

#[test]
fn logout_ends_the_session_and_is_not_a_kwin_crash() {
    // The watcher reaps a hung session. Only Plasma's shutdown hook
    // records approval, before KWin gets its quit request.
    assert!(PLASMA_LAUNCHER.contains("pgrep -o -x ksmserver"));
    assert!(PLASMA_LAUNCHER.contains("tail -s 2 --pid=\"$ksmserver_pid\" -f /dev/null"));
    assert!(SETUP.contains("etc/xdg/plasma-workspace/shutdown/portal-logout.sh"));
    assert!(SETUP.contains("assets/portal-logout-approved.sh"));
    // Only a successful direct Hyprland or terminal exit can write the
    // launcher's marker.
    let (before, after) = PLASMA_LAUNCHER.split_once("> \"$logout_marker\"").unwrap();
    assert!(before
        .lines()
        .rev()
        .nth(1)
        .unwrap()
        .contains(r#"if { [ "$XDG_CURRENT_DESKTOP" = Hyprland ] || [ "$XDG_CURRENT_DESKTOP" = PortalConsole ]; } && [ "$status" -eq 0 ]; then"#));
    assert!(!after.contains("> \"$logout_marker\""));
    let skip = KWIN_WRAPPER.find("plasma-logout").unwrap();
    assert!(skip < KWIN_WRAPPER.find("> \"$crash_file\"").unwrap());
}

#[test]
fn kwin_wrapper_fast_paths_version_and_help_queries() {
    let fast_path = KWIN_WRAPPER
        .find("exec /usr/bin/kwin_wayland \"$@\"")
        .expect("kwin wrapper must pass version/help flags directly to kwin_wayland");
    let tee_redirect = KWIN_WRAPPER
        .find("> >(tee -a \"$log_file\") 2>&1")
        .expect("kwin wrapper must retain tee log capture for normal sessions");
    assert!(
        fast_path < tee_redirect,
        "version/help fast-path must run before log redirection merges stderr"
    );
    assert!(KWIN_WRAPPER.contains("-v|--version|-h|--help|--help-all"));
}

#[test]
fn alternate_arch_shells_are_supervised_and_configured_cleanly() {
    // Supervisor checks stderr (not exit status) before wrapping with nice -n -5.
    assert!(PLASMASHELL_SUPERVISOR.contains("can_nice()"));
    assert!(PLASMASHELL_SUPERVISOR.contains("[ -z \"$(nice -n -5 true 2>&1)\" ]"));
    assert!(!PLASMASHELL_SUPERVISOR.contains("nice -n -5 true 2>/dev/null"));

    // All three alternate Arch shells are supported in the supervisor.
    assert!(PLASMASHELL_SUPERVISOR.contains("shell_kind=caelestia"));
    assert!(PLASMASHELL_SUPERVISOR.contains("shell_kind=noctalia"));
    assert!(PLASMASHELL_SUPERVISOR.contains("shell_kind=nextkde"));
    assert!(PLASMASHELL_SUPERVISOR.contains("kos-platform.sock"));
    assert!(PLASMASHELL_SUPERVISOR.contains("noctalia-shell.log"));
    assert!(PLASMASHELL_SUPERVISOR.contains("kos-shell.log"));

    // Noctalia provisions file-backed storage encryption + seeded wallpapers
    // and cleanly resets NextKde settings if switching shells.
    assert!(NOCTALIA_SETUP.contains("key_source = \"file\""));
    assert!(NOCTALIA_SETUP.contains("storage.key"));
    assert!(NOCTALIA_SETUP.contains("Pictures/Wallpapers"));
    assert!(NOCTALIA_SETUP.contains("glassEnabled false"));
    assert!(NOCTALIA_SETUP.contains("org.kos.desktop"));
    assert!(NOCTALIA_SETUP.contains("org.kde.kdecoration2"));

    // Caelestia also resets NextKde glass/decoration/ShellPackage cleanly.
    assert!(CAELESTIA_SETUP.contains("glassEnabled false"));
    assert!(CAELESTIA_SETUP.contains("org.kos.desktop"));
    assert!(CAELESTIA_SETUP.contains("org.kde.kdecoration2"));

    // NextKde builds without spatial depth or systemd, masks fcitx5 autostart,
    // ensures pkgconf + non-interactive kosctl, and enables Liquid Glass while
    // disabling conflicting KWin blur.
    assert!(NEXTKDE_SETUP.contains("KOS_BUILD_SPATIAL=OFF"));
    assert!(NEXTKDE_SETUP.contains("KOS_SKIP_SYSTEMD=1"));
    assert!(NEXTKDE_SETUP.contains("pkgconf"));
    assert!(NEXTKDE_SETUP.contains("yes \"\" | ./tools/kosctl install"));
    assert!(NEXTKDE_SETUP.contains("org.fcitx.Fcitx5.desktop"));
    assert!(NEXTKDE_SETUP.contains("Hidden=true"));
    assert!(NEXTKDE_SETUP.contains("blurEnabled false"));
    assert!(NEXTKDE_SETUP.contains("glassEnabled true"));
    assert!(NEXTKDE_SETUP.contains("ShellPackage org.kos.desktop"));
    // Upstream NextKde, unpatched and unpinned: install from main and leave a
    // clean checkout so its own updater keeps it current with the same build
    // settings, exported for the session.
    assert!(NEXTKDE_SETUP.contains("origin refs/heads/main"));
    assert!(!NEXTKDE_SETUP.contains("KOS_REV="));
    assert!(!NEXTKDE_SETUP.contains("patch_glass"));
    assert!(PLASMASHELL_SUPERVISOR.contains("export KOS_SKIP_SYSTEMD=1 KOS_BUILD_SPATIAL=OFF"));

    // The setup and shell switcher share a bounded set of offline tablet captures.
    let stages = include_str!("../src/android/kotlin/app/polarbear/setup/SetupStages.kt");
    assert!(stages.contains("OmarchyRequirements(palette)"));
    assert!(stages.contains("External keyboard required"));
    assert!(stages.contains("openAccessibilitySettings(context)"));
    let preview =
        include_str!("../src/android/kotlin/app/polarbear/setup/components/DesktopPreview.kt");
    assert!(ARCH_SHELL_SELECTOR.contains("DesktopScreenshot(selected.id, selected.displayTitle"));
    assert!(preview.contains("Enlarge preview"));
    assert!(!preview.contains("MediaPlayer"));
    assert!(!ARCH_SHELL_SELECTOR.contains("MediaPlayer"));
    let captures =
        include_str!("../src/android/kotlin/app/polarbear/setup/components/DesktopScreenshots.kt");
    assert!(captures.contains("shell-showcase/$id.webp"));
    assert!(stages.contains("interfaceSize.debianPreviewId(previewDark)"));
    assert!(stages.contains(r#"isOmarchy -> "omarchy""#));
    let models = include_str!("../src/android/kotlin/app/polarbear/setup/SetupModels.kt");
    let shell_ids = models
        .split_once("enum class ArchDesktopShell(")
        .unwrap()
        .1
        .split_once("companion object")
        .unwrap()
        .0
        .lines()
        .filter_map(|line| line.trim().strip_prefix("id = \"")?.split_once('"'))
        .map(|(id, _)| id);
    let mut expected: std::collections::BTreeSet<_> =
        shell_ids.map(|id| format!("{id}.webp")).collect();
    assert!(expected.contains("console.webp"));
    expected.insert("omarchy.webp".into());
    expected.insert("debian.webp".into());
    expected.insert("debian-light.webp".into());
    for theme in ["light", "dark"] {
        for size in ["compact", "large"] {
            expected.insert(format!("debian-{theme}-{size}.webp"));
        }
    }
    let mut total = 0;
    for entry in std::fs::read_dir("assets/shell-showcase").unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(expected.remove(name), "Unexpected shell preview {name}");
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            bytes.len() >= 30 && &bytes[..4] == b"RIFF",
            "Invalid preview {name}"
        );
        assert_eq!(
            &bytes[8..16],
            b"WEBPVP8 ",
            "Expected a still WebP for {name}"
        );
        assert_eq!(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff, 1272);
        assert_eq!(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff, 900);
        total += bytes.len();
    }
    assert!(expected.is_empty(), "Missing shell previews {expected:?}");
    assert!(total < 1_048_576);
    assert!(ARCH_SHELL_SELECTOR.contains("RepoLinkPill"));
    assert!(models.contains("https://kde.org/plasma-desktop/"));
    assert!(models.contains("https://github.com/caelestia-kde/caelestia"));
    assert!(models.contains("https://github.com/noctalia-dev/noctalia"));
    assert!(models.contains("https://github.com/NextKde/NextKde"));

    // Plasma reset script cleanly restores stock KDE Plasma 6 settings.
    assert!(PLASMA_SETUP.contains("glassEnabled false"));
    assert!(PLASMA_SETUP.contains("org.kos.desktop"));
    assert!(PLASMA_SETUP.contains("org.kde.kdecoration2"));
    assert!(PLASMA_SETUP.contains("printf 'plasma\\n'"));

    // Unified Veil Workspace Settings card exposes user rename, AUR setup, shell switching, and featured apps.
    assert!(RETURN_WORKSPACE_SETTINGS_PANEL.contains("WorkspaceSettingsCircle"));
    assert!(RETURN_WORKSPACE_SETTINGS_PANEL.contains("ArchShellSelector"));
    assert!(RETURN_WORKSPACE_SETTINGS_PANEL.contains("ComposeOverlay.switchArchShell"));
    assert!(RETURN_WORKSPACE_SETTINGS_PANEL.contains("ComposeOverlay.renameDesktopUser"));
    assert!(RETURN_WORKSPACE_SETTINGS_PANEL.contains("ComposeOverlay.setupArchAur"));
    assert!(RETURN_WORKSPACE_SETTINGS_PANEL.contains("AppsCatalogBody"));
    assert!(COMPOSE_OVERLAY.contains("nativeArchShellState()"));
    assert!(COMPOSE_OVERLAY.contains("nativeSwitchArchShell("));
    assert!(COMPOSE_OVERLAY.contains("nativeWorkspaceSettingsState()"));
    assert!(COMPOSE_OVERLAY.contains("nativeRenameDesktopUser("));
    assert!(COMPOSE_OVERLAY.contains("nativeSetupArchAur()"));
    assert!(COMPOSE_OVERLAY.contains("fun updateArchShellState("));
    assert!(COMPOSE_OVERLAY.contains("fun updateWorkspaceSettingsState("));
    assert!(COMPOSE_BRIDGE.contains("\"updateArchShellState\""));
    assert!(COMPOSE_BRIDGE.contains("\"updateWorkspaceSettingsState\""));
}
