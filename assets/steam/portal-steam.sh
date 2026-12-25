#!/bin/sh
# Managed by Portal: starts Valve's native ARM64 Steam client.
#
# The client lives in the user's Steam root and keeps itself updated from
# Valve's linuxarm64 channel. Portal only seeds it (the manifest's own
# bootstrapper is the i386 stub) and restarts it when an update asks to,
# which is what steam.sh does on x86.

STEAM_ROOT="${PORTAL_STEAM_ROOT:-$HOME/.local/share/Steam}"
CLIENT="$STEAM_ROOT/steamrtarm64/steam"
BOOTSTRAP=/usr/local/lib/portal/steam/portal-steam-bootstrap.py

notify() {
    if command -v zenity >/dev/null 2>&1; then
        zenity --error --title=Steam --width=420 --text="$1" 2>/dev/null
    else
        echo "Steam: $1" >&2
    fi
}

if [ ! -x "$CLIENT" ]; then
    mkdir -p "$STEAM_ROOT" "$HOME/.steam" || exit 1
    # Another launch is downloading already, with its progress on screen.
    exec 8>>"$HOME/.steam/portal-download.lock"
    flock -n 8 || exit 0
    if command -v zenity >/dev/null 2>&1; then
        python3 "$BOOTSTRAP" --root "$STEAM_ROOT" 2>"$STEAM_ROOT/portal-bootstrap.log" |
            awk '/^PROGRESS/ { if ($3 > 0) printf "%d\n", $2 * 100 / $3; fflush() }' |
            zenity --progress --auto-close --no-cancel --title=Steam \
                --text="Downloading Steam for ARM64…" --width=420 2>/dev/null
    else
        python3 "$BOOTSTRAP" --root "$STEAM_ROOT" >/dev/null 2>"$STEAM_ROOT/portal-bootstrap.log"
    fi
    if [ ! -x "$CLIENT" ]; then
        notify "Steam could not be downloaded. Check the connection and try again.\n\n$(tail -n 3 "$STEAM_ROOT/portal-bootstrap.log" 2>/dev/null)"
        exit 1
    fi
    exec 8>&-
fi

# The paths Steam, games and tools expect (steam.sh creates the same links).
steam_link() {
    [ -L "$2" ] || [ ! -e "$2" ] || return 0
    [ "$(readlink "$2")" = "$1" ] || ln -sfn "$1" "$2"
}
mkdir -p "$HOME/.steam"
for link in steam root; do
    steam_link "$STEAM_ROOT" "$HOME/.steam/$link"
done
# Steam starts games through sdkarm64/steam-launch-wrapper. Games load
# Steamworks from sdk64 or sdk32 and the overlay from bin64 or bin32.
# The ARM64 client uses the same x86 binary aliases as Valve's steam.sh.
for pair in sdkarm64:linuxarm64 sdk64:linux64 sdk32:linux32 \
    bin64:ubuntu12_64 bin32:ubuntu12_32; do
    steam_link "$STEAM_ROOT/${pair#*:}" "$HOME/.steam/${pair%%:*}"
done
steam_link "$HOME/.steam/bin32" "$HOME/.steam/bin"
# Older Steamworks clients use these aliases. The client writes steam.pid,
# including while another launcher forwards a steam:// URL to it.
steam_link "$HOME/.steam/sdk32/steam" "$HOME/.steampath"
steam_link "$HOME/.steam/steam.pid" "$HOME/.steampid"

# First start: enable Steam Play for every Windows title with Portal's
# Proton tool. Steam owns config.vdf afterwards; a user's choice is kept.
if [ ! -e "$STEAM_ROOT/config/config.vdf" ]; then
    mkdir -p "$STEAM_ROOT/config"
    cat > "$STEAM_ROOT/config/config.vdf" <<'VDF'
"InstallConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"CompatToolMapping"
				{
					"0"
					{
						"name"		"portal-proton-arm64"
						"config"		""
						"priority"		"75"
					}
				}
			}
		}
	}
}
VDF
fi

# Steam's update window dlopens the unversioned libGLX.so, which only
# libglvnd-dev provides. Without it the updater falls back to console
# output and the ~660 MB first-run update runs with no window at all.
portal_lib="$HOME/.steam/portal-lib"
glx=/usr/lib/aarch64-linux-gnu/libGLX.so.0
[ -e "$glx" ] || glx=/usr/lib/libGLX.so.0
if [ -e "$glx" ] && [ "$(readlink "$portal_lib/libGLX.so")" != "$glx" ]; then
    mkdir -p "$portal_lib" && ln -sfn "$glx" "$portal_lib/libGLX.so"
