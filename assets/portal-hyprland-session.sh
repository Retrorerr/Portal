#!/bin/bash
# Start a direct-Anland Hyprland session on Arch Linux ARM workspaces.
#
# Arch Linux ARM already ships Portal's KGSL Mesa, Turnip Vulkan, XWayland and
# TCP fakeroot in /usr via the [portal] pacman repository, so unlike Omarchy no
# separate GPU overlay is needed. Portal supplies only its private Aquamarine
# Anland backend, its `systemctl --user` stand-in, and the thin portal-hyprland.lua
# entry config that wires ANLAND-1 display scale/rotation and Portal IME before
# delegating to the selected shell's Hyprland config.
set -u

portal=/usr/local/lib/portal
anland_dir=$portal/anland
anland_lib=$anland_dir/libaquamarine.so.15
entry_lua=$portal/portal-hyprland.lua
compositor=/usr/bin/Hyprland
shell_state=/var/lib/localdesktop/desktop-shell

# Inspect exported Aquamarine symbols and vtable sizes. Portal's private
# Aquamarine carries Omarchy's appended IOutput::showsAdoptedPicture() slot
# (+8 bytes on IOutput subclasses), which is ABI-compatible with stock Arch
# Aquamarine 0.16.0 callers as long as every required function symbol exists
# and every vtable in Portal's library is at least as large as the system one.
aquamarine_abi_ok() (
    local system_lib=$1 portal_lib=$2
    local sys_funcs our_funcs sys_vt our_vt missing
    local tmp
    tmp=$(mktemp -d) || return 1
    trap 'rm -rf -- "$tmp"' EXIT

    extract_abi() {
        local lib=$1 funcs_out=$2 vt_out=$3
        nm -D -S -C --defined-only "$lib" | awk -v fo="$funcs_out" -v vo="$vt_out" '
            $4 ~ /^Aquamarine::/ {
                line = $0
                sub(/^[^ ]+ +[^ ]+ +[^ ]+ +/, "", line)
                print line > fo
            }
            $4 == "vtable" && $5 == "for" && $6 ~ /^Aquamarine::/ {
                print $6, $2 > vo
                if ($6 == "Aquamarine::IOutput") output = 1
            }
            END { if (!output) exit 1 }
        ' || return 1
        LC_ALL=C sort -u "$funcs_out" -o "$funcs_out"
        LC_ALL=C sort -u "$vt_out" -o "$vt_out"
    }

    extract_abi "$system_lib" "$tmp/sys.funcs" "$tmp/sys.vt" || return 1
    extract_abi "$portal_lib" "$tmp/our.funcs" "$tmp/our.vt" || return 1

    missing=$(LC_ALL=C comm -23 "$tmp/sys.funcs" "$tmp/our.funcs")
    if [[ -n $missing ]]; then
        echo "hyprland-check: missing Aquamarine symbol: ${missing%%$'\n'*}" >&2
        return 1
    fi

    awk '
        NR == FNR { provided[$1] = strtonum("0x" $2); next }
        {
            req = strtonum("0x" $2)
            if (!($1 in provided) || provided[$1] < req) {
                printf("hyprland-check: incompatible vtable for %s (need 0x%x, have 0x%x)\n", $1, req, ($1 in provided ? provided[$1] : 0)) > "/dev/stderr"
                bad = 1
            }
        }
        END { exit bad }
    ' "$tmp/our.vt" "$tmp/sys.vt"
)

hyprland_can_run() {
    local ldd_out
    if [ "${1:-}" != --check-libraries ] && [ -z "${ANLAND_SOCKET:-}" ]; then
        echo 'hyprland-check: ANLAND_SOCKET is unset (GPU mode required)' >&2
        return 1
    fi
    for file in /usr/bin/start-hyprland "$compositor" "$entry_lua"; do
        [ -e "$file" ] || { echo "hyprland-check: $file is missing" >&2; return 1; }
    done
    if [ ! -r "$anland_lib" ]; then
        echo 'hyprland-check: Portal Anland Aquamarine library missing' >&2
        return 1
    fi
    if ! ldd_out=$(LD_LIBRARY_PATH="$anland_dir" ldd "$compositor" 2>&1) ||
        ! grep -Fq "libaquamarine.so.15 => $anland_lib" <<< "$ldd_out" ||
        grep -q 'not found' <<< "$ldd_out"; then
        echo 'hyprland-check: Hyprland no longer matches Portal Aquamarine (libaquamarine.so.15)' >&2
        grep -E 'not found|undefined symbol' <<< "$ldd_out" >&2
        return 1
    fi
    if ! ldd_out=$(LD_LIBRARY_PATH="$anland_dir" ldd -r "$anland_lib" 2>&1) ||
        grep -Eq 'not found|undefined symbol' <<< "$ldd_out"; then
        echo 'hyprland-check: Portal Aquamarine no longer loads against this Arch system' >&2
        return 1
    fi
    if [ -r /usr/lib/libaquamarine.so.15 ]; then
        aquamarine_abi_ok /usr/lib/libaquamarine.so.15 "$anland_lib" || return 1
    fi
}

