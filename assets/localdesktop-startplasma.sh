#!/bin/bash
# Classic/non-systemd Plasma startup used inside the Android PRoot guest.
# `plasma-dbus-run-session-if-needed` is intentionally not used here: it may
# delegate to a per-user systemd instance, which cannot own a stable user bus
# in this environment.
set -o pipefail

export PIPEWIRE_RUNTIME_DIR=/tmp
export PULSE_SERVER=unix:/tmp/pulse/native
export XDG_RUNTIME_DIR=/run/user/1000
export WAYLAND_DISPLAY=/tmp/wayland-0
export XDG_SESSION_TYPE=wayland
export XDG_SESSION_DESKTOP=plasma
export XDG_SESSION_CLASS=user
export XDG_CURRENT_DESKTOP=KDE
export XDG_CONFIG_DIRS=/etc/xdg
# Flatpak's exports first, as its systemd environment generator does on a
# native session (there is no systemd here): the launcher and Discover's
# "Launch" find installed Flatpak apps only through XDG_DATA_DIRS.
export XDG_DATA_DIRS="${XDG_DATA_HOME:-${HOME:-/home/desktop}/.local/share}/flatpak/exports/share:/var/lib/flatpak/exports/share:/usr/local/share:/usr/share"
export XDG_MENU_PREFIX=plasma-
export DESKTOP_SESSION=plasma
export KDE_FULL_SESSION=true
export KDE_SESSION_VERSION=6
export KDE_USE_SYSTEMD=0
export PLASMA_USE_SYSTEMD=0
# GLib 2.86+ defaults to GNetworkMonitorSystemd, which reports offline when
# systemd-networkd is absent (causing Qt's libqglib QNetworkInformation backend
# and GLib apps to report Disconnected). GNetworkMonitorNetlink reads live
# kernel routes directly and reports Online=4 to both GLib and Qt 6.
export GIO_USE_NETWORK_MONITOR="${GIO_USE_NETWORK_MONITOR:-netlink}"
export QT_WAYLAND_SHELL_INTEGRATION=xdg-shell
# Shared policy for Qt/X11 editable-focus reporting and native Qt 6 Wayland
# input. Synced on every launch, so existing installs receive the fix too.
. /usr/local/lib/portal/input-method-env.sh
# No udev in the guest: SDL (Steam, Proton, games) then finds Portal's
# game pads by scanning and watching /dev/input.
export SDL_JOYSTICK_DISABLE_UDEV=1
# Flatpak runs bubblewrap through Portal's front-end, which fits its device
# binds to Android (see /usr/local/lib/portal/portal-flatpak-bwrap).
if [ -x /usr/local/lib/portal/portal-flatpak-bwrap ] && command -v python3 >/dev/null; then
    export FLATPAK_BWRAP=/usr/local/lib/portal/portal-flatpak-bwrap
fi
# Firefox 147+ keeps a new profile in ~/.config/mozilla but switches to
# ~/.mozilla once Debian's firefox-esr creates its profile directory there,
# which looks like every setting was lost. Keep every Firefox on ~/.mozilla.
export MOZ_LEGACY_HOME=1
export LOCALDESKTOP_DIAGNOSTICS=${LOCALDESKTOP_DIAGNOSTICS:-0}
if [ "$LOCALDESKTOP_DIAGNOSTICS" != 1 ]; then
    # quickshell.bare is what `qs list` and `qs ipc show` print, not a log.
    export QT_LOGGING_RULES="*.debug=false;*.info=false;quickshell.bare.info=true${QT_LOGGING_RULES:+;$QT_LOGGING_RULES}"
fi
export SHELL=/bin/bash
# Portal's audio daemons listen in /tmp. Clients that rebuild their
# environment (env -i, sudo -u, some launchers) look in XDG_RUNTIME_DIR.
mkdir -p "$XDG_RUNTIME_DIR/pulse" 2>/dev/null
ln -sfn /tmp/pulse/native "$XDG_RUNTIME_DIR/pulse/native" 2>/dev/null
for socket in pipewire-0 pipewire-0-manager; do
    ln -sfn "/tmp/$socket" "$XDG_RUNTIME_DIR/$socket" 2>/dev/null
