#!/bin/sh
# Managed by Portal: runs Windows games with Valve's Proton for ARM64.
#
# Proton 11 ARM64 is Wine built as ARM64EC with FEX inside it, so Wine,
# DXVK and VKD3D-Proton run natively on Turnip and only the game's own x86
# code is translated. Valve's stock tool wraps Proton in pressure-vessel (a
# bwrap container of Steam Linux Runtime 4); under PRoot every container
# mount and path lookup costs a ptrace stop, so this tool runs the same
# Proton build directly on Portal's Debian guest instead. The stock
# "Proton (ARM64)" stays selectable per game.
#
# Per-game launch options (Properties > General > Launch Options):
#   PORTAL_PROTON=/path/to/proton %command%   use a specific Proton build
#   PORTAL_PROTON=stable %command%            newest stable Proton (ARM64)
#                                             instead of Experimental
#   PORTAL_WOW64=box64 %command%              32-bit games through Box64's
#                                             WoW64 backend instead of FEX
#   PORTAL_VRAM_MB=6144 %command%             video memory games are told
#                                             they have (default 4096)
#   PORTAL_WINE_DPI=192|off %command%         Windows DPI (LogPixels) for
#                                             unscaled XWayland (default: auto)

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

STEAM_ROOT="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.local/share/Steam}"

message() {
    if command -v zenity >/dev/null 2>&1; then
        zenity --error --title="Portal Proton" --width=460 --text="$1" 2>/dev/null
    fi
    echo "portal-proton: $1" >&2
}

# Every Steam library folder, the main one first.
library_folders() {
    echo "$STEAM_ROOT"
    vdf="$STEAM_ROOT/steamapps/libraryfolders.vdf"
    [ -r "$vdf" ] && sed -n 's/^[[:space:]]*"path"[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' "$vdf"
}

# Proton Experimental (ARM64) carries the newest FEX, DXVK and VKD3D-Proton
# (FEX's JIT disk cache needs FEX-2609 or later; Proton 11.0-2 ships older),
# so it wins when installed (Steam updates it like any other tool).
# Otherwise, or with PORTAL_PROTON=stable, the newest stable one.
find_proton() {
    library_folders | while IFS= read -r library; do
        for proton in "$library"/steamapps/common/Proton*ARM64*/proton \
                      "$library"/steamapps/common/Proton*arm64*/proton; do
            [ -f "$proton" ] || continue
            case "$proton" in
                *Experimental*) [ "$1" = stable ] || echo "1 $proton" ;;
                *) echo "0 $proton" ;;
            esac
        done
    done | sort -uV | tail -n 1 | cut -d' ' -f2-
}

case "$PORTAL_PROTON" in
    ""|experimental) proton=$(find_proton) ;;
    stable) proton=$(find_proton stable) ;;
    *) proton="$PORTAL_PROTON" ;;
esac
if [ -z "$proton" ] || [ ! -f "$proton" ]; then
    # Steam probes Direct3D hardware via d3ddriverquery on first login;
    # exit quietly rather than interrupting sign-in with a missing-Proton popup.
    case "$1" in
        *d3ddriverquery*) exit 1 ;;
    esac
    case "$PORTAL_PROTON" in
        ""|experimental)
            # Portal queues Proton at Steam's first start, but a small game
            # can finish downloading first. Steam pauses downloads while a
            # game runs, so leave the game's ID with the launcher, which
            # starts it once Proton is there, and exit.
            play_later="$HOME/.steam/portal-play-later"
            if [ -p "$play_later" ] && timeout 5 sh -c 'printf "%s\n" "$1" >"$2"' sh \
                "${SteamGameId:-${STEAM_COMPAT_APP_ID:-$SteamAppId}}" "$play_later"; then
                exit 0
            fi
            steam steam://install/4628740 >/dev/null 2>&1 &
            message "Proton for ARM64 is not installed yet. Portal opened Steam's install dialog for \"Proton 11.0 (ARM64)\".\n\nInstall it, then start the game again once the download finishes." ;;
        stable)
            message "No stable Proton for ARM64 is installed.\n\nIn Steam, open Library, show Tools, and install \"Proton 11.0 (ARM64)\". Or choose Newest for Proton in Portal's game panel (and drop PORTAL_PROTON=stable from the game's launch options, if it is there)." ;;
        *)
            message "PORTAL_PROTON is set to a Proton that does not exist:\n$PORTAL_PROTON\n\nCorrect or remove it in the game's launch options." ;;
    esac
    exit 1
fi

