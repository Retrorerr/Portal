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
request_logout() (
    owns org.kde.ksmserver || exit 2
    call --dest=org.kde.Shutdown /Shutdown org.kde.Shutdown.logout >/dev/null || exit 2
    # A cancelled logout drops org.kde.Shutdown but leaves ksmserver running.
    # The host independently requires a clean exit from this exact launch.
    while owns org.kde.ksmserver; do
        if ! owns org.kde.Shutdown; then
            sleep 1
            if owns org.kde.ksmserver; then exit 1; fi
            break
        fi
        sleep 0.5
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
rm -f "$fifo" "$XDG_RUNTIME_DIR/portal-logout-declined"
if (umask 077; mkfifo "$fifo"); then
    listen &
    listener=$!
    trap 'kill "$listener" 2>/dev/null || true; rm -f "$fifo"' EXIT
fi
"$@"
exit $?