done
# Debugger capture is opt-in.  Running every KWin instance under gdb changes
# startup timing and ptrace is commonly denied by Android's sandbox.
export LOCALDESKTOP_GDB_BACKTRACE=${LOCALDESKTOP_GDB_BACKTRACE:-0}
# Keep a protocol trace in the bounded guest session log when startup needs
# diagnosis. Set WAYLAND_DEBUG=1 explicitly when tracing protocols.
export WAYLAND_DEBUG=${WAYLAND_DEBUG:-0}

# Project Anland: the host exports ANLAND_SOCKET for GPU sessions. KWin then
# selects its Anland backend (see the kwin_wayland wrapper) and must NOT use
# Smithay's wayland-0: it serves its own clients on wayland-1, exactly like
# the nested QPainter KWin does today.
if [ -n "${ANLAND_SOCKET:-}" ]; then
    export WAYLAND_DISPLAY=wayland-1
    # KDE's platform theme opens and drops a whole GL context in every Qt
    # program, only to learn whether there is a GPU. This last directory
    # answers that; the user's own renderer choice still wins.
    export XDG_CONFIG_DIRS="$XDG_CONFIG_DIRS:/usr/local/share/portal/gpu-config"
    # Qt 5.15/6 select Wayland from XDG_SESSION_TYPE/WAYLAND_DISPLAY and
    # retain their compiled XCB fallback. Older/bundled Qt selects its own
    # supported backend: Qt 5.9 treats "wayland;xcb" as one plugin name.
    # Leave QT_QPA_PLATFORM alone so explicit application/user choices survive.
    export QT_LOGGING_RULES="kwin_core.debug=true;kwin_backend_anland.debug=true;kwin_scene_opengl.debug=true${QT_LOGGING_RULES:+;$QT_LOGGING_RULES}"
    # DRM render-node shim for the whole session, not just KWin. The app
    # sandbox denies /dev/dri, so libdrm clients (Chromium/Electron bundle
    # their own) otherwise find no render node and fall back to software
    # compositing. Portal binds a fake /dev/dri and sysfs entry into the guest
    # (see src/core/drm_nodes.rs); the shim answers the open and the DRM
    # version query on top of it. Quiet unless DRMSHIM_VERBOSE is set.
    if [ -r /usr/local/lib/portal/drmshim.so ]; then
        case ":${LD_PRELOAD:-}:" in
            *:/usr/local/lib/portal/drmshim.so:*) ;;
            *) export LD_PRELOAD="/usr/local/lib/portal/drmshim.so${LD_PRELOAD:+:$LD_PRELOAD}" ;;
        esac
    fi
fi
# Clean stack below main() for every process: the loader's leftovers broke
# Steam's steam-launch-wrapper (uninitialised path buffer) once three
# libraries were preloaded (assets/guest-arm64/portal-stackclean.c).
if [ -r /usr/local/lib/portal/portal-stackclean.so ]; then
    case ":${LD_PRELOAD:-}:" in
        *:/usr/local/lib/portal/portal-stackclean.so:*) ;;
        *) export LD_PRELOAD="/usr/local/lib/portal/portal-stackclean.so${LD_PRELOAD:+:$LD_PRELOAD}" ;;
    esac
fi
# Portal cameras for /dev/videoN apps: loads PipeWire's V4L2 emulation only
# when a process opens a camera (assets/guest-arm64/portal-v4l2-recipe.txt).
# First in line, ahead of drmshim, whose raw-syscall open does not chain.
if [ -r /usr/local/lib/portal/portal-v4l2.so ]; then
    case ":${LD_PRELOAD:-}:" in
        *:/usr/local/lib/portal/portal-v4l2.so:*) ;;
        *) export LD_PRELOAD="/usr/local/lib/portal/portal-v4l2.so${LD_PRELOAD:+:$LD_PRELOAD}" ;;
    esac