fi
# Steam's tray icon needs the GTK2 libappindicator.so.1, which Debian no
# longer ships; Portal's stand-in draws it as a GTK2 tray icon instead.
indicator=/usr/local/lib/portal/steam/portal-appindicator.so
if [ -e "$indicator" ] && [ "$(readlink "$portal_lib/libappindicator.so.1")" != "$indicator" ]; then
    mkdir -p "$portal_lib" && ln -sfn "$indicator" "$portal_lib/libappindicator.so.1"
fi

# Steam's title bar only drags once its draggable regions are cut out of
# CEF's input shape, which this webhelper build never does; the preload turns
# that on and starts the same window move for a finger (see its C source).
touchdrag=/usr/local/lib/portal/steam/portal-sdl-touchdrag.so
case ":$LD_PRELOAD:" in
    *":$touchdrag:"*) ;;
    *) [ -f "$touchdrag" ] && export LD_PRELOAD="${LD_PRELOAD:+$LD_PRELOAD:}$touchdrag" ;;
esac

# The launcher below maps games Steam knows about at startup. A game
# installed later still needs Portal's Linux runtime on its first Play.
native_launch=/usr/local/lib/portal/steam/portal-steam-native.so
case ":$LD_PRELOAD:" in
    *":$native_launch:"*) ;;
    *) [ -f "$native_launch" ] && export LD_PRELOAD="${LD_PRELOAD:+$LD_PRELOAD:}$native_launch" ;;
esac

# Keep Portal's private KGSL Mesa/Turnip overlay active on distros that stage
# graphics outside /usr/lib (Omarchy) even if Steam was started from a clean env.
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

# Steam opens folders, links and other system programs with these two, as set
# by Valve's steam.sh. Without them such a program loads Steam's older bundled
# libraries and can fail to start.
export SYSTEM_PATH="$PATH"
export SYSTEM_LD_LIBRARY_PATH="${LD_LIBRARY_PATH-}"

export STEAM_RUNTIME_ROOT="$STEAM_ROOT/steamrtarm64"
export LD_LIBRARY_PATH="$STEAM_ROOT/steamrtarm64:$STEAM_ROOT/steamrtarm64/libs:$portal_lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
# Wine esync wants many descriptors; Android caps the hard limit at 32768.
ulimit -n "$(ulimit -Hn)" 2>/dev/null
# Steam selects its own scale through Xwayland. An explicitly supplied
# STEAM_FORCE_DESKTOPUI_SCALING remains inherited, as on a native desktop.

cd "$STEAM_ROOT" || exit 1

# One launcher owns the client. Steam's own single-instance check misses
# two clients starting at once (a double tap on a desktop icon), and the
# pair then fight over steamwebhelper. A later launch waits for the owner's
# client to come up, then hands its arguments over (steam://, -shutdown).
lock="$HOME/.steam/portal-launcher.lock"
exec 9>>"$lock"
if ! flock -n 9; then
    owner=0
    while :; do
        age=$(( $(date +%s) - $(stat -c %Y "$lock" 2>/dev/null || echo 0) ))
        [ "$age" -ge 20 ] && break
        sleep 1
        if flock -n 9; then owner=1; break; fi
    done
    if [ "$owner" -eq 0 ]; then
        exec 9>&-
        exec "$CLIENT" "$@"
    fi
fi
touch "$lock"

# Has Steam fetch Proton, and sends x86 Linux games through Portal's Box64
# tool rather than Valve's FEX + Steam Linux Runtime chain, which cannot
# start here.
compat=/usr/local/lib/portal/steam/portal-steam-compat.py
python3 "$compat" "$STEAM_ROOT" 2>/dev/null

# A Windows game started before Proton has arrived leaves its ID here (see
# portal-proton) and exits; this waits for Proton and starts it again. The
# pipe stays open for writing too, so leaving an ID never has to wait.
play_later="$HOME/.steam/portal-play-later"
play_reader=
rm -f "$play_later"
if mkfifo -m 600 "$play_later" 2>/dev/null; then
    (
        exec 9>&-
        exec 7<>"$play_later"
        while IFS= read -r game <&7; do
            python3 "$compat" --play-when-ready "$STEAM_ROOT" "$game" <&7
        done
    ) &
    play_reader=$!
fi

while :; do
    "$CLIENT" "$@"
    status=$?
    # 42: an update was installed and the client asks to be restarted.
    [ "$status" -eq 42 ] || break
done
[ -z "$play_reader" ] || kill "$play_reader" 2>/dev/null
rm -f "$play_later"
exit "$status"
