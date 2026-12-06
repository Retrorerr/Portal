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
socket=${XDG_RUNTIME_DIR:-/run/user/1000}/${WAYLAND_DISPLAY:-wayland-1}
child=
shell_pid=
stopping=0

caelestia_user_unit_enabled() {
    user_systemd=${HOME:-/home/desktop}/.config/systemd/user
    for link in \
        "$user_systemd/graphical-session.target.wants/caelestia-shell.service" \
        "$user_systemd/default.target.wants/caelestia-shell.service"; do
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
elif [ "$shell_choice" != plasma ]; then
    # Honor manual upstream caelestia-kde install.sh on non-systemd Portal sessions:
    # upstream enables caelestia-shell.service (and for source installs writes
    # ~/.local/bin/caelestia-autostart.sh) expecting systemd --user to start it.
    if caelestia_user_unit_enabled || [ -f "$user_caelestia_service" ]; then
        if [ -x "$user_caelestia_autostart" ]; then
            shell_kind=caelestia
            caelestia_launch_mode=user_script
        elif [ -x /usr/bin/quickshell ] && [ -f "$caelestia_config" ]; then
            shell_kind=caelestia
            caelestia_launch_mode=packaged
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

start_cliphist_watchers() {
    if [ "$shell_kind" != caelestia ]; then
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

stop() {
    stopping=1
    for pid in "$child" "$shell_pid" "$cliphist_text_pid" "$cliphist_image_pid"; do
        if [ -n "$pid" ]; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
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
        if [ -f "$shell_log" ] && [ "$(wc -c < "$shell_log" 2>/dev/null || echo 0)" -gt 2097152 ]; then
            tail -c 1048576 "$shell_log" > "$shell_log.trim" 2>/dev/null && mv -f "$shell_log.trim" "$shell_log"
        fi
        if [ "$caelestia_launch_mode" = user_script ] && [ -x "$user_caelestia_autostart" ]; then
            if command -v nice >/dev/null 2>&1 && nice -n -5 true 2>/dev/null; then
                nice -n -5 "$user_caelestia_autostart" >> "$shell_log" 2>&1 &
            else
                "$user_caelestia_autostart" >> "$shell_log" 2>&1 &
            fi
        elif command -v nice >/dev/null 2>&1 && nice -n -5 true 2>/dev/null; then
            nice -n -5 "$shell_bin" -n -p "$caelestia_config" >> "$shell_log" 2>&1 &
        else
            "$shell_bin" -n -p "$caelestia_config" >> "$shell_log" 2>&1 &
        fi
    else
        /usr/bin/plasmashell &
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

delay=1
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