fi
# Qt Widgets animations at the display rate instead of Qt's fixed 60 Hz
# tick (assets/guest-arm64/qt-anim-rate.c); inert in non-Qt processes.
if [ -r /usr/local/lib/portal/qt-anim-rate.so ]; then
    case ":${LD_PRELOAD:-}:" in
        *:/usr/local/lib/portal/qt-anim-rate.so:*) ;;
        *) export LD_PRELOAD="${LD_PRELOAD:+$LD_PRELOAD:}/usr/local/lib/portal/qt-anim-rate.so" ;;
    esac
fi
# Plasma builds most applets' popups in the first 20 seconds, opened or not.
# Qt animations in a popup that was never shown don't end, so one of them (the
# display switcher's) woke plasmashell on every frame for the whole session.
# Building a popup when it is first opened costs that opening about 0.15 s.
export PLASMA_PRELOAD_POLICY="${PLASMA_PRELOAD_POLICY:-none}"
# Power menus and lockers without a booted systemd.
if [ -d /usr/local/lib/portal/kde-bin ]; then
    export PATH="/usr/local/lib/portal/kde-bin:$PATH"
fi
# And after whatever the user's or a shell's own scripts do to PATH: Plasma
# reads the user's directory last, by name.
if [ -r /usr/local/lib/portal/portal-session-path.sh ]; then
    plasma_env="${XDG_CONFIG_HOME:-${HOME:-/home/desktop}/.config}/plasma-workspace/env"
    mkdir -p "$plasma_env" \
        && ln -sfn /usr/local/lib/portal/portal-session-path.sh "$plasma_env/zzz-portal-path.sh" \
        || echo "Portal's commands may come after the system's in PATH" >&2
fi

state_dir=/var/lib/localdesktop/session
mkdir -p "$state_dir"
ready_marker="$state_dir/plasma-ready"
failure_marker="$state_dir/plasma-failed"
crash_marker="$state_dir/kwin-crash"
session_log="$state_dir/plasma.log"
logout_marker="$state_dir/plasma-logout"
attempt_id="${LOCALDESKTOP_ATTEMPT_ID:-$(date +%s)-$$}"
export LOCALDESKTOP_ATTEMPT_ID="$attempt_id"
rm -f "$ready_marker" "$failure_marker" "$crash_marker" "$logout_marker" \
    "$XDG_RUNTIME_DIR/portal-logout-requested" "$XDG_RUNTIME_DIR/portal-logout-declined" \
    "$XDG_RUNTIME_DIR/portal-logout-cancel"
# Start with fresh user unit state, as a new user manager would. A retry after
# a crash first ends the services the last attempt left running.
if [ -d "$XDG_RUNTIME_DIR/portal-systemd" ]; then
    timeout 10 /usr/local/lib/portal/portal-systemctl --portal-reset || rm -rf "$XDG_RUNTIME_DIR/portal-systemd"
fi

started=$(date +%s)
printf 'stage=launch timestamp=%s attempt=%s mode=classic-dbus-run-session\n' \
    "$started" "$attempt_id" > "$session_log"
printf 'stage=environment timestamp=%s wayland_debug=%s gdb_backtrace=%s\n' \
    "$(date +%s)" "$WAYLAND_DEBUG" "$LOCALDESKTOP_GDB_BACKTRACE" >> "$session_log"
launcher=/usr/bin/startplasma-wayland
hyprland_kept=/usr/local/lib/portal/portal-hyprland-kept.sh
arch_shell_choice=''
if [ -r /var/lib/localdesktop/desktop-shell ]; then
    arch_shell_choice=$(tr -d ' \t\r\n' < /var/lib/localdesktop/desktop-shell 2>/dev/null || true)
