#!/bin/sh
# uwsm keeps a session as systemd user units. Portal's session has none, so
# ending it and asking whether it runs go to Portal's own session instead.
# Launching apps goes through uwsm-app, and everything else to the real uwsm.
if [ -d /run/systemd/system ]; then
    exec /usr/bin/uwsm "$@"
fi
case "${1:-}" in
    stop)
        case "${2:-}" in -h|--help) exec /usr/bin/uwsm "$@" ;; esac
        exec busctl --system call org.freedesktop.login1 /org/freedesktop/login1 \
            org.freedesktop.login1.Manager TerminateSession s 1 ;;
    check)
        case "${2:-}" in
            is-active) [ -n "${WAYLAND_DISPLAY:-}" ]; exit ;;
            # The session is already running, so there is nothing to start.
            may-start) exit 1 ;;
        esac ;;
esac
exec /usr/bin/uwsm "$@"
