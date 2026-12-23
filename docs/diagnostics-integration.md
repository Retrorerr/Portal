# Diagnostics and startup contract

The Android host and the guest must treat desktop readiness as a protocol,
not as a process-name heuristic.

## Required wiring

1. Expose `android::diagnostics` from `src/lib.rs` and call
   `diagnostics::initialize()` immediately after `ApplicationContext::build`.
   Wrap the Android logger in `diagnostics::HostLogTee` so
   `diagnostics/host.log` persists even when logcat is unavailable.
2. Route every `ArchProcess` stdout/stderr line through
   `diagnostics::guest_process_line`. The guest mirror is
   `/var/lib/localdesktop/guest.log` and is included in the ZIP.
3. Emit `diagnostics::setup_stage(index, name, "start|complete|failed")`
   around each setup stage. Setup errors must publish an explicit error message
   so the Compose installer shows it with its Retry action.
4. Use `assets/localdesktop-startplasma.sh` (with `@UI_SCALE@` substituted)
   for the classic `dbus-run-session -- startplasma-wayland` path. It waits
   only for `/var/lib/localdesktop/plasma-ready`, which the Android host writes
   after a KWin client has connected, a toplevel has committed a buffer, and
   the host successfully swaps/presents a frame. Do not use `pgrep plasmashell`
   as readiness.
5. Install `assets/localdesktop-kwin-wrapper-v2.sh` as
   `/usr/local/bin/kwin_wayland`. Keep `LOCALDESKTOP_GDB_BACKTRACE=0` for
   normal release startup; diagnostic builds may set it to `1`. Ptrace/gdb
   denial falls back to the real KWin exactly once and SIGSEGV/SIGABRT text is
   parsed independently of gdb's exit code.
   Diagnostic provisioning also installs `gdb`/`gcc` when requested and
   builds `assets/localdesktop-crash-handler.c` as an in-process preload. The
   handler records attempt/PID, fault registers, loader maps and a best-effort
   glibc backtrace even when nested gdb cannot attach; its absence is logged
   as a non-fatal capability limitation.
6. Use `assets/localdesktop-recovery.sh` and its generated labwc autostart.
   The UI is kdialog-only (retry or view captured logs); it never launches
   Konsole automatically. Install the supplied Konsole profile files for
   normal user launches.
7. The Compose recovery screen (`RecoveryScreen.kt`, `utils/recovery_screen.rs`)
   provides a retry, every other workspace, a new workspace and Export
   diagnostics, so a desktop that can't start never locks the user out of the
   others. Export calls `diagnostics::export_and_share` over JNI and shows the
   success or error message on the screen.
8. Prefer an in-process setup handoff: after the final stage, send an event
   through the event-loop proxy (`webview_handoff`). Construct the
   Wayland backend in the current activity. If an activity recreation fallback
   is unavoidable on a platform build, it must be event-triggered after this
   handoff and must not use a fixed sleep.

## Export contract

`diagnostics::export_and_share` supports Android 10 (API 29) and newer. It
inserts the archive into the public Downloads collection through
`ContentResolver`/`MediaStore`, copies the private archive into the pending
row, and publishes the row only after the copy completes. The Sharesheet intent
uses a read grant and `ClipData` so the selected receiver can open the scoped
URI. Any copy, publication, or Sharesheet failure deletes the inserted row
before returning an error. Older Android versions receive an explicit
unsupported-API error; the export path never exposes the app-private archive
as a direct file URI or changes the process-wide VM policy.

`src/core/startup_v2.rs` is the host-testable generation-safe readiness state
machine. A new KWin connection clears surface/buffer/frame evidence, and
out-of-order stale events are ignored. `tests/startup_readiness.rs` contains
the integration regression checks.