fi
# Run a Hyprland session's own checks. What they print goes to the log, and
# into the failure marker when there is no other desktop to start: Portal shows
# that marker, and without it only says that the guest stopped.
session_check() {
    local output status
    output=$("$1" --check 2>&1)
    status=$?
    [ -z "$output" ] || printf '%s\n' "$output" >> "$session_log"
    session_check_detail=${output##*$'\n'}
    return "$status"
}
session_check_failed() {
    printf 'reason=%s detail=%s renderer=%s attempt=%s timestamp=%s\n' \
        "$1" "${session_check_detail:-none}" "${ANLAND_SOCKET:+anland}" "$attempt_id" "$(date +%s)" > "$failure_marker"
    printf 'stage=failed reason=%s\n' "$1" >> "$session_log"
    exit 1
}
# An Omarchy workspace is Omarchy's own root filesystem with no Plasma to fall
# back to: a failed check goes to recovery, which shows the reason.
if grep -qsE '^ID="?omarchy"?$' /etc/os-release /usr/lib/os-release; then
    launcher=/usr/local/lib/portal/portal-omarchy-session
    unset WAYLAND_DISPLAY XDG_MENU_PREFIX KDE_FULL_SESSION KDE_SESSION_VERSION KDE_USE_SYSTEMD PLASMA_USE_SYSTEMD
    export XDG_SESSION_DESKTOP=Hyprland XDG_CURRENT_DESKTOP=Hyprland DESKTOP_SESSION=hyprland
    session_check "$launcher" || session_check_failed omarchy-check
    printf 'stage=backend compositor=Hyprland session=omarchy launcher=%s\n' "$launcher" >> "$session_log"
elif [ "$arch_shell_choice" = console ]; then
    launcher=/usr/local/lib/portal/portal-console
    unset XDG_MENU_PREFIX KDE_FULL_SESSION KDE_SESSION_VERSION KDE_USE_SYSTEMD PLASMA_USE_SYSTEMD
    export XDG_SESSION_DESKTOP=PortalConsole XDG_CURRENT_DESKTOP=PortalConsole DESKTOP_SESSION=console
    printf 'stage=backend session=arch-console launcher=%s\n' "$launcher" >> "$session_log"
elif [ "$arch_shell_choice" = gnome ] && session_check /usr/local/lib/portal/portal-gnome-session; then
    launcher=/usr/local/lib/portal/portal-gnome-session
    unset WAYLAND_DISPLAY XDG_MENU_PREFIX KDE_FULL_SESSION KDE_SESSION_VERSION KDE_USE_SYSTEMD PLASMA_USE_SYSTEMD
    export XDG_SESSION_DESKTOP=gnome XDG_CURRENT_DESKTOP=GNOME DESKTOP_SESSION=gnome
    printf 'stage=backend compositor=gnome-shell session=gnome launcher=%s\n' "$launcher" >> "$session_log"
elif [ -x /usr/local/lib/portal/portal-hyprland-session ] \
    && case "$arch_shell_choice" in vanilla|caelestia-hypr|dms|illogical-impulse|ambxst|noctalia-hypr) true ;; *) false ;; esac; then
    if session_check /usr/local/lib/portal/portal-hyprland-session; then
        launcher=/usr/local/lib/portal/portal-hyprland-session
        unset WAYLAND_DISPLAY XDG_MENU_PREFIX KDE_FULL_SESSION KDE_SESSION_VERSION KDE_USE_SYSTEMD PLASMA_USE_SYSTEMD
        export XDG_SESSION_DESKTOP=Hyprland XDG_CURRENT_DESKTOP=Hyprland DESKTOP_SESSION=hyprland
        printf 'stage=backend compositor=Hyprland session=arch-hyprland shell=%s launcher=%s\n' "$arch_shell_choice" "$launcher" >> "$session_log"
    else
        [ -x "$launcher" ] || session_check_failed hyprland-check
        printf 'stage=hyprland-fallback shell=%s reason=hyprland-check\n' "$arch_shell_choice" >> "$session_log"
        printf 'stage=backend compositor=kwin_wayland session=plasma-wayland launcher=%s\n' "$launcher" >> "$session_log"
    fi
else
    printf 'stage=backend compositor=kwin_wayland session=plasma-wayland launcher=%s\n' "$launcher" >> "$session_log"
fi

# Package versions make a crash archive actionable without dumping the full
# guest package database. Keep this allowlist limited to the components that
# own the startup path; one that isn't installed is left out.
# Asked in one go and beside the start, which must not wait for a log entry.
(
    if grep -qsE '^ID="?(arch|archarm|omarchy)"?$' /usr/lib/os-release /etc/os-release; then
        pacman -Q kwin plasma-workspace plasma-desktop qt6-base mesa xorg-xwayland hyprland aquamarine hyprutils omarchy omarchy-settings quickshell
    else
        dpkg-query -W -f '${Package} ${Version}\n' kwin-wayland plasma-workspace plasma-desktop qt6-wayland gnome-shell libmutter-16-0
    fi 2>/dev/null | while read -r package version; do
        printf 'package %s=%q\n' "$package" "${version:-unavailable}"
    done >> "$session_log"
) &

