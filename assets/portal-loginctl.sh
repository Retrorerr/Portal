#!/bin/sh
# The real loginctl refuses to run without a booted systemd. Send the actions
# that power menus and lockers use to Portal's login1 service instead.
if [ -d /run/systemd/system ]; then
    exec /usr/bin/loginctl "$@"
fi
manager() {
    exec busctl --system call org.freedesktop.login1 /org/freedesktop/login1 \
        org.freedesktop.login1.Manager "$@"
}
verb=''
id=''
for arg in "$@"; do
    case "$arg" in
        -H*|--host*|-M*|--machine*) exec /usr/bin/loginctl "$@" ;;
        -*) ;;
        *) if [ -z "$verb" ]; then verb=$arg; elif [ -z "$id" ]; then id=$arg; fi ;;
    esac
done
case "$verb" in
    terminate-session|kill-session|terminate-user|kill-user) manager TerminateSession s "$id" ;;
    lock-session|lock-sessions)
        # Lock buttons drop the error, so say on screen why nothing happened.
        if ! error=$(manager LockSessions 2>&1 >/dev/null); then
            echo "$error" >&2
            case "$error" in
                *password*) notify-send -t 8000 -a Portal -i system-lock-screen "Android locks this desktop" \
                    "To use the desktop's own lock screen, run passwd in a terminal and set a password." 2>/dev/null ;;
            esac
            exit 1
        fi
        ;;
    unlock-session|unlock-sessions) manager UnlockSessions ;;
    activate) manager ActivateSession s "$id" ;;
    poweroff) manager PowerOff b false ;;
    reboot) manager Reboot b false ;;
    halt) manager Halt b false ;;
    ''|list-sessions)
        name=$(id -nu 1000) || exit 1
        printf 'SESSION  UID USER SEAT  STATE\n      1 1000 %s seat0 active\n' "$name"
        ;;
    *) exec /usr/bin/loginctl "$@" ;;
esac
