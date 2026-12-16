#!/bin/bash
# KWin owns Anland and the outer session. Hand the nested desktop its own
# activation bus so programs it starts cannot open behind its output.
set -eu
# The scale helper publishes its file after a settling delay. Ask the
# running parent directly so a cold start gets full-resolution buffers too.
scale=$(timeout 3 kscreen-doctor --json 2>/dev/null |
    jq -r 'first(.outputs[] | select(.connected and .enabled) | .scale | round)' 2>/dev/null) || scale=
if [[ -z $scale && -r $XDG_RUNTIME_DIR/portal-output-scale ]]; then
    scale=$(awk '{print int($2 + 0.5)}' "$XDG_RUNTIME_DIR/portal-output-scale")
fi
case $scale in 2|3) ;; *) scale=1 ;; esac
export AQ_NESTED_SCALE=$scale
prefix=/opt/portal-omarchy-4.6.1/usr
export OMARCHY_PATH="$prefix/share/omarchy"
export PATH="$prefix/bin:$PATH"
export QML_IMPORT_PATH="$prefix/lib/qt6/qml${QML_IMPORT_PATH:+:$QML_IMPORT_PATH}"
export XDG_DATA_DIRS="$prefix/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export XDG_CURRENT_DESKTOP=Hyprland XDG_SESSION_DESKTOP=Hyprland
export HYPRLAND_NO_SD_VARS=1 HYPRLAND_NO_SD_NOTIFY=1 HYPRLAND_NO_SD_TARGET=1
unset SESSION_MANAGER WAYLAND_SOCKET
export LD_LIBRARY_PATH="/usr/local/lib/portal/nested${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec dbus-run-session -- start-hyprland -- -c /usr/local/lib/portal/portal-omarchy.lua
