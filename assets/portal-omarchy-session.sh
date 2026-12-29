#!/bin/bash
# Start upstream Omarchy's Hyprland session on Portal's Anland output.
#
# A native Omarchy machine logs in through greetd and starts Hyprland with
# uwsm, which needs systemd. Portal runs without systemd, so this does what
# uwsm's start does for the session: it loads the same environment files
# (env.d from Omarchy and the user) and runs Hyprland through Hyprland's own
# start-hyprland launcher. Hyprland then loads the user's
# ~/.config/hypr/hyprland.lua (see portal-omarchy.lua). User services run
# through Portal's `systemctl --user` (portal-systemctl).
set -u

portal=/usr/local/lib/portal
anland_dir=$portal/anland
anland_lib=$anland_dir/libaquamarine.so.15
gpu=$portal/gpu/current
compositor=/usr/bin/Hyprland

# ldd cannot catch a virtual call through a missing slot. Omarchy extends
# IOutput without changing the SONAME. Check the exported API and sizes of
# the exported vtables before letting Hyprland call into our backend.
aquamarine_api() (
    set -o pipefail
    nm -D -S -C --defined-only "$1" | awk '
        $4 ~ /^Aquamarine::/ { sub(/^[^ ]+ +[^ ]+ +[^ ]+ +/, ""); print }
        $4 == "vtable" && $5 == "for" && $6 ~ /^Aquamarine::/ {
            print $2, $4, $5, $6
            if ($6 == "Aquamarine::IOutput") output = 1
        }
        END { if (!output) exit 1 }
    ' | LC_ALL=C sort -u
)

omarchy_can_run() {
    local ldd_out required provided missing
    if [ -z "${ANLAND_SOCKET:-}" ]; then
        echo 'omarchy-check: ANLAND_SOCKET is unset (GPU mode required)' >&2
        return 1
    fi
    for file in /usr/bin/start-hyprland "$compositor" /usr/share/omarchy/version; do
        [ -e "$file" ] || { echo "omarchy-check: $file is missing" >&2; return 1; }
    done
    if [ ! -r "$anland_lib" ]; then
        echo 'omarchy-check: Portal Anland Aquamarine library missing' >&2
        return 1
    fi
    # Hyprland must take Portal's Aquamarine build (the same ABI as Omarchy's
    # aquamarine package plus the Anland backend), and both must still load
    # after an Omarchy update.
    if ! ldd_out=$(LD_LIBRARY_PATH="$anland_dir" ldd "$compositor" 2>&1) ||
        ! grep -Fq "libaquamarine.so.15 => $anland_lib" <<< "$ldd_out" ||
        grep -q 'not found' <<< "$ldd_out"; then
        echo 'omarchy-check: Hyprland no longer matches Portal Aquamarine (libaquamarine.so.15)' >&2
        grep -E 'not found|undefined symbol' <<< "$ldd_out" >&2
        return 1
    fi
    if ! "$portal/portal-omarchy-gpu" --ensure >&2; then
        echo 'omarchy-check: Portal graphics overlay unavailable' >&2
        return 1
    fi
    if ! ldd_out=$(LD_LIBRARY_PATH="$anland_dir:$gpu/usr/lib" ldd -r "$anland_lib" 2>&1) ||
        grep -Eq 'not found|undefined symbol' <<< "$ldd_out"; then
        echo 'omarchy-check: Portal Aquamarine no longer loads against this Omarchy' >&2
        return 1
    fi
    if ! required=$(aquamarine_api /usr/lib/libaquamarine.so.15) ||
        ! provided=$(aquamarine_api "$anland_lib"); then
        echo 'omarchy-check: cannot inspect Aquamarine ABI (check aquamarine and binutils)' >&2
        return 1
    fi
    if ! missing=$(LC_ALL=C comm -23 <(echo "$required") <(echo "$provided")) || [[ -n $missing ]]; then
        echo "omarchy-check: Portal needs an updated Aquamarine backend for this Omarchy: ${missing%%$'\n'*}" >&2
        return 1
    fi
}

. "$portal/portal-hyprland-kept.sh"
hyprland_choose omarchy_can_run "$gpu/usr/lib" || exit 1
[ "${1:-}" != "--check" ] || exit 0