# Steam's own runtime libraries are for the client, not for Wine.
if [ -n "$LD_LIBRARY_PATH" ]; then
    LD_LIBRARY_PATH=$(printf '%s' "$LD_LIBRARY_PATH" | tr ':' '\n' | grep -v '/steamrtarm64' | paste -sd: -)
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

# Steam prepends its overlay to LD_PRELOAD without a separator, which
# swallows Portal's drmshim.so (the GPU render-node shim). Split the glued
# entries, drop desktop/client-only shims that do not belong inside Wine or
# anti-cheat processes, and keep only libraries that exist.
repair_preload() {
    preload=$(printf '%s\n' "$LD_PRELOAD" | sed 's#\.so/#.so:/#g' | tr ' :' '\n\n' |
        while IFS= read -r lib; do
            [ -n "$lib" ] && [ -f "$lib" ] || continue
            case "$lib" in
                */portal-sdl-touchdrag.so|*/portal-steam-native.so|*/qt-anim-rate.so|*/qt-input-coalesce.so)
                    continue ;;
            esac
            echo "$lib"
        done | paste -sd: -)
    [ -n "$preload" ] && export LD_PRELOAD="$preload" || unset LD_PRELOAD
}
repair_preload

# Wine relocates DLL pages in a private file mapping and then makes them
# executable, which needs SELinux execmod; Android denies it to apps. This
# preload moves such pages to anonymous memory first (portal-execmod.c).
execmod=/usr/local/lib/portal/steam/portal-execmod.so
[ -f "$execmod" ] && export LD_PRELOAD="$execmod${LD_PRELOAD:+:$LD_PRELOAD}"

# Linux desktop sessions (such as Omarchy) may export POSIX .NET paths; clear
# them before Wine forwards them into Windows .NET runtimes while keeping any
# Windows path a user set explicitly.
for dotnet_var in DOTNET_ROOT DOTNET_BUNDLE_EXTRACT_BASE_DIR DOTNET_TOOLS_PATH; do
    eval "case \"\${$dotnet_var:-}\" in /*) unset $dotnet_var ;; esac"
done
unset dotnet_var

# .NET CoreCLR's default W^X JIT double-maps a shared memfd as separate RX and
# RW views, which triggers an infinite fault spin under Wine ARM64EC + FEX
# before any window opens. Single-mapped RWX JIT pages avoid the spin while
# honoring explicit user overrides.
export DOTNET_EnableWriteXorExecute="${DOTNET_EnableWriteXorExecute:-0}"
export COMPlus_EnableWriteXorExecute="${COMPlus_EnableWriteXorExecute:-0}"

# Report a SteamOS environment by default (without setting SteamDeck=1, which
# locks handheld graphics presets). SteamOS-aware launchers avoid broken
# Windows layered-transparency chrome under Wine X11, and SteamOS-whitelisted
# anti-cheats recognize Proton. Explicit SteamOS=0 / STEAMOS=0 overrides win.
if [ -z "${SteamOS+set}" ] && [ -z "${STEAMOS+set}" ]; then
    export SteamOS=1
fi

# Use Wine's ALSA driver when its default device is backed by PipeWire.
# This keeps both playback and capture in Portal's audio graph. The Wine
# PulseAudio driver can stall games while they open their audio devices.
if [ -r /etc/alsa/conf.d/99-pipewire-default.conf ] &&
   ! printf '%s\n' "$WINEDLLOVERRIDES" |
       grep -qiE '(^|[;,])[[:blank:]]*[*]?wine(pulse|alsa)(\.drv)?[[:blank:]]*[,=]'; then
    export WINEDLLOVERRIDES="winepulse.drv=d${WINEDLLOVERRIDES:+;$WINEDLLOVERRIDES}"
fi

# Wine's esync fallback needs many descriptors; fsync (futex_waitv) is
# available on Portal's Android kernels and is Proton's default.
ulimit -n "$(ulimit -Hn)" 2>/dev/null

# Turnip reports most of the shared system RAM as device-local memory, so
# DXVK tells games they have ~11 GB of VRAM and they fill it with texture
# caches (Trackmania: 6 GB), which swaps the whole tablet. Report a 4 GB
# GPU instead; a game's own DXVK_CONFIG launch option still wins.
export DXVK_CONFIG="dxgi.maxDeviceMemory = ${PORTAL_VRAM_MB:-4096}; dxgi.maxSharedMemory = ${PORTAL_VRAM_MB:-4096}${DXVK_CONFIG:+; $DXVK_CONFIG}"

