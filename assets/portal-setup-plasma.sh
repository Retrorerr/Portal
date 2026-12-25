#!/bin/sh
# Idempotent Portal reset back to stock KDE Plasma 6 on Arch Linux ARM
# workspaces. Clears alternate-shell KWin plugins, KOS decoration/shell
# package overrides, and Caelestia/Noctalia window rules while preserving any
# user-defined rules, re-enables KDE OSDs, and writes `plasma` to
# /var/lib/localdesktop/desktop-shell.

set -eu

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

mkdir -p /var/lib/localdesktop "$DESKTOP_HOME/.config"

kwinrc="$DESKTOP_HOME/.config/kwinrc"
kwinrulesrc="$DESKTOP_HOME/.config/kwinrulesrc"
plasmashellrc="$DESKTOP_HOME/.config/plasmashellrc"
plasmarc="$DESKTOP_HOME/.config/plasmarc"
kdeglobals="$DESKTOP_HOME/.config/kdeglobals"
plasmanotifyrc="$DESKTOP_HOME/.config/plasmanotifyrc"
powerdevilrc="$DESKTOP_HOME/.config/powerdevilrc"
kmixrc="$DESKTOP_HOME/.config/kmixrc"
ksplashrc="$DESKTOP_HOME/.config/ksplashrc"
kglobalshortcutsrc="$DESKTOP_HOME/.config/kglobalshortcutsrc"

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file "$kwinrc" --group Plugins --key glassEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key blurEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kwin_workspace_trackerEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_bridgeEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_dock_window_animationEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_context_menu_inputEnabled false

    if [ -f "$plasmashellrc" ] && command -v kreadconfig6 >/dev/null 2>&1; then
        if [ "$(kreadconfig6 --file "$plasmashellrc" --group Shell --key ShellPackage 2>/dev/null || true)" = "org.kos.desktop" ]; then
            kwriteconfig6 --file "$plasmashellrc" --group Shell --key ShellPackage --delete 2>/dev/null || true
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

    # Re-enable stock KDE OSD popups disabled by alternate shells.
    kwriteconfig6 --file "$plasmarc" --group OSD --key Enabled true
    kwriteconfig6 --file "$plasmarc" --group OSD --key ShowOnActiveScreen true
    kwriteconfig6 --file "$kdeglobals" --group KDE --key OSDEnabled true
    kwriteconfig6 --file "$plasmanotifyrc" --group Notifications --key LoudnessChangedOSD true
    kwriteconfig6 --file "$powerdevilrc" --group BrightnessControl --key showOSD true
    kwriteconfig6 --file "$powerdevilrc" --group AC --key brightnessosd true
    kwriteconfig6 --file "$kmixrc" --group Global --key ShowOSD true
    kwriteconfig6 --file "$ksplashrc" --group KSplash --key Engine --delete 2>/dev/null || true

    # Caelestia clears KWin's virtual desktop shortcuts. Without an entry KWin
    # registers its default again; shortcuts the user has set stay.
    if [ -f "$kglobalshortcutsrc" ] && command -v kreadconfig6 >/dev/null 2>&1; then
        i=1
        while [ "$i" -le 10 ]; do
            for key in "Switch to Desktop $i" "Window to Desktop $i"; do
                case "$(kreadconfig6 --file "$kglobalshortcutsrc" --group kwin --key "$key" 2>/dev/null || true)" in
                    none,*) kwriteconfig6 --file "$kglobalshortcutsrc" --group kwin --key "$key" --delete ;;
                esac
            done
            i=$((i + 1))
        done
    fi

    # Strip Portal-managed Caelestia/Noctalia KWin rules while keeping any
    # user-defined rules intact.
    if [ -f "$kwinrulesrc" ] && command -v kreadconfig6 >/dev/null 2>&1; then
        existing_rules=$(kreadconfig6 --file "$kwinrulesrc" --group General --key rules 2>/dev/null || true)
        if [ -n "$existing_rules" ]; then
            rule_index=""
            rule_count=0
            old_ifs=$IFS
            IFS=','
            for r in $existing_rules; do
                r=$(printf '%s' "$r" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')
                case "$r" in
                    ""|noctalia-shell-opacity|caelestia-shell-opacity|caelestia-xwaylandvideobridge|caelestia-pip|caelestia-dialogs|caelestia-opacity)
                        continue ;;
                esac
                case ",$rule_index," in
                    *",$r,"*) continue ;;
                esac
                rule_index="${rule_index:+$rule_index,}$r"
                rule_count=$((rule_count + 1))
            done
            IFS=$old_ifs
            kwriteconfig6 --file "$kwinrulesrc" --group General --key rules "$rule_index"
            kwriteconfig6 --file "$kwinrulesrc" --group General --key count "$rule_count"
        fi
    fi
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown 1000:1000 \
        "$kwinrc" "$kwinrulesrc" "$plasmashellrc" \
        "$plasmarc" "$kdeglobals" "$plasmanotifyrc" \
        "$powerdevilrc" "$kmixrc" "$ksplashrc" "$kglobalshortcutsrc" 2>/dev/null || true
    if command -v kbuildsycoca6 >/dev/null 2>&1 && command -v runuser >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
fi

printf 'plasma\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
