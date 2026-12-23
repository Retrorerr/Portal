#!/bin/sh
# Plasma's classic (non-systemd) session does not restart a shell killed after
# startup. Keep the accelerated shell alive for the lifetime of KWin's socket.

state_dir=/var/lib/localdesktop/session
log=$state_dir/plasmashell-supervisor.log
trace=$state_dir/plasmashell-backtrace.log
shell_choice_file=/var/lib/localdesktop/desktop-shell
caelestia_config=/etc/xdg/quickshell/caelestia/shell.qml
user_caelestia_autostart=${HOME:-/home/desktop}/.local/bin/caelestia-autostart.sh
user_caelestia_service=${HOME:-/home/desktop}/.config/systemd/user/caelestia-shell.service
noctalia_bin=/usr/bin/noctalia
user_noctalia_service=${HOME:-/home/desktop}/.config/systemd/user/noctalia.service
kos_home=${HOME:-/home/desktop}
kos_platform_bin=$kos_home/.local/libexec/kos-platform
kos_data_bin=$kos_home/.local/libexec/kos-data-service
kos_shell_qml=$kos_home/.config/quickshell/kos/shell.qml
kos_kwin_script=$kos_home/.local/share/kos/platform/kwin/window-bridge.js
user_kos_service=$kos_home/.config/systemd/user/kos-shell.service
socket=${XDG_RUNTIME_DIR:-/run/user/1000}/${WAYLAND_DISPLAY:-wayland-1}
child=
shell_pid=
stopping=0

kos_qs_bin() {
    command -v qs 2>/dev/null || command -v quickshell 2>/dev/null || echo /usr/bin/quickshell
}

kos_available() {
    qs_exe=$(kos_qs_bin)
    [ -x "$kos_platform_bin" ] && [ -f "$kos_shell_qml" ] && [ -x "$qs_exe" ]
}

user_unit_enabled() {
    unit_name=$1
    user_systemd=${HOME:-/home/desktop}/.config/systemd/user
    for link in \
        "$user_systemd/graphical-session.target.wants/$unit_name" \
        "$user_systemd/default.target.wants/$unit_name" \
        "$user_systemd/plasma-workspace-wayland.target.wants/$unit_name"; do
        if [ -L "$link" ] || [ -f "$link" ]; then
            return 0
        fi
    done
    return 1
}

shell_kind=plasma
shell_choice=
caelestia_launch_mode=
if [ -r "$shell_choice_file" ]; then
    shell_choice=$(tr -d ' \t\r\n' < "$shell_choice_file" 2>/dev/null || true)
fi

if [ "$shell_choice" = caelestia ]; then
    if [ -x /usr/bin/quickshell ] && [ -f "$caelestia_config" ]; then
        shell_kind=caelestia
        caelestia_launch_mode=packaged
    elif [ -x "$user_caelestia_autostart" ]; then
        shell_kind=caelestia
        caelestia_launch_mode=user_script
    fi
elif [ "$shell_choice" = noctalia ]; then
    if [ -x "$noctalia_bin" ]; then
        shell_kind=noctalia
    fi
elif [ "$shell_choice" = nextkde ]; then
    if kos_available; then
        shell_kind=nextkde
    fi
elif [ "$shell_choice" != plasma ]; then
    # Honor manual upstream shell service installs on non-systemd Portal
    # sessions (caelestia-kde install.sh, noctalia.service, or NextKde kosctl).
    if user_unit_enabled caelestia-shell.service || [ -f "$user_caelestia_service" ]; then
        if [ -x "$user_caelestia_autostart" ]; then
            shell_kind=caelestia
            caelestia_launch_mode=user_script
        elif [ -x /usr/bin/quickshell ] && [ -f "$caelestia_config" ]; then
            shell_kind=caelestia
            caelestia_launch_mode=packaged
        fi
    elif user_unit_enabled noctalia.service || [ -f "$user_noctalia_service" ]; then
        if [ -x "$noctalia_bin" ]; then
            shell_kind=noctalia
        fi
    elif user_unit_enabled kos-shell.service || [ -f "$user_kos_service" ]; then
        if kos_available; then
            shell_kind=nextkde
        fi
    fi