# Keep the diagnostic archive useful even if WAYLAND_DEBUG produces a very
# verbose session. Only the launch-relevant values are persisted.
for name in HOME USER LOGNAME WAYLAND_DISPLAY XDG_RUNTIME_DIR XDG_SESSION_TYPE XDG_SESSION_DESKTOP \
    XDG_CURRENT_DESKTOP DESKTOP_SESSION KDE_FULL_SESSION KDE_SESSION_VERSION \
    KDE_USE_SYSTEMD PLASMA_USE_SYSTEMD QT_IM_MODULE QT_IM_MODULES \
    WAYLAND_DEBUG LOCALDESKTOP_CLIPBOARD_HOST LOCALDESKTOP_CLIPBOARD_PORT \
    ANLAND_SOCKET ANLAND ANLAND_NO_DRM_DEVICE MESA_LOADER_DRIVER_OVERRIDE GALLIUM_DRIVER \
    FD_FORCE_KGSL FD_KGSL_ENABLE_DMABUF disable_explicit_sync_heuristic ANLAND_SKIP_IMPLICIT_SYNC_WAIT \
    ANLAND_DISABLE_AUDIO KWIN_WAYLAND_EMULATE_TABLET QT_XCB_TABLET_LEGACY_COORDINATES; do
    eval "value=\${$name-}"
    printf 'env %s=%q\n' "$name" "$value" >> "$session_log"
done

trim_log() {
    local path="$1"
    local max_bytes=8388608
    [ -f "$path" ] || return 0
    local size
    size=$(wc -c < "$path" 2>/dev/null || echo 0)
    if [ "$size" -gt "$max_bytes" ]; then
        # Keep the inode: running children retain append descriptors to it.
        # Renaming here would leave them writing an unlinked, unbounded file.
        if tail -c 4194304 "$path" > "$path.trim" 2>/dev/null; then
            : > "$path"
            cat "$path.trim" >> "$path"
            rm -f "$path.trim"
        fi
    fi
}