# First setup verifies the ABI before the Android display socket exists.
if [ "${1:-}" = "--check-libraries" ]; then
    hyprland_can_run "$1"
    exit $?
fi

. "$portal/portal-hyprland-kept.sh"
hyprland_choose hyprland_can_run || exit 1
[ "${1:-}" != "--check" ] || exit 0

shell_choice=''
if [ -r "$shell_state" ]; then
    shell_choice=$(tr -d ' \t\r\n' < "$shell_state" 2>/dev/null || true)
fi

# System environment defaults first, then Portal's Wayland IME defaults so
# Android's soft keyboard owns text-input, then user environment overrides.
. "$portal/portal-environment.sh"
portal_environment_d /usr/lib/environment.d /usr/local/lib/environment.d /etc/environment.d
export QT_IM_MODULE=wayland QT_IM_MODULES=wayland
unset INPUT_METHOD SDL_IM_MODULE XMODIFIERS
export QT_AUTO_SCREEN_SCALE_FACTOR=1 QT_SCALE_FACTOR_ROUNDING_POLICY=PassThrough
# X11 stays as the fallback for programs built without Wayland.
export GDK_BACKEND="wayland,x11,*" SDL_VIDEODRIVER="wayland,x11" CLUTTER_BACKEND=wayland
portal_environment_d "${XDG_CONFIG_HOME:-$HOME/.config}/environment.d"

export XDG_CURRENT_DESKTOP=Hyprland XDG_SESSION_DESKTOP=Hyprland DESKTOP_SESSION=hyprland
export XDG_SESSION_TYPE=wayland
export PORTAL_DESKTOP_SHELL="$shell_choice"
# Share one terminal choice across shell shortcuts and the touch launcher.
# Respect environment.d, then the desktop preference, then the base console.
if [[ -z ${TERMINAL:-} ]]; then
    if command -v xdg-terminal-exec >/dev/null; then
        export TERMINAL=xdg-terminal-exec
    else
        export TERMINAL=foot
    fi
fi
# No systemd user manager in the guest.
export HYPRLAND_NO_SD_VARS=1 HYPRLAND_NO_SD_NOTIFY=1 HYPRLAND_NO_SD_TARGET=1
if [ -x /usr/bin/startplasma-wayland ]; then
    export QT_QPA_PLATFORMTHEME="${QT_QPA_PLATFORMTHEME:-kde}"
    export XDG_MENU_PREFIX="${XDG_MENU_PREFIX:-plasma-}"
    # See localdesktop-startplasma.sh: no GL context just to look for a GPU.
    export XDG_CONFIG_DIRS="${XDG_CONFIG_DIRS:-/etc/xdg}:/usr/local/share/portal/gpu-config"
elif [ -r /usr/lib/qt6/plugins/platformthemes/libqgtk3.so ]; then
    # The KDE platform theme depends on the full Plasma session. Use Qt's
    # GTK palette bridge on standalone Hyprland, respecting user overrides.
    export QT_QPA_PLATFORMTHEME="${QT_QPA_PLATFORMTHEME:-gtk3}"
fi
unset SESSION_MANAGER WAYLAND_SOCKET WAYLAND_DISPLAY

# Direct Anland rendering via Portal's private Aquamarine backend.
export AQ_ANLAND=1
export LD_LIBRARY_PATH="$anland_dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export PATH="$portal/hypr-bin:$PATH"
if [[ $shell_choice == caelestia-hypr ]]; then
    # Android owns device lock and suspend. The guest has no login password
    # or power management service. Keep user edits on subsequent starts.
    mkdir -p "$HOME/.config/caelestia" "$HOME/.local/state/caelestia"
    settings=$HOME/.config/caelestia/shell.json
    # Caelestia for KDE keeps its settings in the same file, without idle keys.
    python3 - "$settings" <<'PY' || echo 'Portal could not configure Caelestia idle actions' >&2
