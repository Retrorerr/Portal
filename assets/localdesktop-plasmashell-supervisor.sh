#!/bin/sh
# Plasma's classic (non-systemd) session does not restart a shell killed after
# startup. Keep the accelerated shell alive for the lifetime of KWin's socket.

state_dir=/var/lib/localdesktop/session
log=$state_dir/plasmashell-supervisor.log
trace=$state_dir/plasmashell-backtrace.log
socket=${XDG_RUNTIME_DIR:-/run/user/1000}/${WAYLAND_DISPLAY:-wayland-1}
child=
shell_pid=
stopping=0

# plasma_session exports QT_AUTO_SCREEN_SCALE_FACTOR=0, which vetoes Qt5's
# high-DPI scaling: Qt5 apps (xcb only; the guest has no Qt5 Wayland plugin)
# drew 1x icons and toolbars around Xft.dpi-scaled text. Qt6 ignores it.
# Qt5 then scales from Xft.dpi (KWin's XWayland scale), kept fractional as
# Qt6 does by default. Apps launched from the shell and through D-Bus
# activation inherit both.
export QT_AUTO_SCREEN_SCALE_FACTOR=1 QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough
dbus-update-activation-environment QT_AUTO_SCREEN_SCALE_FACTOR=1 \
    QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough >/dev/null 2>&1 || true

# Crash evidence. KCrash's own report needs DrKonqi and a debugger, and the
# guest keeps no core files, so a crashed shell left only "KCrash: Application
# 'plasmashell' crashing". The preload records the fault address, registers,
# loader maps and a backtrace, then hands the signal on to KCrash, which still
# restarts the shell. Only plasmashell itself installs the handler: apps it
# launches inherit the library inert.
handler=/usr/local/lib/localdesktop-crash-handler.so
if [ -r "$handler" ]; then
    case ":${LD_PRELOAD:-}:" in
        *":$handler:"*) ;;
        *) export LD_PRELOAD="$handler${LD_PRELOAD:+:$LD_PRELOAD}" ;;
    esac
    export LOCALDESKTOP_CRASH_LOG="$trace" LOCALDESKTOP_CRASH_EXE=/usr/bin/plasmashell
    if [ -f "$trace" ] && [ "$(wc -c < "$trace" 2>/dev/null || echo 0)" -gt 2097152 ]; then
        tail -c 1048576 "$trace" > "$trace.trim" 2>/dev/null && mv -f "$trace.trim" "$trace"
    fi
fi

stop() {
    stopping=1
    for pid in "$child" "$shell_pid"; do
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
    pgrep -o -x plasmashell 2>/dev/null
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
        /usr/bin/plasmashell &
        child=$!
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