# The environment uwsm gives an Omarchy session: system defaults first,
# then Portal's Wayland IME defaults so Android's keyboard remains the
# session's input method, and finally the user's own env files so explicit
# user overrides still win.
. "$portal/portal-environment.sh"
portal_environment_scripts /usr/share/uwsm/env.d/*
portal_environment_d /usr/lib/environment.d /usr/local/lib/environment.d /etc/environment.d
# System environment.d may point Qt/SDL/X11 toolkits at a guest daemon that
# cannot drive Android's software keyboard; keep Wayland text-input active
# unless the user explicitly overrides it below.
export QT_IM_MODULE=wayland QT_IM_MODULES=wayland
unset INPUT_METHOD SDL_IM_MODULE XMODIFIERS
user_config=${XDG_CONFIG_HOME:-$HOME/.config}
portal_environment_scripts "$user_config"/uwsm/env.d/* "$user_config/uwsm/env" "$user_config/uwsm/env-hyprland"
portal_environment_d "$user_config/environment.d"
export OMARCHY_PATH=${OMARCHY_PATH:-/usr/share/omarchy}
export XDG_CURRENT_DESKTOP=Hyprland XDG_SESSION_DESKTOP=Hyprland DESKTOP_SESSION=hyprland
export XDG_SESSION_TYPE=wayland
# No systemd: Hyprland must not wait for or export into a user manager.
export HYPRLAND_NO_SD_VARS=1 HYPRLAND_NO_SD_NOTIFY=1 HYPRLAND_NO_SD_TARGET=1
unset SESSION_MANAGER WAYLAND_SOCKET WAYLAND_DISPLAY

# Portal's display and GPU path: Aquamarine's Anland backend, and the KGSL
# Mesa/Turnip/Xwayland overlay in place of Omarchy's Mesa (which can't reach
# Android's GPU). Omarchy's packages stay installed and untouched.
export AQ_ANLAND=1
# Omarchy takes a screen of this name for the built-in one, whose brightness
# its keys and panel set.
export PORTAL_OUTPUT_NAME=eDP-1
# Before 3.3.2 it was ANLAND-1. Omarchy keeps a scale and workspaces by name.
for file in "${XDG_STATE_HOME:-$HOME/.local/state}"/omarchy/monitors/{settings,workspaces}; do
    if grep -qsw ANLAND-1 "$file" && ! grep -qw eDP-1 "$file"; then
        sed -i 's/\bANLAND-1\b/eDP-1/g' "$file" || true
    fi
done
export LD_LIBRARY_PATH="$anland_dir:$gpu/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export LIBGL_DRIVERS_PATH="$gpu/usr/lib/dri"
export GBM_BACKENDS_PATH="$gpu/usr/lib/gbm"
export LIBVA_DRIVERS_PATH="$gpu/usr/lib/dri"
export __EGL_VENDOR_LIBRARY_FILENAMES="$gpu/usr/share/glvnd/egl_vendor.d/50_mesa.json"
export VK_DRIVER_FILES=$(ls "$gpu"/usr/share/vulkan/icd.d/freedreno_icd.*.json 2>/dev/null | head -1)
export PATH="$portal/omarchy-bin:$gpu/usr/bin:$PATH"

# The provisional session must apply the actual setup choice. The native
# installer removes the plan on success. Keep its scale for later launches.
scale_file=$HOME/.local/state/portal/omarchy-scale
plan=/var/lib/localdesktop/initial-setup-plan-v2
mkdir -p "${scale_file%/*}"
if [[ -r $plan && ! -e /.portal-runtime-complete ]]; then
    awk -F= '$1=="scale" && $2 ~ /^[0-9]+([.][0-9]+)?$/ {print int($2*120+0.5)/120; exit}' "$plan" > "$scale_file"
elif [[ ! -s $scale_file && -r /tmp/localdesktop-output ]]; then
    awk -F= '$1=="LOCALDESKTOP_OUTPUT_DENSITY" {print int($2*0.6+0.5)/120}' /tmp/localdesktop-output > "$scale_file" 2>/dev/null || true
fi
export PORTAL_DESKTOP_SCALE=$(cat "$scale_file" 2>/dev/null || true)
rm -f "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"/portal-{hyprland-scale,apps-asleep}
# Resume at the scale of the screen the last session ended on.
if [[ ! -r $plan || -e /.portal-runtime-complete ]]; then
    remembered=$(HYPRLAND_INSTANCE_SIGNATURE=start /usr/local/bin/localdesktop-output-scale --remembered 2>/dev/null || true)
    [[ -z $remembered ]] || PORTAL_DESKTOP_SCALE=$remembered
fi

# Android handles locking for a blank desktop account. The guest password
# field requires nonempty input. Change only the distribution's default
# idle lock, preserving the screensaver, custom timeouts and other settings.
configure_idle_lock() (
    local file=$HOME/.config/omarchy/shell.json defaults=$OMARCHY_PATH/config/omarchy/shell.json
    local temp
    [[ -f $file && ! -L $file && -r $defaults ]] || return 0
    LC_ALL=C /usr/bin/passwd -S | awk '$2 == "NP" { blank=1 } END { exit !blank }' || return 0
    jq -e --slurpfile defaults "$defaults" \
        '.idle.lock != 0 and (.idle.lock == null or .idle.lock == $defaults[0].idle.lock)' \
        "$file" >/dev/null || return 0
    temp=$(mktemp "$file.XXXXXXXX") || return 1
    trap 'rm -f -- "$temp"' EXIT
    jq '.idle.lock = 0' "$file" > "$temp" &&
        chmod --reference="$file" "$temp" && mv -T -- "$temp" "$file"
)
configure_idle_lock || echo "Portal could not configure the guest idle lock" >&2

# Start each session with fresh user unit state, as a new user manager would.
rm -rf "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/portal-systemd"

# uwsm-app restarts its daemon when it finds no pipes. The programs Omarchy
# starts together would each do so, and the last restart ends the daemon that
# has just taken a request. Its client then waits forever and keeps the lock, so
# nothing opens for the rest of the session. With the pipes there, it only
# starts the daemon, which takes pipes that exist.
for pipe in "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"/uwsm-app-daemon-{in,out}; do
    [[ -p $pipe ]] || mkfifo -m 600 "$pipe" || true
done

hyprland_kept_note
exec "${hyprland_kept:+$kept_dir/copy/bin/}start-hyprland" --path "$compositor" -- -c "$portal/portal-omarchy.lua"
