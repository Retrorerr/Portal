#!/bin/bash
# Hyprland owns the Anland output and the session bus directly.
set -eu

anland_dir=/usr/local/lib/portal/anland
anland_lib=$anland_dir/libaquamarine.so.15
prefix=/opt/portal-omarchy-4.6.1/usr

omarchy_can_run() {
    if [ -z "${ANLAND_SOCKET:-}" ]; then
        printf 'omarchy-check: ANLAND_SOCKET is unset (GPU mode required)\n' >&2
        return 1
    fi
    if [ ! -x /usr/bin/start-hyprland ] || [ ! -x /usr/bin/Hyprland ]; then
        printf 'omarchy-check: Hyprland binary missing\n' >&2
        return 1
    fi
    if [ ! -f /opt/portal-omarchy-4.6.1/.complete ] ||
        [ ! -x "$prefix/bin/quickshell" ] ||
        [ ! -f "$prefix/share/omarchy/shell/shell.qml" ]; then
        printf 'omarchy-check: Omarchy shell runtime incomplete\n' >&2
        return 1
    fi
    if [ ! -r "$anland_lib" ]; then
        printf 'omarchy-check: private Anland Aquamarine library missing\n' >&2
        return 1
    fi
    local check_ld="$anland_dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    local hypr_ldd lib_ldd
    if ! hypr_ldd=$(LD_LIBRARY_PATH="$check_ld" ldd /usr/bin/Hyprland 2>&1); then
        printf 'omarchy-check: ldd /usr/bin/Hyprland failed\n' >&2
        return 1
    fi
    if ! printf '%s\n' "$hypr_ldd" | grep -Fq "libaquamarine.so.15 => $anland_lib"; then
        printf 'omarchy-check: Hyprland ABI mismatch (expected libaquamarine.so.15)\n' >&2
        return 1
    fi
    if printf '%s\n' "$hypr_ldd" | grep -Eq 'not found'; then
        printf 'omarchy-check: Hyprland has missing shared libraries\n' >&2
        return 1
    fi
    if ! lib_ldd=$(LD_LIBRARY_PATH="$check_ld" ldd -r "$anland_lib" 2>&1); then
        printf 'omarchy-check: ldd -r %s failed\n' "$anland_lib" >&2
        return 1
    fi
    if printf '%s\n' "$lib_ldd" | grep -Eq 'not found|undefined symbol'; then
        printf 'omarchy-check: private Aquamarine ABI mismatch after guest upgrade\n' >&2
        return 1
    fi
    return 0
}

if [ "${1:-}" = "--check" ]; then
    omarchy_can_run
    exit $?
fi

if ! omarchy_can_run; then
    printf 'omarchy: falling back to Plasma session\n' >&2
    exec /usr/bin/startplasma-wayland
fi

export AQ_ANLAND=1
scale_file=$HOME/.local/state/portal/omarchy-scale
plan=/var/lib/localdesktop/initial-setup-plan-v2
mkdir -p "${scale_file%/*}"
if [[ ! -s $scale_file && -s $plan ]]; then
    awk -F= '$1=="scale" {print $2}' "$plan" > "$scale_file"
fi
if [[ ! -s $scale_file ]]; then
    awk -F= '$1=="LOCALDESKTOP_OUTPUT_DENSITY" {print int($2*0.6+0.5)/120}' /tmp/localdesktop-output > "$scale_file" || true
fi
export PORTAL_DESKTOP_SCALE=$(cat "$scale_file" 2>/dev/null || true)
export OMARCHY_PATH="$prefix/share/omarchy"
export OMARCHY_PACKAGED_THEMES_PATH="$OMARCHY_PATH/themes"
export QT_QPA_PLATFORMTHEME=qtengine
export XDG_DATA_DIRS="$prefix/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export PATH="$prefix/bin:$PATH"
export QML_IMPORT_PATH="$prefix/lib/qt6/qml${QML_IMPORT_PATH:+:$QML_IMPORT_PATH}"
export XDG_CURRENT_DESKTOP=Hyprland XDG_SESSION_DESKTOP=Hyprland
export HYPRLAND_NO_SD_VARS=1 HYPRLAND_NO_SD_NOTIFY=1 HYPRLAND_NO_SD_TARGET=1
unset SESSION_MANAGER WAYLAND_SOCKET
export LD_LIBRARY_PATH="$anland_dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec start-hyprland -- -c /usr/local/lib/portal/portal-omarchy.lua