fi

if [ "$shell_kind" = caelestia ]; then
    shell_bin=$(command -v quickshell 2>/dev/null || echo /usr/bin/quickshell)
    shell_proc=quickshell
    shell_log=$state_dir/caelestia-shell.log
    export CAELESTIA_SHELL_CONFIG="$caelestia_config"
    export QML2_IMPORT_PATH="${QML2_IMPORT_PATH:-/usr/lib/qt6/qml:/etc/xdg/quickshell/caelestia}"
    export CAELESTIA_LIB_DIR="${CAELESTIA_LIB_DIR:-/usr/lib/caelestia}"
    # Upstream Caelestia runtime tuning (mirrors scripts/10-autostart.sh).
    export QS_NO_RELOAD_POPUP=1
    export QS_DROP_EXPENSIVE_FONTS=1
    export QS_DISABLE_CRASH_HANDLER=1
    export QSG_RENDER_LOOP=threaded
    export QT_QUICK_FLICKABLE_WHEEL_DECELERATION=10000
    export DISABLE_MANGOHUD=1
    case ";${QT_LOGGING_RULES:-};" in
        *";quickshell.hyprland.ipc.warning=false;"*) ;;
        *) export QT_LOGGING_RULES="${QT_LOGGING_RULES:+$QT_LOGGING_RULES;}quickshell.hyprland.ipc.warning=false" ;;
    esac
elif [ "$shell_kind" = noctalia ]; then
    shell_bin=$noctalia_bin
    shell_proc=noctalia
    shell_log=$state_dir/noctalia-shell.log
elif [ "$shell_kind" = nextkde ]; then
    # NextKde keeps plasmashell running with ShellPackage=org.kos.desktop
    # (wallpaper-only containment) while supervising kos-platform,
    # kos-data-service, and the KOS Quickshell instance alongside it.
    shell_bin=/usr/bin/plasmashell
    shell_proc=plasmashell
    shell_log=$state_dir/kos-shell.log
    # NextKde updates itself (Settings > Updates runs tools/kosctl install).
    # Build the way portal-setup-nextkde does: the guest has no systemd user
    # manager for KOS units, and spatial depth stays off.
    export KOS_SKIP_SYSTEMD=1 KOS_BUILD_SPATIAL=OFF
else
    shell_bin=/usr/bin/plasmashell
    shell_proc=plasmashell
    shell_log=
fi

# plasma_session exports QT_AUTO_SCREEN_SCALE_FACTOR=0, which vetoes Qt5's
# high-DPI scaling: Qt5 apps (xcb only; the guest has no Qt5 Wayland plugin)
# drew 1x icons and toolbars around Xft.dpi-scaled text. Qt6 ignores it.
# Qt5 then scales from Xft.dpi (KWin's XWayland scale), kept fractional as
# Qt6 does by default. Apps launched from the shell and through D-Bus
# activation inherit both.
export QT_AUTO_SCREEN_SCALE_FACTOR=1 QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough
if [ "$shell_kind" = caelestia ]; then
    dbus-update-activation-environment QT_AUTO_SCREEN_SCALE_FACTOR=1 \
        QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough \
        CAELESTIA_SHELL_CONFIG QML2_IMPORT_PATH CAELESTIA_LIB_DIR >/dev/null 2>&1 || true
elif [ "$shell_kind" = nextkde ]; then
    dbus-update-activation-environment QT_AUTO_SCREEN_SCALE_FACTOR=1 \
        QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough \
        KOS_SKIP_SYSTEMD KOS_BUILD_SPATIAL >/dev/null 2>&1 || true
else
    dbus-update-activation-environment QT_AUTO_SCREEN_SCALE_FACTOR=1 \
        QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough >/dev/null 2>&1 || true
fi

