#!/bin/sh
# Run on the same session bus and in the same tawcroot instance as Plasma.
# A successful D-Bus method call only starts the logout sequence.
call() {
    dbus-send --session --type=method_call --print-reply --reply-timeout=5000 "$@"
}
owns() {
    call --dest=org.freedesktop.DBus /org/freedesktop/DBus \
        org.freedesktop.DBus.NameHasOwner "string:$1" | grep -q "boolean true"
}
cancel_logout() {
    # Stop plasma-shutdown so KDE's 2-minute forced-logout timer can never fire
    # and terminate Plasma/Portal after a workspace switch is aborted.
    shutdown_pid=$(
        call --dest=org.freedesktop.DBus /org/freedesktop/DBus \
            org.freedesktop.DBus.GetConnectionUnixProcessID \
            "string:org.kde.Shutdown" 2>/dev/null \
            | sed -n 's/^[[:space:]]*uint32[[:space:]]\+\([0-9][0-9]*\).*/\1/p'
    )
    if [ -n "$shutdown_pid" ]; then
        kill -TERM "$shutdown_pid" 2>/dev/null || true
        sleep 0.15
    fi
    if command -v pkill >/dev/null 2>&1; then
        pkill -TERM -x plasma-shutdown 2>/dev/null || true
    fi
    # Reset ksmserver's logout state so the session stays healthy and later
    # workspace switches or manual logouts still work cleanly.
    call --dest=org.kde.ksmserver /KSMServer org.kde.KSMServerInterface.resetLogout >/dev/null 2>&1 || true
}
request_logout() (
    if [ "$XDG_CURRENT_DESKTOP" = PortalConsole ]; then
        read -r console < "$XDG_RUNTIME_DIR/portal-console.pid" || exit 2
        case "$console" in ""|*[!0-9]*|0|1) exit 2 ;; esac
        kill -TERM "$console" || exit 2
        exit 0
    fi
    if [ "$XDG_CURRENT_DESKTOP" = Hyprland ]; then
        read -r HYPRLAND_INSTANCE_SIGNATURE < "$XDG_RUNTIME_DIR/portal-hyprland" || exit 2
        export HYPRLAND_INSTANCE_SIGNATURE
        hyprctl dispatch 'hl.dsp.exit()' | grep -qx ok || exit 2
        exit 0
    fi
    if [ "$XDG_CURRENT_DESKTOP" = GNOME ]; then
        # Mode 1: no dialog, but an app with unsaved work can still object.
        call --dest=org.gnome.SessionManager /org/gnome/SessionManager \
            org.gnome.SessionManager.Logout uint32:1 >/dev/null || exit 2
        exit 0
    fi
    owns org.kde.ksmserver || exit 2
    rm -f "$XDG_RUNTIME_DIR/portal-logout-cancel"
    call --dest=org.kde.Shutdown /Shutdown org.kde.Shutdown.logout >/dev/null || exit 2
    # A cancelled logout drops org.kde.Shutdown but leaves ksmserver running.
    # The host independently requires a clean exit from this exact launch.
    while owns org.kde.ksmserver; do
        if [ -e "$XDG_RUNTIME_DIR/portal-logout-cancel" ]; then
            rm -f "$XDG_RUNTIME_DIR/portal-logout-cancel"
            cancel_logout
            exit 1
        fi
        if ! owns org.kde.Shutdown; then
            sleep 1
            if owns org.kde.ksmserver; then exit 1; fi
            break
        fi
        sleep 0.2
    done
)

listen() {
    while IFS= read -r request < "$fifo"; do
        [ "$request" = logout ] || continue
        if ! request_logout; then
            : > "$XDG_RUNTIME_DIR/portal-logout-declined"
        fi
    done
}

fifo="$XDG_RUNTIME_DIR/portal-logout.fifo"
rm -f "$fifo" "$XDG_RUNTIME_DIR/portal-logout-declined" "$XDG_RUNTIME_DIR/portal-logout-cancel"
if (umask 077; mkfifo "$fifo"); then
    listen &
    listener=$!
    trap 'kill "$listener" 2>/dev/null || true; rm -f "$fifo"' EXIT
fi
portal-desktop-bridge &
"$@"
exit $?