import json, os, sys, tempfile
path = os.path.realpath(sys.argv[1])
try:
    with open(path, encoding="utf-8") as current:
        settings = json.load(current)
    mode = os.stat(path).st_mode & 0o777
except FileNotFoundError:
    settings, mode = {}, 0o644
idle = settings.setdefault("general", {}).setdefault("idle", {})
if "timeouts" not in idle:
    idle["timeouts"] = []
    idle.setdefault("lockBeforeSleep", False)
    fd, temporary = tempfile.mkstemp(dir=os.path.dirname(path), prefix=".shell.json.")
    with os.fdopen(fd, "w", encoding="utf-8") as out:
        json.dump(settings, out, indent=4, ensure_ascii=False)
        out.write("\n")
    os.chmod(temporary, mode)
    os.replace(temporary, path)
PY
    prefix=/opt/caelestia-hypr
    export PATH="$prefix/bin:$PATH"
    export QML_IMPORT_PATH="$prefix/qml${QML_IMPORT_PATH:+:$QML_IMPORT_PATH}"
    export CAELESTIA_LIB_DIR="$prefix/lib/caelestia"
    export XDG_CONFIG_DIRS="$prefix:${XDG_CONFIG_DIRS:-/etc/xdg}"
fi

# Resolve and persist display scale:
# 1. During first-run setup, honor the install plan's requested scale.
# 2. When switching an existing Arch workspace from Plasma/KWin, adopt its
#    saved KWin output scale so UI density stays consistent.
# 3. Otherwise derive a sensible default from Android's reported screen density.
scale_file=$HOME/.local/state/portal/hyprland-scale
plan=/var/lib/localdesktop/initial-setup-plan-v2
mkdir -p "${scale_file%/*}"
if [[ -r $plan && ! -e /.portal-runtime-complete ]]; then
    awk -F= '$1=="scale" && $2 ~ /^[0-9]+([.][0-9]+)?$/ {print int($2*120+0.5)/120; exit}' "$plan" > "$scale_file"
elif [[ ! -s $scale_file ]]; then
    if [[ -r $HOME/.config/kwinoutputconfig.json ]] && command -v python3 >/dev/null 2>&1; then
        python3 - "$HOME/.config/kwinoutputconfig.json" > "$scale_file" 2>/dev/null <<'PY' || true
import json, sys
try:
    data = json.load(open(sys.argv[1], encoding="utf-8"))
except Exception:
    sys.exit(0)
for entry in data if isinstance(data, list) else []:
    if isinstance(entry, dict) and entry.get("name") == "outputs":
        for out in entry.get("data", []):
            if isinstance(out, dict):
                s = out.get("scale")
                if isinstance(s, (int, float)) and 0.5 <= s <= 5.0:
                    print(f"{round(s * 120) / 120:.12g}")
                    sys.exit(0)
PY
    fi
    if [[ ! -s $scale_file && -r /tmp/localdesktop-output ]]; then
        awk -F= '$1=="LOCALDESKTOP_OUTPUT_DENSITY" {print int($2*0.6+0.5)/120}' /tmp/localdesktop-output > "$scale_file" 2>/dev/null || true
    fi
fi
export PORTAL_DESKTOP_SCALE=$(cat "$scale_file" 2>/dev/null || true)
rm -f "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"/portal-{hyprland-scale,apps-asleep}
# Resume at the scale of the screen the last session ended on.
if [[ ! -r $plan || -e /.portal-runtime-complete ]]; then
    remembered=$(HYPRLAND_INSTANCE_SIGNATURE=start /usr/local/bin/localdesktop-output-scale --remembered 2>/dev/null || true)
    [[ -z $remembered ]] || PORTAL_DESKTOP_SCALE=$remembered
fi

# Fresh user unit state for each session.
rm -rf "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/portal-systemd"

hyprland_kept_note
exec "${hyprland_kept:+$kept_dir/copy/bin/}start-hyprland" --path "$compositor" -- -c "$entry_lua"
