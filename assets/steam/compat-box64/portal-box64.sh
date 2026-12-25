#!/bin/sh
# Managed by Portal: runs x86-64 Linux games with Box64.
#
# On ARM64 Steam maps native Linux titles to Steam Linux Runtime and slots
# Valve's FEX tool under it. That chain needs SteamOS's x86 rootfs and
# container, which don't work here, so the game exits at once. This tool drops those layers and runs the game's own binary
# through Box64, which calls the guest's native GL, Vulkan, SDL and ALSA.
#
# Per-game launch options (Properties > General > Launch Options):
#   PORTAL_BOX64=/path/to/box64 %command%   use a specific Box64 build

# Steam drops a game's output; keep the last run's for diagnosis.
log="${TMPDIR:-/tmp}/portal-box64-${SteamAppId:-game}.log"
exec >"$log" 2>&1 </dev/null
echo "portal-box64: $*"

# Settings from Portal's game panel: this game's own file, else the shared
# one (KEY=value lines). A variable already set, by the game's launch
# options for one, wins.
portal_settings=/usr/local/lib/portal/settings
for portal_conf in "$portal_settings/app-${STEAM_COMPAT_APP_ID:-${SteamAppId:-0}}.conf" "$portal_settings/game.conf"; do
    [ -r "$portal_conf" ] || continue
    while IFS='=' read -r key value; do
        case "$key" in
            PORTAL_*|FEX_*) ;;
            *) continue ;;
        esac
        case "$key" in *[!A-Za-z0-9_]*) continue ;; esac
        eval "[ -n \"\${$key+set}\" ]" || export "$key=$value"
    done < "$portal_conf"
    break
done
unset portal_settings portal_conf key value

verb="$1"
[ "$#" -gt 0 ] && shift
[ "$1" = "--" ] && shift

message() {
    if command -v zenity >/dev/null 2>&1; then
        zenity --error --title="Portal Box64" --width=460 --text="$1" 2>/dev/null
    fi
    echo "portal-box64: $1" >&2
}

# Drop Steam's runtime and emulator layers: each is "<entry point> ... --".
# Remember which Steam Linux Runtime the game asked for (sniper, soldier).
runtime=
while [ "$#" -gt 0 ]; do
    case "$1" in
        */SteamLinuxRuntime_*/_v2-entry-point)
            runtime=${1%/_v2-entry-point}
            runtime=${runtime##*/SteamLinuxRuntime_}
            while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
            [ "$#" -gt 0 ] && shift
            ;;
        */_v2-entry-point|*/scout-on-soldier-entry-point-v2|*/fex-compat-tool|*/SteamLinuxRuntime*/run|*/run-in-*)
            while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
            [ "$#" -gt 0 ] && shift
            ;;
        *) break ;;
    esac
done

if [ "$#" -eq 0 ]; then
    message "Steam gave no game command to run."
    exit 1
fi

# Steam's ARM64 client libraries are not the game's.
if [ -n "$LD_LIBRARY_PATH" ]; then
    LD_LIBRARY_PATH=$(printf '%s' "$LD_LIBRARY_PATH" | tr ':' '\n' | grep -v -e '/steamrtarm64' -e '/ubuntu12_32' -e '/linuxarm64' | paste -sd: -)
    [ -n "$LD_LIBRARY_PATH" ] && export LD_LIBRARY_PATH || unset LD_LIBRARY_PATH
fi

# Keep Portal's private KGSL Mesa/Turnip overlay active on distros that stage
# graphics outside /usr/lib (Omarchy) even if Steam stripped LD_LIBRARY_PATH.
portal_gpu="${PORTAL_GPU_OVERLAY:-/usr/local/lib/portal/gpu/current}"
if [ -d "$portal_gpu/usr/lib" ]; then
    case ":${LD_LIBRARY_PATH:-}:" in
        *":$portal_gpu/usr/lib:"*) ;;
        *) export LD_LIBRARY_PATH="$portal_gpu/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;;
    esac
    : "${LIBGL_DRIVERS_PATH:=$portal_gpu/usr/lib/dri}"
    : "${GBM_BACKENDS_PATH:=$portal_gpu/usr/lib/gbm}"
    : "${LIBVA_DRIVERS_PATH:=$portal_gpu/usr/lib/dri}"
    : "${__EGL_VENDOR_LIBRARY_FILENAMES:=$portal_gpu/usr/share/glvnd/egl_vendor.d/50_mesa.json}"
    if [ -z "${VK_DRIVER_FILES:-}" ]; then
        for icd in "$portal_gpu"/usr/share/vulkan/icd.d/freedreno_icd.*.json; do
            [ -f "$icd" ] && VK_DRIVER_FILES="$icd" && break
        done
    fi
    export LIBGL_DRIVERS_PATH GBM_BACKENDS_PATH LIBVA_DRIVERS_PATH __EGL_VENDOR_LIBRARY_FILENAMES VK_DRIVER_FILES
fi
unset portal_gpu icd
# Games bundle SDL builds that read SDL_VIDEODRIVER as one driver name and
# fail on Portal's "wayland,x11" list; Xwayland suits every one of them.
export SDL_VIDEODRIVER="${PORTAL_SDL_VIDEODRIVER:-x11}"
# Older bundled SDL builds ignore SDL_JOYSTICK_DISABLE_UDEV. Give them the
# virtual pads directly. Newer SDL can still discover pads that arrive later.
if [ -z "${SDL_JOYSTICK_DEVICE+x}" ]; then
    pads=
    for device in /dev/input/event*; do
        [ -L "$device" ] && [ -c "$device" ] || continue
        pads="${pads:+$pads:}$device"
    done
    [ -z "$pads" ] || export SDL_JOYSTICK_DEVICE="$pads"
