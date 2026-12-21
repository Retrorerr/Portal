#!/bin/sh
# Idempotent Portal setup for Noctalia Shell on Arch Linux ARM workspaces.
# Configures KWin blur, virtual desktops, window rules, OSD suppression,
# encrypted storage key, Portal-appropriate default config.toml (only if no
# user config exists yet), and activates Noctalia in
# /var/lib/localdesktop/desktop-shell.

set -eu

NOCTALIA_BIN=/usr/bin/noctalia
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

if [ ! -x "$NOCTALIA_BIN" ]; then
    echo "portal-setup-noctalia: $NOCTALIA_BIN missing" >&2
    exit 1
fi

# Ensure /usr/bin/noctalia reports root ownership even under PRoot fallback
# (tawcroot already reports 0:0 for /usr/**).
chown 0:0 "$NOCTALIA_BIN" 2>/dev/null || true

# Ensure user directories exist.
mkdir -p "$DESKTOP_HOME/.config/noctalia" \
         "$DESKTOP_HOME/.local/share/applications" \
         "$DESKTOP_HOME/.local/state/noctalia" \
         /var/lib/localdesktop

# Provision a 64-character lowercase hex storage key for Noctalia's encrypted
# notification/clipboard storage so it does not trigger KWallet's first-run
# "Default keyring" Secret Service wizard on fresh Arch workspaces.
storage_key="$DESKTOP_HOME/.local/state/noctalia/storage.key"
if [ ! -s "$storage_key" ]; then
    od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$storage_key"
    printf '\n' >> "$storage_key"
    chmod 0600 "$storage_key"
fi

# Enable KWin blur and 5 virtual desktops (unless the user already configured
# multiple desktops), keep Noctalia shell surfaces opaque if inactive opacity
# rules are active, and disable duplicate KDE OSDs and Plasma splash screen.
kwinrc="$DESKTOP_HOME/.config/kwinrc"
kwinrulesrc="$DESKTOP_HOME/.config/kwinrulesrc"
plasmarc="$DESKTOP_HOME/.config/plasmarc"
kdeglobals="$DESKTOP_HOME/.config/kdeglobals"
plasmanotifyrc="$DESKTOP_HOME/.config/plasmanotifyrc"
powerdevilrc="$DESKTOP_HOME/.config/powerdevilrc"
kmixrc="$DESKTOP_HOME/.config/kmixrc"
ksplashrc="$DESKTOP_HOME/.config/ksplashrc"

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file "$kwinrc" --group Plugins --key glassEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key blurEnabled true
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

    # Disable duplicate KDE OSD popups and Plasma splash screen.
    kwriteconfig6 --file "$plasmarc" --group OSD --key Enabled false
    kwriteconfig6 --file "$plasmarc" --group OSD --key ShowOnActiveScreen false
    kwriteconfig6 --file "$kdeglobals" --group KDE --key OSDEnabled false
    kwriteconfig6 --file "$plasmanotifyrc" --group Notifications --key LoudnessChangedOSD false
    kwriteconfig6 --file "$powerdevilrc" --group BrightnessControl --key showOSD false
    kwriteconfig6 --file "$powerdevilrc" --group AC --key brightnessosd false
    kwriteconfig6 --file "$kmixrc" --group Global --key ShowOSD false
    kwriteconfig6 --file "$ksplashrc" --group KSplash --key Engine none

    # Keep Noctalia's own surfaces opaque even if user/other shell rules lower
    # inactive window opacity.
    kwriteconfig6 --file "$kwinrulesrc" --group noctalia-shell-opacity --key Description "Noctalia: keep the shell's own windows opaque"
    kwriteconfig6 --file "$kwinrulesrc" --group noctalia-shell-opacity --key types 33
    kwriteconfig6 --file "$kwinrulesrc" --group noctalia-shell-opacity --key wmclass noctalia
    kwriteconfig6 --file "$kwinrulesrc" --group noctalia-shell-opacity --key wmclassmatch 2
    kwriteconfig6 --file "$kwinrulesrc" --group noctalia-shell-opacity --key opacityinactive 100
    kwriteconfig6 --file "$kwinrulesrc" --group noctalia-shell-opacity --key opacityinactiverule 2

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
            ""|noctalia-shell-opacity)
                continue ;;
        esac
        case ",$rule_index," in
            *",$r,"*) continue ;;
        esac
        rule_index="${rule_index:+$rule_index,}$r"
        rule_count=$((rule_count + 1))
    done
    IFS=$old_ifs
    rule_index="${rule_index:+$rule_index,}noctalia-shell-opacity"
    rule_count=$((rule_count + 1))
    kwriteconfig6 --file "$kwinrulesrc" --group General --key rules "$rule_index"
    kwriteconfig6 --file "$kwinrulesrc" --group General --key count "$rule_count"