# The Hyprland shells append to their own logs across sessions.
for shell_log in "$state_dir"/*-shell.log; do trim_log "$shell_log"; done

signal_tree() {
    local pid="$1"
    local signal="$2"
    [ "$pid" -gt 1 ] 2>/dev/null || return 0
    for child in $(pgrep -P "$pid" 2>/dev/null || true); do
        signal_tree "$child" "$signal"
    done
    kill -"$signal" "$pid" 2>/dev/null || true
}

reap_session() {
    signal_tree "$session_pid" TERM
    for _ in $(seq 1 20); do
        kill -0 "$session_pid" 2>/dev/null || break
        sleep 0.1
    done
    # dbus-run-session can wait on a misbehaving child. Escalate only through
    # the same process tree, then reap the session leader without an unbounded
    # wait that would strand the setup WebView.
    if kill -0 "$session_pid" 2>/dev/null; then
        signal_tree "$session_pid" KILL
    fi
    wait "$session_pid" 2>/dev/null || true
}

# An updated Hyprland that closes at once: start the last one that worked.
# Before any failure marker is written, which Portal acts on immediately.
start_kept_hyprland() {
    [ "$XDG_CURRENT_DESKTOP" = Hyprland ] && "$hyprland_kept" --failed || return 0
    printf 'stage=retry-kept-hyprland timestamp=%s\n' "$(date +%s)" >> "$session_log"
    reap_session
    [ -z "${clipboard_bridge_pid:-}" ] || signal_tree "$clipboard_bridge_pid" TERM
    exec "$0" "$@"
}

start_clipboard_bridge() {
    [ -x /usr/local/bin/localdesktop-clipboard-sync ] || return 0
    if [ -z "${LOCALDESKTOP_CLIPBOARD_PORT:-}" ] || [ -z "${LOCALDESKTOP_CLIPBOARD_TOKEN:-}" ]; then
        printf 'stage=clipboard-bridge status=disabled reason=broker-environment-missing\n' >> "$session_log"
        return 0
    fi

    # KWin is the outer client's compositor and exposes the Plasma clipboard
    # on its own inner socket. Start the existing helper only after that
    # socket exists; it reconnects across KWin restarts while this session is
    # alive. The helper's process is a child of this launcher and is reaped by
    # the same bounded session cleanup path.
    # KWin's wrapper takes the first free wayland-N in the per-user runtime
    # directory (Anland's host socket lives in /tmp), so discover the name.
    (
        fast_failures=0
        while kill -0 "$session_pid" 2>/dev/null; do
            for inner_socket in "$XDG_RUNTIME_DIR"/wayland-[0-9]*; do
                [ -S "$inner_socket" ] || continue
                printf 'stage=clipboard-bridge status=connecting socket=%s\n' "$inner_socket"
                bridge_start=$(date +%s)
                WAYLAND_DISPLAY="${inner_socket##*/}" \
                    XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
                    /usr/local/bin/localdesktop-clipboard-sync
                bridge_rc=$?
                bridge_elapsed=$(( $(date +%s) - bridge_start ))
                printf 'stage=clipboard-bridge status=exited rc=%s elapsed=%s\n' "$bridge_rc" "$bridge_elapsed"
                if [ "$bridge_elapsed" -lt 3 ]; then
                    fast_failures=$((fast_failures + 1))
                    if [ "$fast_failures" -ge 5 ]; then
                        printf 'stage=clipboard-bridge status=stopped reason=repeated-fast-exit\n'
                        break 2
                    fi
                else
                    fast_failures=0
                fi
                break
            done
            sleep 1
        done
    ) >> "$session_log" 2>&1 &
    clipboard_bridge_pid=$!
    printf 'stage=clipboard-bridge status=starting pid=%s runtime_dir=%s\n' \
        "$clipboard_bridge_pid" "$XDG_RUNTIME_DIR" >> "$session_log"
}

# LANG is only the default. startplasma-wayland applies the Region & Language
# settings (plasma-localerc) as per-category LC_* variables, which an exported
# LC_ALL would override for every program in the session.
# Keep Portal's default where it is installed. Other images may only
# generate their own system locale. Read LANG as data, never source it.
installed_locales=$(LC_ALL=C locale -a 2>/dev/null | tr '[:upper:]' '[:lower:]' | tr -d '-')
system_lang=$(sed -nE 's/^LANG="?([a-zA-Z0-9._@-]+)"?$/\1/p' /etc/locale.conf 2>/dev/null | head -1)
export LANG=C.UTF-8
for candidate in en_GB.UTF-8 "$system_lang"; do
    [[ -n $candidate ]] || continue
    normalized=${candidate,,}
    if grep -Fxq -- "${normalized//-/}" <<< "$installed_locales"; then
        export LANG=$candidate
        break
    fi
done

# The Android audio owner starts asynchronously before this launcher. Wait
# for its Pulse endpoint before Plasma's startup notification is dispatched.
audio_connects() {
    python3 -IS -c 'import socket, sys; s=socket.socket(socket.AF_UNIX); s.settimeout(0.2); s.connect(sys.argv[1]); s.close()' /tmp/pulse/native >/dev/null 2>&1
}
audio_ready=0
audio_wait_start=$(date +%s%3N)
for _ in $(seq 1 150); do
    if [ -S /tmp/pulse/native ] && audio_connects; then
        audio_ready=1
        break
    fi
    sleep 0.1
done
if [ "$audio_ready" -ne 1 ]; then
    printf 'stage=audio-unavailable action=retry-portal\n' >> "$session_log"
fi
# Plasma waits on this, so its cost shows in every start and switch.
printf 'stage=audio-wait ready=%s waited_ms=%s\n' "$audio_ready" \
    "$(( $(date +%s%3N) - audio_wait_start ))" >> "$session_log"