# Crash evidence. KCrash's own report needs DrKonqi and a debugger, and the
# guest keeps no core files, so a crashed shell left only "KCrash: Application
# 'plasmashell' crashing". The preload records the fault address, registers,
# loader maps and a backtrace, then hands the signal on to KCrash, which still
# restarts the shell. Only the shell binary installs the handler: apps it
# launches inherit the library inert.
handler=/usr/local/lib/localdesktop-crash-handler.so
if [ -r "$handler" ]; then
    case ":${LD_PRELOAD:-}:" in
        *":$handler:"*) ;;
        *) export LD_PRELOAD="$handler${LD_PRELOAD:+:$LD_PRELOAD}" ;;
    esac
    export LOCALDESKTOP_CRASH_LOG="$trace" LOCALDESKTOP_CRASH_EXE="$shell_bin"
    if [ -f "$trace" ] && [ "$(wc -c < "$trace" 2>/dev/null || echo 0)" -gt 2097152 ]; then
        tail -c 1048576 "$trace" > "$trace.trim" 2>/dev/null && mv -f "$trace.trim" "$trace"
    fi
fi

cliphist_text_pid=
cliphist_image_pid=
kos_platform_sup_pid=
kos_data_sup_pid=
kos_shell_sup_pid=

trim_shell_log() {
    log_path=$1
    if [ -f "$log_path" ] && [ "$(wc -c < "$log_path" 2>/dev/null || echo 0)" -gt 2097152 ]; then
        tail -c 1048576 "$log_path" > "$log_path.trim" 2>/dev/null && mv -f "$log_path.trim" "$log_path"
    fi
}

# GNU nice exits 0 even when Android's sandbox denies negative niceness
# (printing "nice: cannot set niceness: Permission denied"), so probe stderr
# instead of exit status before wrapping shell commands.
can_nice() {
    command -v nice >/dev/null 2>&1 || return 1
    [ -z "$(nice -n -5 true 2>&1)" ]
}

start_cliphist_watchers() {
    if [ "$shell_kind" != caelestia ] && [ "$shell_kind" != nextkde ]; then
        return
    fi
    if ! command -v wl-paste >/dev/null 2>&1 || ! command -v cliphist >/dev/null 2>&1; then
        return
    fi
    if [ -z "$cliphist_text_pid" ] || ! kill -0 "$cliphist_text_pid" 2>/dev/null; then
        wl-paste --type text --watch cliphist store >/dev/null 2>&1 &
        cliphist_text_pid=$!
    fi
    if [ -z "$cliphist_image_pid" ] || ! kill -0 "$cliphist_image_pid" 2>/dev/null; then
        wl-paste --type image --watch cliphist store >/dev/null 2>&1 &
        cliphist_image_pid=$!
    fi
}

