#!/bin/sh
# Portal systemd-cat compatibility wrapper for systemd-free guest sessions.
# Delegates to /usr/bin/systemd-cat whenever journald stdout logging is
# reachable; otherwise strips logging flags and execs the target command
# (or passes stdin through to stdout when invoked as a filter).

if [ -S /run/systemd/journal/stdout ] && [ -x /usr/bin/systemd-cat ]; then
    exec /usr/bin/systemd-cat "$@"
fi

while [ "$#" -gt 0 ]; do
    case "$1" in
        --)
            shift
            break
            ;;
        -h|--help|--version)
            if [ -x /usr/bin/systemd-cat ]; then
                exec /usr/bin/systemd-cat "$@"
            fi
            exit 0
            ;;
        -t|--identifier|-p|--priority|--stderr-priority|--level-prefix|--namespace)
            if [ "$#" -ge 2 ]; then
                shift 2
            else
                shift
            fi
            ;;
        --*=*)
            shift
            ;;
        -*)
            shift
            ;;
        *)
            break
            ;;
    esac
done

if [ "$#" -eq 0 ]; then
    exec cat
fi
exec "$@"