# A normal dbus-run-session owns the bus for the complete Plasma process tree;
# no user systemd daemon is started in PRoot. systemd starts a desktop with
# SIGPIPE ignored, and desktops rely on it: a compositor whose configuration
# writes to a helper program that is gone would otherwise be killed.
( trap '' PIPE; exec dbus-run-session -- /usr/local/bin/portal-logout "$launcher" ) >> "$session_log" 2>&1 &
session_pid=$!
printf 'stage=session-start pid=%s timestamp=%s\n' "$session_pid" "$(date +%s)" >> "$session_log"
clipboard_bridge_pid=''
start_clipboard_bridge
(
    while kill -0 "$session_pid" 2>/dev/null; do
        sleep 300
        trim_log "$session_log"
        trim_log "$state_dir/kwin.log"
        trim_log "$state_dir/kwin-backtrace.log"
    done
) &
log_monitor_pid=$!
trap 'kill "$log_monitor_pid" 2>/dev/null || true' EXIT

# Processor time the session's processes have used, in clock ticks. Those that
# ended count through the parent that reaped them.
session_cpu() {
    local stat line pid ancestor total=0
    local -A parent=() used=()
    for stat in /proc/[0-9]*/stat; do
        { read -r line < "$stat"; } 2>/dev/null || continue
        pid=${line%% *}
        # The name before it can hold spaces and brackets.
        read -r -a line <<< "${line##*) }"
        parent[$pid]=${line[1]}
        used[$pid]=$((line[11] + line[12] + line[13] + line[14]))
    done
    for pid in "${!used[@]}"; do
        ancestor=$pid
        while [ -n "$ancestor" ] && [ "$ancestor" != "$session_pid" ]; do
            ancestor=${parent[$ancestor]:-}
        done
        [ -z "$ancestor" ] || total=$((total + used[$pid]))
    done
    printf '%s\n' "$total"
}

# Portal keeps this file while Android gives it no window to draw the
# desktop in (screen off, Portal in the background). No frame can be
# presented then, so that time does not count against startup.
display_paused="$state_dir/display-paused"
ready=0
waited=0
# A slow phone that draws on its processor can need longer for its first
# desktop. It gets more time, up to a point, for as long as the session is
# hard at work; one that hangs is ended on time.
limit=120
while :; do
    if [ -s "$crash_marker" ] && grep -Fq "attempt=$attempt_id" "$crash_marker"; then
        break
    fi
    # This marker is written only after the Android host has dispatched a
    # client, observed a committed surface buffer, rendered it and completed
    # the EGL swap. It is the readiness contract; process liveness is not.
    if [ -s "$ready_marker" ]; then
        ready=1
        printf 'stage=ready timestamp=%s evidence=%s\n' "$(date +%s)" "$(cat "$ready_marker")" >> "$session_log"
        break
    fi
    if ! kill -0 "$session_pid" 2>/dev/null; then
        break
    fi
    # Check the markers once more after the final sleep. A slow first
    # frame can arrive during that last second.
    if [ "$waited" -ge "$limit" ]; then
        [ "$limit" -lt 300 ] || break
        cpu=$(session_cpu)
        [ $((cpu - ${cpu_before:-0})) -ge 200 ] || break
        cpu_before=$cpu
        limit=$((limit + 10))
        printf 'stage=slow-start waited=%s cpu=%s\n' "$waited" "$cpu" >> "$session_log"
    elif [ "$waited" -eq $((limit - 10)) ] && [ "$limit" -eq 120 ]; then
        cpu_before=$(session_cpu)
    fi
    sleep 1
    if [ ! -e "$display_paused" ]; then
        waited=$((waited + 1))
    fi
done