start_nextkde_services() {
    if [ "$shell_kind" != nextkde ]; then
        return
    fi
    start_cliphist_watchers
    kos_platform_log=$state_dir/kos-platform.log
    kos_data_log=$state_dir/kos-data.log
    kos_qs=$(kos_qs_bin)

    if [ -z "$kos_platform_sup_pid" ] || ! kill -0 "$kos_platform_sup_pid" 2>/dev/null; then
        (
            ulimit -n 8192 2>/dev/null || true
            d=1
            while [ -S "$socket" ]; do
                trim_shell_log "$kos_platform_log"
                started_at=$(date +%s)
                KOS_PLATFORM_KWIN_SCRIPT="$kos_kwin_script" \
                    "$kos_platform_bin" daemon >> "$kos_platform_log" 2>&1
                rc=$?
                [ -S "$socket" ] || break
                [ "$rc" -eq 0 ] && break
                now_at=$(date +%s)
                [ $((now_at - started_at)) -ge 60 ] && d=1
                sleep "$d"
                [ "$d" -ge 8 ] || d=$((d * 2))
            done
        ) &
        kos_platform_sup_pid=$!
    fi

    if [ -x "$kos_data_bin" ] && { [ -z "$kos_data_sup_pid" ] || ! kill -0 "$kos_data_sup_pid" 2>/dev/null; }; then
        (
            d=1
            while [ -S "$socket" ]; do
                trim_shell_log "$kos_data_log"
                started_at=$(date +%s)
                "$kos_data_bin" >> "$kos_data_log" 2>&1
                rc=$?
                [ -S "$socket" ] || break
                [ "$rc" -eq 0 ] && break
                now_at=$(date +%s)
                [ $((now_at - started_at)) -ge 60 ] && d=1
                sleep "$d"
                [ "$d" -ge 8 ] || d=$((d * 2))
            done
        ) &
        kos_data_sup_pid=$!
    fi

    if [ -z "$kos_shell_sup_pid" ] || ! kill -0 "$kos_shell_sup_pid" 2>/dev/null; then
        (
            # Wait briefly for kos-platform.sock so KOS Shell connects on first boot.
            w=0
            while [ "$w" -lt 40 ] && [ -S "$socket" ] && [ ! -S "${XDG_RUNTIME_DIR:-/run/user/1000}/kos-platform.sock" ]; do
                sleep 0.25
                w=$((w + 1))
            done
            d=1
            while [ -S "$socket" ]; do
                trim_shell_log "$shell_log"
                started_at=$(date +%s)
                if can_nice; then
                    QS_DISABLE_FILE_WATCHER=1 \
                    MALLOC_ARENA_MAX=2 PORTAL_SHELL_ARENAS=1 \
                    QML2_IMPORT_PATH="$kos_home/.config/quickshell/kos:$kos_home/.local/lib/qt6/qml" \
                        nice -n -5 "$kos_qs" --no-duplicate -c kos >> "$shell_log" 2>&1
                else
                    QS_DISABLE_FILE_WATCHER=1 \
                    MALLOC_ARENA_MAX=2 PORTAL_SHELL_ARENAS=1 \
                    QML2_IMPORT_PATH="$kos_home/.config/quickshell/kos:$kos_home/.local/lib/qt6/qml" \
                        "$kos_qs" --no-duplicate -c kos >> "$shell_log" 2>&1
                fi
                rc=$?
                [ -S "$socket" ] || break
                [ "$rc" -eq 0 ] && break
                now_at=$(date +%s)
                [ $((now_at - started_at)) -ge 60 ] && d=1
                sleep "$d"
                [ "$d" -ge 8 ] || d=$((d * 2))
            done
        ) &
        kos_shell_sup_pid=$!
    fi
}

stop() {
    stopping=1
    for pid in "$child" "$shell_pid" "$cliphist_text_pid" "$cliphist_image_pid" \
        "$kos_platform_sup_pid" "$kos_data_sup_pid" "$kos_shell_sup_pid"; do
        if [ -n "$pid" ]; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    if [ "$shell_kind" = nextkde ]; then
        pkill -x kos-platform 2>/dev/null || true
        pkill -x kos-data-service 2>/dev/null || true
        pkill -x qs 2>/dev/null || true
        pkill -x quickshell 2>/dev/null || true
    fi
}
trap stop TERM INT HUP

# The oldest running shell, if any. KCrash restarts a crashed shell itself,
# outside this loop, so a shell may be running that is not our child.
running_shell() {
    command -v pgrep >/dev/null 2>&1 || return 0
    pgrep -o -x "$shell_proc" 2>/dev/null
}

start_shell() {
    if [ "$shell_kind" = caelestia ]; then
        start_cliphist_watchers
        # Keep a real writable log fd (never /dev/null) so Electron/Vesktop
        # apps launched from the shell inherit valid stdio.
        trim_shell_log "$shell_log"
        if [ "$caelestia_launch_mode" = user_script ] && [ -x "$user_caelestia_autostart" ]; then
            if can_nice; then
                nice -n -5 "$user_caelestia_autostart" >> "$shell_log" 2>&1 &
            else
                "$user_caelestia_autostart" >> "$shell_log" 2>&1 &
            fi
        elif can_nice; then
            nice -n -5 "$shell_bin" -n -p "$caelestia_config" >> "$shell_log" 2>&1 &
        else
            "$shell_bin" -n -p "$caelestia_config" >> "$shell_log" 2>&1 &
        fi
    elif [ "$shell_kind" = noctalia ]; then
        # Keep a real writable log fd (never /dev/null) so Electron/Vesktop
        # apps launched from the shell inherit valid stdio.
        trim_shell_log "$shell_log"
        if can_nice; then
            nice -n -5 "$shell_bin" >> "$shell_log" 2>&1 &
        else
            "$shell_bin" >> "$shell_log" 2>&1 &
        fi
    else
        [ "$shell_kind" != nextkde ] || start_nextkde_services
        # Its 25 threads otherwise get an arena each, ~20 MB of mostly free
        # memory. qt-anim-rate.so keeps the limit from the apps it starts.
        MALLOC_ARENA_MAX=2 PORTAL_SHELL_ARENAS=1 /usr/bin/plasmashell &
    fi
    child=$!
}

