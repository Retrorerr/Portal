#!/bin/sh
# Opens an Android app, or uninstalls it, from the desktop's menu: see portal-android-apps.py.
pipe="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/portal-android-apps"
[ -p "$pipe" ] && [ -n "$1" ] || exit 1
# Without the bridge nobody reads it, and writing would wait for ever.
exec timeout 3 sh -c 'printf "%s\n" "$1" > "$2"' sh "$*" "$pipe"