if [ "$ready" -ne 1 ]; then
    kill "$log_monitor_pid" 2>/dev/null || true
    runtime=$(( $(date +%s) - started ))
    reason=startup-timeout
    if [ -s "$crash_marker" ] && grep -Fq "attempt=$attempt_id" "$crash_marker"; then
        reason=kwin-crash
    elif ! kill -0 "$session_pid" 2>/dev/null; then
        reason=startup-exit
    fi
    [ "$reason" = startup-timeout ] || start_kept_hyprland "$@"
    renderer=qpainter
    [ -z "${ANLAND_SOCKET:-}" ] || renderer=anland
    # Hyprland's launcher names the signal that ended it.
    signal=$(grep -aoE 'terminated by signal [0-9]+' "$session_log" | tail -n 1)
    printf 'reason=%s %srenderer=%s waited=%s runtime=%s pid=%s attempt=%s timestamp=%s\n' \
        "$reason" "${signal:+signal=${signal##* } }" "$renderer" "$waited" "$runtime" "$session_pid" "$attempt_id" "$(date +%s)" > "$failure_marker"
    printf 'stage=failed reason=%s runtime=%s\n' "$reason" "$runtime" >> "$session_log"
    reap_session
    trim_log "$session_log"
    exec /usr/local/bin/start-localdesktop-recovery
fi

# Log out, Restart and Shut down all end ksmserver, but the rest of the
# session never follows: KWin crashes once Xwayland is gone and KCrash's
# drkonqi waits forever with no display, while the shell supervisor keeps
# respawning plasmashell. Once ksmserver is gone, end the whole session so
# Portal can close instead of showing a frozen desktop.
# Spawning pgrep and sleep every second for the whole session wastes
# battery, so wait on ksmserver's PID with tail instead,
# which only wakes in-process, and look again once it is gone.
(
    [ "$XDG_CURRENT_DESKTOP" = KDE ] || exit 0
    seen=0
    while kill -0 "$session_pid" 2>/dev/null; do
        ksmserver_pid=$(pgrep -o -x ksmserver 2>/dev/null)
        if [ -n "$ksmserver_pid" ]; then
            seen=1
            tail -s 2 --pid="$ksmserver_pid" -f /dev/null 2>/dev/null || sleep 2
            sleep 1
        elif [ "$seen" -eq 1 ]; then
            printf 'stage=ksmserver-exit timestamp=%s\n' "$(date +%s)" >> "$session_log"
            reap_session
            break
        else
            sleep 2
        fi
    done
) &
logout_watch_pid=$!
if [ "$XDG_CURRENT_DESKTOP" = Hyprland ]; then
    # Once it has proven itself and the desktop has settled.
    ( sleep 40; ! kill -0 "$session_pid" 2>/dev/null || exec nice -n 19 "$hyprland_kept" --save ) >> "$session_log" 2>&1 &
fi

wait "$session_pid"
status=$?
kill "$log_monitor_pid" "$logout_watch_pid" 2>/dev/null || true
runtime=$(( $(date +%s) - started ))
printf 'stage=exit status=%s runtime=%s timestamp=%s\n' "$status" "$runtime" "$(date +%s)" >> "$session_log"
trim_log "$session_log"

if { [ "$XDG_CURRENT_DESKTOP" = Hyprland ] || [ "$XDG_CURRENT_DESKTOP" = GNOME ] || [ "$XDG_CURRENT_DESKTOP" = PortalConsole ]; } && [ "$status" -eq 0 ]; then
    printf '%s\n' "$attempt_id" > "$logout_marker"
fi

# Plasma's shutdown hook runs before Anland can fault in WaylandServer
# teardown. Neither the request nor ksmserver disappearing proves approval.
if [ -s "$logout_marker" ] && [ "$(<"$logout_marker")" = "$attempt_id" ] &&
    { [ ! -e "$XDG_RUNTIME_DIR/portal-logout-requested" ] || [ ! -e "$XDG_RUNTIME_DIR/portal-logout-declined" ]; }; then
    rm -f "$crash_marker" "$failure_marker"
    [ -z "$clipboard_bridge_pid" ] || signal_tree "$clipboard_bridge_pid" TERM
    exit 0
fi

[ "$runtime" -ge 30 ] || start_kept_hyprland "$@"
if [ "$status" -ne 0 ] || [ "$runtime" -lt 30 ] || [ -e "$crash_marker" ] || [ -e "$XDG_RUNTIME_DIR/portal-logout-requested" ]; then
    printf 'reason=session-exit status=%s runtime=%s attempt=%s timestamp=%s\n' \
        "$status" "$runtime" "$attempt_id" "$(date +%s)" > "$failure_marker"
    exec /usr/local/bin/start-localdesktop-recovery
fi

exit 0