fi

# Seed ~/Pictures/Wallpapers with bundled wallpapers if the folder does not
# exist or is empty so Noctalia's Wallpaper Picker shows choices out of the box.
wallpaper_dir="$DESKTOP_HOME/Pictures/Wallpapers"
mkdir -p "$wallpaper_dir"
if [ -z "$(ls -A "$wallpaper_dir" 2>/dev/null || true)" ]; then
    [ -f /usr/share/noctalia/assets/noctalia-wallpaper.png ] && \
        ln -sf /usr/share/noctalia/assets/noctalia-wallpaper.png "$wallpaper_dir/noctalia-default.png"
    [ -f /usr/share/wallpapers/Next/contents/images/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images/5120x2880.png "$wallpaper_dir/plasma-next-light.png"
    [ -f /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png "$wallpaper_dir/plasma-next-dark.png"
fi

# Seed Portal defaults only when the user has not created any *.toml in
# ~/.config/noctalia/ yet: use file-backed storage encryption, hide hardware
# toggles unavailable inside Android guest sessions (Wi-Fi, Bluetooth, screen
# brightness, power profiles, lockscreen), enable blur and dock with Portal's
# shipped Arch tools, wire logout/shutdown cleanly to KDE's Shutdown D-Bus
# service, and enable KDE/GTK app theme syncing.
has_user_config=0
for existing_toml in "$DESKTOP_HOME/.config/noctalia"/*.toml; do
    if [ -f "$existing_toml" ]; then
        has_user_config=1
        break
    fi
done

if [ "$has_user_config" -eq 0 ]; then
    config_toml="$DESKTOP_HOME/.config/noctalia/config.toml"
    # Pin only what is installed; a terminal, a file manager and a browser.
    pinned=
    for app in org.kde.konsole foot org.kde.dolphin firefox; do
        [ -f "/usr/share/applications/$app.desktop" ] || continue
        # foot is Hyprland's own terminal; Konsole takes its place.
        [ "$app" = foot ] && [ -n "$pinned" ] && continue
        pinned="$pinned${pinned:+, }\"$app\""
    done
    cat > "$config_toml" <<EOF
[storage]
key_source = "file"
key_file = "$DESKTOP_HOME/.local/state/noctalia/storage.key"

[wallpaper]
directory = "$DESKTOP_HOME/Pictures/Wallpapers"

[bar]
order = [ "default" ]

[bar.default]
enabled = true
position = "top"
compositor_blur = true
background_opacity = 0.85
start = [ "launcher", "wallpaper", "workspaces" ]
center = [ "clock" ]
end = [
    "media",
    "tray",
    "notifications",
    "clipboard",
    "volume",
    "battery",
    "control-center",
    "session",
]

[dock]
enabled = true
position = "bottom"
compositor_blur = true
pinned = [ $pinned ]

[control_center]
hidden_tabs = [ "network", "bluetooth" ]

[[control_center.shortcuts]]
type = "dark_mode"

[[control_center.shortcuts]]
type = "notification"

[[control_center.shortcuts]]
type = "audio"

[[control_center.shortcuts]]
type = "mic_mute"

[[control_center.shortcuts]]
type = "wallpaper"

[[control_center.shortcuts]]
type = "system"

[lockscreen]
enabled = false

[shell]
launch_apps_as_systemd_services = false
polkit_agent = false
setup_wizard_enabled = false

[[shell.session.actions]]
action = "logout"
command = "qdbus6 org.kde.Shutdown /Shutdown logout"
enabled = true
shortcut = "1"

[[shell.session.actions]]
action = "shutdown"
command = "qdbus6 org.kde.Shutdown /Shutdown logout"
enabled = true
shortcut = "2"
variant = "destructive"

[[shell.session.actions]]
action = "lock"
enabled = false

[[shell.session.actions]]
action = "lock_and_suspend"
enabled = false

[[shell.session.actions]]
action = "reboot"
enabled = false

[theme]
sync_color_scheme = true

[theme.templates]
enable_builtin_templates = true
builtin_ids = [ "kcolorscheme", "gtk4", "gtk3" ]
EOF
    chmod 0644 "$config_toml"
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.config/noctalia" \
        "$DESKTOP_HOME/.local/share/applications" \
        "$DESKTOP_HOME/.local/state/noctalia" \
        "$DESKTOP_HOME/Pictures" \
        "$kwinrc" "$kwinrulesrc" \
        "$plasmarc" "$kdeglobals" "$plasmanotifyrc" \
        "$powerdevilrc" "$kmixrc" "$ksplashrc" 2>/dev/null || true
    if command -v kbuildsycoca6 >/dev/null 2>&1 && command -v runuser >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
fi

printf 'noctalia\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
