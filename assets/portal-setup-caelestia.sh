#!/bin/sh
# Idempotent Portal setup for Caelestia Shell on Arch Linux ARM workspaces.
# Configures KWin effects, privileged Wayland interfaces for Quickshell,
# Portal-appropriate default shell.json (only if absent), and activates
# Caelestia in /var/lib/localdesktop/desktop-shell.

set -eu

CAELESTIA_QML=/etc/xdg/quickshell/caelestia/shell.qml
SHELL_STATE=/var/lib/localdesktop/desktop-shell
DESKTOP_USER=desktop
if [ -r /var/lib/localdesktop/desktop-user ]; then
    configured_user=$(tr -d ' \t\r\n' < /var/lib/localdesktop/desktop-user 2>/dev/null || true)
    case "$configured_user" in
        ""|root|*[^a-z0-9_-]*) ;;
        *) DESKTOP_USER=$configured_user ;;
    esac
fi
DESKTOP_HOME="/home/$DESKTOP_USER"

if [ ! -x /usr/bin/quickshell ] || [ ! -f "$CAELESTIA_QML" ]; then
    echo "portal-setup-caelestia: quickshell or Caelestia QML missing" >&2
    exit 1
fi

# Ensure /usr/bin/quickshell reports root ownership even under PRoot fallback
# (tawcroot already reports 0:0 for /usr/**).
chown 0:0 /usr/bin/quickshell 2>/dev/null || true

# Ensure user directories exist.
mkdir -p "$DESKTOP_HOME/.config/caelestia" \
         "$DESKTOP_HOME/.local/share/applications" \
         "$DESKTOP_HOME/.local/state/caelestia" \
         /var/lib/localdesktop

# Grant KWin's screencast + window-management Wayland interfaces to Quickshell
# so live window previews work in the dock hover popup and Overview.
# Upstream caelestia-kde installs both org.quickshell.desktop and quickshell.desktop.
for desktop_name in org.quickshell.desktop quickshell.desktop; do
    qs_desktop="$DESKTOP_HOME/.local/share/applications/$desktop_name"
    if [ ! -f "$qs_desktop" ]; then
        cat > "$qs_desktop" <<'EOF'
[Desktop Entry]
Version=1.5
Type=Application
NoDisplay=true
Name=Quickshell
Icon=caelestia
Exec=/usr/bin/quickshell
X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_plasma_window_management
EOF
        chmod 0644 "$qs_desktop"
    fi
done