# Keep compiled shaders between runs: Mesa's cache for Turnip pipelines and
# FEX's JIT cache for translated x86 code.
export MESA_SHADER_CACHE_MAX_SIZE="${MESA_SHADER_CACHE_MAX_SIZE:-4G}"
export FEX_DISKCACHE="${FEX_DISKCACHE:-1}"

# Frame-rate cap and FPS counter from Portal's game panel (or the
# PORTAL_FPS_LIMIT=N / PORTAL_HUD=1 launch options). A cap already in the
# game's own DXVK_CONFIG wins.
case "${PORTAL_FPS_LIMIT:-0}" in
    ''|0|*[!0-9]*) ;;
    *)
        case "$DXVK_CONFIG" in
            *maxFrameRate*) ;;
            *) export DXVK_CONFIG="$DXVK_CONFIG; dxgi.maxFrameRate = $PORTAL_FPS_LIMIT; d3d9.maxFrameRate = $PORTAL_FPS_LIMIT" ;;
        esac
        export VKD3D_FRAME_RATE="${VKD3D_FRAME_RATE:-$PORTAL_FPS_LIMIT}"
        ;;
esac
[ "$PORTAL_HUD" = 1 ] && export DXVK_HUD="${DXVK_HUD:-fps}"

# Ubisoft Connect's overlay inline-hooks the game's graphics DLLs with x86
# code; Proton ARM64's DXVK/dxgi are ARM64EC, so the hooked entry point
# raises SIGILL and the game reports "Corrupted installation (CODE 011)".
# Keep the overlay and upc's "enable the overlay" prompt (whose default
# answer turns it back on) off in this game's prefix. upc creates its
# settings on first start, after this runs, so seed them for every user as
# soon as the launcher is installed.
# Stopgap until FEX/Wine handle x86 hooks over ARM64EC code.
ubisoft_overlay_off() {
    [ -d "$1/pfx/drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher" ] || return 0
    for appdata in "$1"/pfx/drive_c/users/*/AppData/Local; do
        [ -d "$appdata" ] || continue
        case "$appdata" in */users/Public/*) continue ;; esac
        yaml="$appdata/Ubisoft Game Launcher/settings.yaml"
        if [ -f "$yaml" ]; then
            # upc writes CRLF line endings.
            awk '
                /^[^ ]/ { in_overlay = ($0 ~ /^overlay:\r?$/) }
                in_overlay && $0 ~ /^  (enabled|warning_enabled): true\r?$/ { sub(/true/, "false") }
                { print }
            ' "$yaml" > "$yaml.portal-tmp" && mv "$yaml.portal-tmp" "$yaml"
        else
            mkdir -p "${yaml%/*}" && printf 'overlay:\n  enabled: false\n  warning_enabled: false\n' > "$yaml"
        fi
    done
}
[ -n "$STEAM_COMPAT_DATA_PATH" ] && ubisoft_overlay_off "$STEAM_COMPAT_DATA_PATH"
unset appdata yaml

# Sync Wine's LogPixels DPI to match unscaled HiDPI XWayland displays (such as
# Hyprland with xwayland:force_zero_scaling=true or KWin with [Xwayland] Scale>1),
# capped so standard 1360x820 Windows launchers fit cleanly without clipping.
# Respects explicit PORTAL_WINE_DPI overrides (integer 96..480, or 0/off) and
# manual winecfg edits, and leaves compositor-scaled XWayland at 96 DPI.
sync_wine_dpi() {
    compat_data="$1"
    proton_bin="$2"
    proton_verb="$3"
    case "$proton_verb" in
        run|waitforexitandrun|runinprefix) ;;
        *) return 0 ;;
    esac
    case "${PORTAL_WINE_DPI:-}" in
        0|off|OFF|false|FALSE) return 0 ;;
    esac
    command -v python3 >/dev/null 2>&1 || return 0
    pfx="$compat_data/pfx"
    target_dpi=$(python3 - <<'PY' 2>/dev/null
import json, os, re, subprocess
from pathlib import Path

override = os.environ.get("PORTAL_WINE_DPI", "").strip()
if override:
    try:
        dpi = int(override)
        if 96 <= dpi <= 480:
            print(f"forced:{dpi}")
    except ValueError:
        pass
    raise SystemExit(0)

def compute_dpi(w, h, scale):
    if w <= 0 or h <= 0 or scale <= 1.05:
        return 96
    fit_scale = min(w / 1360.0, h / 820.0)
    eff_scale = min(scale, fit_scale)
    return max(96, min(288, int(eff_scale * 4.0) * 24))

# 1) Hyprland (Omarchy): only scale Wine when xwayland:force_zero_scaling is true.
if os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
    try:
        opt = subprocess.check_output(
            ["hyprctl", "getoption", "xwayland:force_zero_scaling"],
            text=True, stderr=subprocess.DEVNULL, timeout=3,
        )
        if re.search(r"\b(?:bool|int):\s*(?:false|0)\b", opt):
            print("auto:96")
            raise SystemExit(0)
        if re.search(r"\b(?:bool|int):\s*(?:true|1)\b", opt):
            mons = json.loads(subprocess.check_output(
                ["hyprctl", "monitors", "-j"],
                text=True, stderr=subprocess.DEVNULL, timeout=3,
            ))
            mon = next((m for m in mons if m.get("focused") and not m.get("disabled")), None)
            if mon is None:
                mon = next((m for m in mons if not m.get("disabled")), None)
            if mon:
                w = float(mon.get("width", 0))
                h = float(mon.get("height", 0))
                scale = float(mon.get("scale", 1.0))
                if int(mon.get("transform", 0)) % 2 == 1:
                    w, h = h, w
                print(f"auto:{compute_dpi(w, h, scale)}")
                raise SystemExit(0)
    except Exception:
        pass

# 2) KWin / KDE Plasma: [Xwayland] Scale > 1 means X11 apps scale themselves.
cfg_home = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
kwinrc = cfg_home / "kwinrc"
if kwinrc.is_file():
    xw_scale = 1.0
    in_xw = False
    try:
        for raw in kwinrc.read_text(encoding="utf-8", errors="ignore").splitlines():
            line = raw.strip()
            if line.startswith("[") and line.endswith("]"):
                in_xw = (line == "[Xwayland]")
            elif in_xw and line.startswith("Scale="):
                xw_scale = float(line.split("=", 1)[1].strip())
                break
    except Exception:
        xw_scale = 1.0
    if xw_scale <= 1.05:
        print("auto:96")
        raise SystemExit(0)
    w = h = 0.0
    try:
        xr = subprocess.check_output(["xrandr", "--current"], text=True, stderr=subprocess.DEVNULL, timeout=3)
        m = re.search(r"current\s+(\d+)\s*x\s*(\d+)", xr)
        if m:
            w, h = float(m.group(1)), float(m.group(2))
    except Exception:
        pass
    if w <= 0 or h <= 0:
        try:
            xd = subprocess.check_output(["xdpyinfo"], text=True, stderr=subprocess.DEVNULL, timeout=3)
            m = re.search(r"dimensions:\s*(\d+)x(\d+)\s+pixels", xd)
            if m:
                w, h = float(m.group(1)), float(m.group(2))
        except Exception:
            pass
    if w > 0 and h > 0:
        print(f"auto:{compute_dpi(w, h, xw_scale)}")
PY
    )
    [ -n "$target_dpi" ] || return 0
    dpi_mode="${target_dpi%%:*}"
    dpi_val="${target_dpi#*:}"

    # On first launch of a brand-new prefix when DPI > 96, initialize the prefix
    # once so user.reg/system.reg exist before the app reads LogPixels.
    wineserver_bin="${proton_bin%/*}/files/bin/wineserver"
    if [ ! -f "$pfx/user.reg" ] && [ "$dpi_val" -gt 96 ] && [ -x "$wineserver_bin" ]; then
        "$proton_bin" run cmd.exe /c exit >/dev/null 2>&1 || true
        WINEPREFIX="$pfx" "$wineserver_bin" -w >/dev/null 2>&1 || true
    fi
    [ -f "$pfx/user.reg" ] || return 0

    python3 - "$pfx" "$dpi_mode" "$dpi_val" <<'PY' 2>/dev/null || true
import os, re, sys
from pathlib import Path

pfx = Path(sys.argv[1])
mode = sys.argv[2]
target = int(sys.argv[3])
forced = (mode == "forced")

# Never rewrite registry files while a wineserver for this prefix is live.
pfx_resolved = str(pfx.resolve())
for entry in Path("/proc").iterdir():
    if not entry.name.isdigit():
        continue
    try:
        if (entry / "comm").read_text(encoding="utf-8", errors="ignore").strip() != "wineserver":
            continue
        env_raw = (entry / "environ").read_bytes()
        for item in env_raw.split(b"\0"):
            if item.startswith(b"WINEPREFIX="):
                wp = item[11:].decode("utf-8", errors="ignore")
                if wp == str(pfx) or str(Path(wp).resolve()) == pfx_resolved:
                    raise SystemExit(0)
    except OSError:
        continue

def get_reg_dword(reg_path: Path, section: str, key: str):
    if not reg_path.is_file():
        return None
    text = reg_path.read_text(encoding="utf-8", errors="surrogateescape")
    sec_re = re.compile(r"^(\[" + re.escape(section) + r"\][^\n]*\n(?:#[^\n]*\n)*)", re.MULTILINE)
    m = sec_re.search(text)
    if not m:
        return None
    start = m.end()
    next_sec = re.search(r"^\[", text[start:], re.MULTILINE)
    end = start + next_sec.start() if next_sec else len(text)
    km = re.search(r'^"' + re.escape(key) + r'"=dword:([0-9a-fA-F]+)\s*$', text[start:end], re.MULTILINE)
    return int(km.group(1), 16) if km else None

def set_reg_dword(reg_path: Path, section: str, key: str, value: int):
    if not reg_path.is_file():
        return
    text = reg_path.read_text(encoding="utf-8", errors="surrogateescape")
    value_line = f'"{key}"=dword:{value:08x}'
    sec_re = re.compile(r"^(\[" + re.escape(section) + r"\][^\n]*\n(?:#[^\n]*\n)*)", re.MULTILINE)
    m = sec_re.search(text)
    if m:
        start = m.end()
        next_sec = re.search(r"^\[", text[start:], re.MULTILINE)
        end = start + next_sec.start() if next_sec else len(text)
        body = text[start:end]
        key_re = re.compile(r'^"' + re.escape(key) + r'"=.*$', re.MULTILINE)
        if key_re.search(body):
            new_body = key_re.sub(value_line, body, count=1)
        else:
            new_body = value_line + "\n" + body
        new_text = text[:start] + new_body + text[end:]
    else:
        sep = "" if text.endswith("\n") else "\n"
        new_text = text + f"{sep}\n[{section}]\n{value_line}\n"
    if new_text != text:
        tmp = reg_path.with_name(reg_path.name + ".portal-tmp")
        tmp.write_text(new_text, encoding="utf-8", errors="surrogateescape")
        os.replace(tmp, reg_path)

user_reg = pfx / "user.reg"
system_reg = pfx / "system.reg"
marker = pfx / ".portal-wine-dpi"

last_portal = None
if marker.is_file():
    try:
        last_portal = int(marker.read_text(encoding="utf-8").strip())
    except ValueError:
        last_portal = None

cur_desktop = get_reg_dword(user_reg, r"Control Panel\\Desktop", "LogPixels")
cur_fonts = get_reg_dword(user_reg, r"Software\\Wine\\Fonts", "LogPixels")
current = cur_desktop if cur_desktop is not None else cur_fonts

if not forced and last_portal is None and target == 96 and (current is None or current == 96):
    raise SystemExit(0)

if not forced and current is not None and current != 96 and current != last_portal:
    raise SystemExit(0)

set_reg_dword(user_reg, r"Control Panel\\Desktop", "LogPixels", target)
set_reg_dword(user_reg, r"Software\\Wine\\Fonts", "LogPixels", target)
set_reg_dword(system_reg, r"System\\ControlSet001\\Hardware Profiles\\Current\\Software\\Fonts", "LogPixels", target)
marker.write_text(f"{target}\n", encoding="utf-8")
PY
}
[ -n "$STEAM_COMPAT_DATA_PATH" ] && sync_wine_dpi "$STEAM_COMPAT_DATA_PATH" "$proton" "$verb"
unset compat_data proton_bin proton_verb pfx target_dpi dpi_mode dpi_val wineserver_bin

if [ "$PORTAL_WOW64" = box64 ]; then
    if [ -f /opt/box64/wowbox64.dll ]; then
        export HODLL=wowbox64.dll
        export WINEDLLPATH="/opt/box64${WINEDLLPATH:+:$WINEDLLPATH}"
    else
        echo "portal-proton: Box64 is not installed; using FEX" >&2
    fi
fi

# Turning the screen during a game: Wine keeps the size and place the game had
# before, so tell it about the new one for as long as Proton runs.
screen_tool="${0%/*}/portal-wine-screen"
case "$verb" in
    run|waitforexitandrun)
        if [ -n "$DISPLAY" ] && [ -f "$screen_tool.py" ] && [ -f "$screen_tool.exe" ] &&
           command -v python3 >/dev/null 2>&1; then
            python3 "$screen_tool.py" "$proton" "$screen_tool.exe" </dev/null >/dev/null 2>&1 &
        fi
        ;;
esac
unset screen_tool

exec "$proton" "$verb" "$@"