alive() {
    state=$(ps -o stat= -p "$1" 2>/dev/null) || return 1
    case "$state" in
        "" | Z*) return 1 ;;
    esac
    return 0
}

pause() {
    sleep "$1" &
    child=$!
    wait "$child" 2>/dev/null || true
    child=
}

# This script stands in for the shell's user units: `systemctl --user` shows
# them running, stopping one ends the script and starting it runs it again.
claim_units() {
    units=$XDG_RUNTIME_DIR/portal-systemd
    case "$shell_kind" in
        caelestia) claimed=caelestia-shell.service ;;
        noctalia) claimed=noctalia.service ;;
        nextkde) claimed="plasma-plasmashell.service kos-shell.service kos-platform.service kos-data.service" ;;
        *) claimed=plasma-plasmashell.service ;;
    esac
    for unit in $claimed; do
        mkdir -p "$units/transient/$unit.d" || return
        # Named to come after the unit's own drop-ins. Apps started from the
        # shell belong to themselves, so only this script is stopped.
        printf '%s\n' '[Service]' Type=simple BusName= Restart=no KillMode=process ExecStartPre= ExecStart= \
            ExecStart=/usr/local/bin/localdesktop-plasmashell-supervisor > "$units/transient/$unit.d/zz-portal.conf"
        # Started as the unit, its supervisor keeps this state instead.
        [ "${MANAGERPID:-}" != "$PPID" ] || continue
        echo "$$" > "$units/$unit.pid"
        echo active > "$units/$unit.state"
    done
    : > "$units/shell"
}
[ -z "${XDG_RUNTIME_DIR:-}" ] || claim_units 2>/dev/null

delay=1
start_nextkde_services
while [ -S "$socket" ] && [ "$stopping" -eq 0 ]; do
    started=$(date +%s)
    adopted=$(running_shell)
    if [ -n "$adopted" ]; then
        # Watch the shell KCrash started instead of starting a second one:
        # that one found org.kde.plasmashell taken, exited 0, and the clean
        # exit ended supervision for the rest of the session.
        printf 'time=%s pid=%s adopted\n' "$started" "$adopted" >> "$log"
        shell_pid=$adopted
        last_pid=$adopted
        while alive "$adopted" && [ -S "$socket" ] && [ "$stopping" -eq 0 ]; do
            pause 2
        done
        shell_pid=
        status=gone
    else
        start_shell
        shell_pid=$child
        last_pid=$child
        wait "$child"
        status=$?
        child=
        shell_pid=
        # A clean exit with no shell left is a deliberate quit.
        if [ "$status" -eq 0 ] && [ -z "$(running_shell)" ]; then
            break
        fi
    fi
    [ "$stopping" -eq 0 ] || break
    [ -S "$socket" ] || break

    now=$(date +%s)
    printf 'time=%s pid=%s exit=%s restart_in=%ss\n' "$now" "$last_pid" "$status" "$delay" >> "$log"
    # A healthy run resets backoff; a failing GPU path cannot spin forever.
    if [ $((now - started)) -ge 60 ]; then
        delay=1
    fi
    pause "$delay"
    [ "$stopping" -eq 0 ] || break
    [ "$delay" -ge 8 ] || delay=$((delay * 2))
done