# Enable KWin blur, WorkspaceTracker effect, and 5 virtual desktops (unless the
# user already configured multiple desktops), plus upstream Caelestia KDE setup:
# window rules, non-conflicting workspace shortcuts, and disabling duplicate KDE OSDs.
kwinrc="$DESKTOP_HOME/.config/kwinrc"
kwinrulesrc="$DESKTOP_HOME/.config/kwinrulesrc"
kglobalshortcutsrc="$DESKTOP_HOME/.config/kglobalshortcutsrc"
plasmarc="$DESKTOP_HOME/.config/plasmarc"
kdeglobals="$DESKTOP_HOME/.config/kdeglobals"
plasmanotifyrc="$DESKTOP_HOME/.config/plasmanotifyrc"
powerdevilrc="$DESKTOP_HOME/.config/powerdevilrc"
kmixrc="$DESKTOP_HOME/.config/kmixrc"
ksplashrc="$DESKTOP_HOME/.config/ksplashrc"

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file "$kwinrc" --group Plugins --key glassEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key blurEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kwin_workspace_trackerEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key quickshell-kde-bridgeEnabled false
    if [ -f "$DESKTOP_HOME/.config/plasmashellrc" ] && command -v kreadconfig6 >/dev/null 2>&1; then
        if [ "$(kreadconfig6 --file "$DESKTOP_HOME/.config/plasmashellrc" --group Shell --key ShellPackage 2>/dev/null || true)" = "org.kos.desktop" ]; then
            kwriteconfig6 --file "$DESKTOP_HOME/.config/plasmashellrc" --group Shell --key ShellPackage --delete 2>/dev/null || true
        fi
    fi
    if [ -f "$kwinrc" ] && command -v kreadconfig6 >/dev/null 2>&1; then
        case "$(kreadconfig6 --file "$kwinrc" --group org.kde.kdecoration2 --key library 2>/dev/null || true)" in
            *kos*)
                kwriteconfig6 --file "$kwinrc" --group org.kde.kdecoration2 --key library --delete 2>/dev/null || true
                kwriteconfig6 --file "$kwinrc" --group org.kde.kdecoration2 --key theme --delete 2>/dev/null || true
                ;;
        esac
    fi
    current_desktops=""
    if command -v kreadconfig6 >/dev/null 2>&1; then
        current_desktops=$(kreadconfig6 --file "$kwinrc" --group Desktops --key Number 2>/dev/null || true)
    fi
    case "$current_desktops" in
        ""|0|1)
            kwriteconfig6 --file "$kwinrc" --group Desktops --key Number 5
            kwriteconfig6 --file "$kwinrc" --group Desktops --key Rows 1
            ;;
    esac

    # Clear legacy KWin desktop shortcuts so Caelestia's Meta+1..5 QML bindings
    # do not collide (mirrors upstream scripts/06-services.sh).
    i=1
    while [ "$i" -le 10 ]; do
        kwriteconfig6 --file "$kglobalshortcutsrc" --group kwin --key "Switch to Desktop $i" "none,none,Switch to Desktop $i"
        kwriteconfig6 --file "$kglobalshortcutsrc" --group kwin --key "Window to Desktop $i" "none,none,Move Window to Desktop $i"
        i=$((i + 1))
    done

    # Disable duplicate KDE OSD popups and Plasma splash screen (mirrors
    # upstream scripts/09-system-tweaks.sh).
    kwriteconfig6 --file "$plasmarc" --group OSD --key Enabled false
    kwriteconfig6 --file "$plasmarc" --group OSD --key ShowOnActiveScreen false
    kwriteconfig6 --file "$kdeglobals" --group KDE --key OSDEnabled false
    kwriteconfig6 --file "$plasmanotifyrc" --group Notifications --key LoudnessChangedOSD false
    kwriteconfig6 --file "$powerdevilrc" --group BrightnessControl --key showOSD false
    kwriteconfig6 --file "$powerdevilrc" --group AC --key brightnessosd false
    kwriteconfig6 --file "$kmixrc" --group Global --key ShowOSD false
    kwriteconfig6 --file "$ksplashrc" --group KSplash --key Engine none

    # Apply upstream Caelestia KWin window rules (mirrors scripts/04a-window-rules.sh):
    # keep Quickshell windows opaque, hide xwaylandvideobridge, pin PiP, center
    # dialogs, and apply 95% inactive window opacity.
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-shell-opacity --key Description "Caelestia: keep the shell's own windows opaque"
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-shell-opacity --key types 33
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-shell-opacity --key wmclass quickshell
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-shell-opacity --key wmclassmatch 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-shell-opacity --key opacityinactive 100
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-shell-opacity --key opacityinactiverule 2

    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key Description "Caelestia: hide xwaylandvideobridge"
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key wmclass xwaylandvideobridge
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key wmclassmatch 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key opacityactive 0
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key opacityactiverule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key opacityinactive 0
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key opacityinactiverule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key placement 0
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key placementrule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key below true
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key belowrule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key skiptaskbar true
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key skiptaskbarrule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key skippager true
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key skippagerrule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key skipswitcher true
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key skipswitcherrule 2
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key noborder true
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-xwaylandvideobridge --key noborderrule 2

    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-pip --key Description "Caelestia: pin picture-in-picture"
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-pip --key title "Picture(-| )in(-| )[Pp]icture"
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-pip --key titlematch 3
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-pip --key above true
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-pip --key aboverule 2

    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-dialogs --key Description "Caelestia: center dialogs"
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-dialogs --key types 32
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-dialogs --key placement 5
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-dialogs --key placementrule 2

    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-opacity --key Description "Caelestia: window opacity"
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-opacity --key types 33
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-opacity --key opacityinactive 95
    kwriteconfig6 --file "$kwinrulesrc" --group caelestia-opacity --key opacityinactiverule 2

    # Merge our rule groups into [General] rules= and count= while preserving
    # any user-defined rules in kwinrulesrc.
    rule_index=""
    rule_count=0
    existing_rules=""
    if command -v kreadconfig6 >/dev/null 2>&1; then
        existing_rules=$(kreadconfig6 --file "$kwinrulesrc" --group General --key rules 2>/dev/null || true)
    fi
    old_ifs=$IFS
    IFS=','
    for r in $existing_rules; do
        r=$(printf '%s' "$r" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')
        case "$r" in
            ""|caelestia-shell-opacity|caelestia-xwaylandvideobridge|caelestia-pip|caelestia-dialogs|caelestia-opacity)
                continue ;;
        esac
        case ",$rule_index," in
            *",$r,"*) continue ;;
        esac
        rule_index="${rule_index:+$rule_index,}$r"
        rule_count=$((rule_count + 1))
    done
    IFS=$old_ifs
    for r in caelestia-shell-opacity caelestia-xwaylandvideobridge caelestia-pip caelestia-dialogs caelestia-opacity; do
        rule_index="${rule_index:+$rule_index,}$r"
        rule_count=$((rule_count + 1))
    done
    kwriteconfig6 --file "$kwinrulesrc" --group General --key rules "$rule_index"
    kwriteconfig6 --file "$kwinrulesrc" --group General --key count "$rule_count"
fi

# Seed default bundled wallpaper path if the user has not chosen one yet
# (mirrors upstream scripts/04-deploy-kde.sh).
wallpaper_state="$DESKTOP_HOME/.local/state/caelestia/wallpaper/path.txt"
default_wallpaper="/etc/xdg/quickshell/caelestia/assets/wallpaper.webp"
if [ ! -s "$wallpaper_state" ] && [ -f "$default_wallpaper" ]; then
    mkdir -p "$DESKTOP_HOME/.local/state/caelestia/wallpaper"
    printf '%s\n' "$default_wallpaper" > "$wallpaper_state"
fi

