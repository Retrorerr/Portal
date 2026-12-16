#!/bin/bash
# The session already owns the process tree, environment and D-Bus.
# Consume uwsm's unit properties without requiring a systemd user manager.
set -eu
while (($#)); do
    case "$1" in
        --) shift; break ;;
        -p|-a|-s|-t|-d|-u) shift 2 ;;
        -*) shift ;;
        *) break ;;
    esac
done
(($#)) || exit 2
exec "$@"
