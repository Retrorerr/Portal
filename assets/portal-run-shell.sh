#!/bin/sh
# Keep a desktop shell running until it exits by itself or Hyprland ends.
# Usage: portal-run-shell NAME COMMAND [ARGUMENT...]
log=/var/lib/localdesktop/session/$1-shell.log
shift
delay=1
while [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do
    started=$(date +%s)
    "$@" >> "$log" 2>&1 && break
    [ $(($(date +%s) - started)) -lt 60 ] || delay=1
    sleep "$delay"
    [ "$delay" -ge 8 ] || delay=$((delay * 2))
done
