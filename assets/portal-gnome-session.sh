#!/bin/bash
# Start GNOME on Debian workspaces, with Mutter drawing straight into Portal's
# display (patches/mutter/anland-48.7). `--check` only says whether it can run;
# the launcher starts Plasma when it can't.
set -u

portal=/usr/local/lib/portal
mutter=/usr/lib/aarch64-linux-gnu/libmutter-16.so.0

gnome_can_run() {
    if [ -z "${ANLAND_SOCKET:-}" ]; then
        echo 'gnome-check: ANLAND_SOCKET is unset (GPU mode required)' >&2
        return 1
    fi
    for file in /usr/bin/gnome-shell /usr/bin/gnome-session "$mutter"; do
        [ -e "$file" ] || { echo "gnome-check: $file is missing" >&2; return 1; }
    done
    # Debian's own Mutter needs a display device that Android doesn't give apps.
    if ! grep -qaF ANLAND_SOCKET "$mutter"; then
        echo "gnome-check: $mutter is not Portal's Mutter" >&2
        return 1
    fi
}

gnome_can_run || exit 1
[ "${1:-}" != --check ] || exit 0

unset XDG_MENU_PREFIX KDE_FULL_SESSION KDE_SESSION_VERSION KDE_USE_SYSTEMD PLASMA_USE_SYSTEMD
unset GNOME_SHELL_SESSION_MODE SESSION_MANAGER WAYLAND_SOCKET WAYLAND_DISPLAY
# Android's keyboard reaches GNOME through Mutter's own text input.
unset QT_IM_MODULE QT_IM_MODULES GTK_IM_MODULE INPUT_METHOD SDL_IM_MODULE XMODIFIERS
export XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_DESKTOP=gnome DESKTOP_SESSION=gnome
export XDG_SESSION_TYPE=wayland XDG_CONFIG_DIRS=/etc/xdg

# No systemd user manager here to read environment.d.
if [ -r "$portal/portal-environment.sh" ]; then
    . "$portal/portal-environment.sh"
    portal_environment_d /usr/lib/environment.d /etc/environment.d \
        "${XDG_CONFIG_HOME:-$HOME/.config}/environment.d"
fi

# Sound and cameras go through Portal's PipeWire.
export ANLAND_DISABLE_AUDIO=1 ANLAND_DISABLE_CAMERA=1
# Android's density, held back so the short side keeps 640 logical pixels
# (localdesktop-output-scale.py, src/core/install_plan.rs).
if [ -z "${ANLAND_SCALE:-}" ] && [ -r /tmp/localdesktop-output ]; then
    ANLAND_SCALE=$(awk -F= '
        $1 == "LOCALDESKTOP_OUTPUT_MODE" { split($2, side, "x") }
        $1 == "LOCALDESKTOP_OUTPUT_DENSITY" { density = $2 + 0 }
        END {
            short = side[1] + 0 < side[2] + 0 ? side[1] + 0 : side[2] + 0
            if (!short || !density) exit
            cap = int(short * 160 / 640); if (cap < 160) cap = 160
            scale = (density < cap ? density : cap) / 160
            print scale < 1 ? 1 : scale
        }' /tmp/localdesktop-output)
fi
[ -z "${ANLAND_SCALE:-}" ] || export ANLAND_SCALE

# Say in Portal's report why gnome-shell crashed, if it does.
if [ -r /usr/local/lib/localdesktop-crash-handler.so ]; then
    export LOCALDESKTOP_CRASH_LOG=/var/lib/localdesktop/session/gnome-shell-crash.log
    export LOCALDESKTOP_CRASH_EXE=/usr/bin/gnome-shell
    export LD_PRELOAD="/usr/local/lib/localdesktop-crash-handler.so${LD_PRELOAD:+:$LD_PRELOAD}"
fi

exec gnome-session