fi
ulimit -n "$(ulimit -Hn)" 2>/dev/null
export MESA_SHADER_CACHE_MAX_SIZE="${MESA_SHADER_CACHE_MAX_SIZE:-4G}"

# Every Portal system has its own Box64. Older ones kept it beside this tool.
box64="${PORTAL_BOX64:-/usr/local/lib/portal/box64/box64}"
if [ -z "$PORTAL_BOX64" ] && [ ! -x "$box64" ]; then
    box64="${0%/*}/box64"
    [ -x "$box64" ] || box64=$(command -v box64)
fi

# The ELF class and machine of a file: x86_64, i386, aarch64 or empty.
elf_kind() {
    [ -f "$1" ] || return
    head=$(od -A n -t x1 -N 20 "$1" 2>/dev/null | tr -d ' \n')
    case "$head" in
        7f454c46*) ;;
        *) return ;;
    esac
    case "$(printf '%s' "$head" | cut -c37-40)" in
        3e00) echo x86_64 ;;
        0300) echo i386 ;;
        b700) echo aarch64 ;;
    esac
}

# The game binary is the first argument that names an ELF file; anything
# before it (a launch-option wrapper such as gamemoderun) runs as is.
index=0
target=
for arg in "$@"; do
    index=$((index + 1))
    kind=$(elf_kind "$arg")
    if [ -n "$kind" ]; then
        target="$arg"
        break
    fi
done

# Steam can pass renderers for all three architectures in LD_PRELOAD,
# sometimes glued to the preceding Portal shim. Native and emulated
# renderers in the same Box64 process compete for Steam's overlay IPC.
repair_preload() {
    preload=
    overlay=
    while IFS= read -r lib; do
        [ -n "$lib" ] && [ -f "$lib" ] || continue
        case "$lib" in
            */portal-sdl-touchdrag.so|*/portal-steam-native.so|*/qt-anim-rate.so|*/qt-input-coalesce.so)
                continue ;;
            */gameoverlayrenderer.so)
                case "$(elf_kind "$lib"):$kind" in
                    aarch64:aarch64) ;;
                    x86_64:x86_64|x86_64:) overlay="${overlay:-$lib}"; continue ;;
                    *) continue ;;
                esac
                ;;
        esac
        preload="${preload:+$preload:}$lib"
    done <<EOF
$(printf '%s\n' "$LD_PRELOAD" | sed 's#\.so/#.so:/#g' | tr ' :' '\n\n')
EOF
    [ -n "$preload" ] && export LD_PRELOAD="$preload" || unset LD_PRELOAD
    if [ -n "$overlay" ]; then
        case "$BOX64_LD_PRELOAD:" in
            */gameoverlayrenderer.so:*) ;;
            *) export BOX64_LD_PRELOAD="${BOX64_LD_PRELOAD:+$BOX64_LD_PRELOAD:}$overlay" ;;
        esac
    fi
}
repair_preload

# Games built for a Steam Linux Runtime check that they run inside its
# container (Source games' launch scripts: VERSION_CODENAME=sniper in
# /etc/os-release). Portal runs them on Debian instead, so give the game's
# process tree that runtime's identity through a bwrap overlay of
# os-release; everything else is the guest's own tree.
#
# Once Portal has mapped a game to this tool, Steam no longer says which
# runtime it wanted. Only launch scripts look, and Valve's want sniper.
[ -n "$runtime$kind" ] || runtime=sniper
case "$runtime" in
    sniper|soldier|medic|steamrt[0-9]*)
        if command -v bwrap >/dev/null 2>&1; then
            osr="${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}/portal-os-release-$runtime"
            osr_src=/usr/lib/os-release
            [ -r "$osr_src" ] || osr_src=/etc/os-release
            {
                grep -v -e '^ID=' -e '^VERSION_CODENAME=' -e '^ID_LIKE=' "$osr_src" 2>/dev/null || true
                echo "ID=steamrt"
                echo "ID_LIKE=debian"
                echo "VERSION_CODENAME=$runtime"
            } > "$osr.tmp" && mv "$osr.tmp" "$osr"
            if [ ! -L /etc/os-release ] && [ -f /etc/os-release ]; then
                set -- bwrap --bind / / --dev-bind /dev /dev --ro-bind "$osr" /usr/lib/os-release --ro-bind "$osr" /etc/os-release -- "$@"
                index=$((index + 14))
            else
                set -- bwrap --bind / / --dev-bind /dev /dev --ro-bind "$osr" /usr/lib/os-release -- "$@"
                index=$((index + 11))
            fi
        fi
        ;;
esac

case "$kind" in
    aarch64|"")
        # Native ARM64 build, or a script: run unchanged (tawcroot hands an
        # x86-64 binary the script starts to Box64, as binfmt_misc would).
        exec "$@"
        ;;
    i386)
        # portal-steam-compat gives such a game to Proton at Steam's next start.
        message "This game's Linux version is 32-bit, which cannot run here. Its Windows version can.\n\nClose Steam from its menu and open it again. Portal then switches the game over and Steam downloads what it needs."
        exit 1
        ;;
esac

if [ -z "$box64" ] || [ ! -x "$box64" ]; then
    message "Box64 is not installed. Remove and reinstall Steam from Portal's Apps panel to add it."
    exit 1
fi

# Rebuild the argument list with box64 in front of the game binary.
count=0
for arg in "$@"; do
    count=$((count + 1))
    if [ "$count" -eq "$index" ]; then
        set -- "$@" "$box64" "$arg"
    else
        set -- "$@" "$arg"
    fi
done
shift "$count"

exec "$@"