# Seed Portal defaults only when the user has not created a shell.json yet:
# hide hardware toggles unavailable inside Android guest sessions (Wi-Fi,
# Bluetooth, Ethernet, screen brightness) and point default apps at Portal's
# shipped Arch tools.
shell_json="$DESKTOP_HOME/.config/caelestia/shell.json"
if [ ! -f "$shell_json" ]; then
    cat > "$shell_json" <<'EOF'
{
    "background": {
        "wallpaperEnabled": true,
        "wallpaperFillMode": 2
    },
    "bar": {
        "scrollActions": {
            "brightness": false
        },
        "status": {
            "showNetwork": false,
            "showWifi": false,
            "showBluetooth": false
        },
        "statusIcons": [
            { "id": "lockStatus", "enabled": true },
            { "id": "privacy", "enabled": true },
            { "id": "microphone", "enabled": false },
            { "id": "kbLayout", "enabled": false },
            { "id": "network", "enabled": false },
            { "id": "ethernet", "enabled": false },
            { "id": "bluetooth", "enabled": false },
            { "id": "audio", "enabled": true },
            { "id": "battery", "enabled": true },
            { "id": "peripheralBattery", "enabled": false },
            { "id": "nightlight", "enabled": true },
            { "id": "notifications", "enabled": true }
        ]
    },
    "general": {
        "checkUpdates": false,
        "apps": {
            "terminal": ["konsole"],
            "explorer": ["dolphin"],
            "browser": ["firefox"]
        }
    },
    "utilities": {
        "showScreenRecorder": false,
        "showGifRecorder": false,
        "showQuickShare": false,
        "quickToggles": [
            { "id": "wifi", "enabled": false },
            { "id": "bluetooth", "enabled": false },
            { "id": "mic", "enabled": true },
            { "id": "settings", "enabled": true },
            { "id": "gameMode", "enabled": true },
            { "id": "colorpicker", "enabled": true },
            { "id": "dnd", "enabled": true },
            { "id": "vpn", "enabled": false },
            { "id": "wallpaper", "enabled": true }
        ]
    }
}
EOF
    chmod 0644 "$shell_json"
fi

# Caelestia's startup task (06-kde-desktop-mode.sh) switches Plasma's desktop
# containments to the layout it wants and, if anything changed, restarts
# plasmashell. Portal runs Caelestia instead of plasmashell and Plasma sessions
# have no user service manager, so that restart falls back to `kstart
# plasmashell` and a second shell with Plasma's panel appears on the first
# Caelestia session. Write the same layout here so the task finds nothing to
# change. Mirrors upstream sync-kde-wallpaper-layout.sh.
if command -v python3 >/dev/null 2>&1; then
    python3 -I - "$DESKTOP_HOME/.config" "$shell_json" <<'EOF' || true
import json, os, re, sys

config_dir, shell_json = sys.argv[1], sys.argv[2]
target = "org.kde.desktopcontainment"
try:
    with open(shell_json, encoding="utf-8") as f:
        if json.load(f).get("background", {}).get("disableQuickshellDesktop"):
            target = "org.kde.plasma.folder"
except (OSError, ValueError, AttributeError):
    pass

for name in ("plasma-caelestia.desktop-appletsrc", "plasma-org.kde.plasma.desktop-appletsrc"):
    path = os.path.join(config_dir, name)
    try:
        with open(path, encoding="utf-8") as f:
            lines = f.readlines()
    except OSError:
        continue
    sections = {}
    current = None
    for index, line in enumerate(lines):
        s = line.strip()
        m = re.match(r"^\[Containments\]\[(\d+)\]$", s)
        if m:
            current = sections.setdefault(m.group(1), {})
            continue
        if s.startswith("["):
            current = None
            continue
        if current is not None:
            for key in ("formfactor", "plugin"):
                if s.startswith(key + "="):
                    current[key] = s.split("=", 1)[1].strip()
                    if key == "plugin":
                        current["plugin_line"] = index
    changed = False
    for cid, section in sections.items():
        ff = section.get("formfactor", "")
        plugin = section.get("plugin", "")
        if ff != "0" and plugin not in ("org.kde.desktopcontainment", "org.kde.plasma.folder"):
            continue
        if ff in ("2", "3") or plugin == "org.kde.panel":
            continue
        if plugin != target and "plugin_line" in section:
            lines[section["plugin_line"]] = "plugin=%s\n" % target
            changed = True
    if changed:
        # Rewrite in place: the file keeps its owner and mode.
        with open(path, "r+", encoding="utf-8") as f:
            f.writelines(lines)
            f.truncate()
EOF
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.config/caelestia" \
        "$DESKTOP_HOME/.local/share/applications" \
        "$DESKTOP_HOME/.local/state/caelestia" \
        "$kwinrc" "$kwinrulesrc" "$kglobalshortcutsrc" \
        "$plasmarc" "$kdeglobals" "$plasmanotifyrc" \
        "$powerdevilrc" "$kmixrc" "$ksplashrc" 2>/dev/null || true
    if command -v kbuildsycoca6 >/dev/null 2>&1 && command -v runuser >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
fi

printf 'caelestia\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
