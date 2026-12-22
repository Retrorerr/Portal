#!/bin/sh
# Idempotent Portal setup for NextKde (KOS Desktop Shell) on Arch Linux ARM
# workspaces. Builds and installs unmodified upstream NextKde from its main
# branch via kosctl (with spatial depth disabled and systemd skipped) if not
# already deployed, suppresses fcitx5 autostart so Portal's IME bridge stays
# authoritative, configures KWin glass and Plasma wallpaper-only takeover, and
# activates NextKde in /var/lib/localdesktop/desktop-shell.
#
# The checkout is left clean and on upstream's origin, so NextKde's own
# updater (Settings > Updates, or `kosctl update main && kosctl install`)
# keeps it current. The session exports the same KOS_* build settings (see
# localdesktop-plasmashell-supervisor.sh), so those updates build the way
# this script does.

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
KOS_SRC="$DESKTOP_HOME/.local/share/kos/src"
KOS_PLATFORM="$DESKTOP_HOME/.local/libexec/kos-platform"
KOS_DATA="$DESKTOP_HOME/.local/libexec/kos-data-service"
KOS_QML="$DESKTOP_HOME/.config/quickshell/kos/shell.qml"
KOS_REPO="https://github.com/NextKde/NextKde.git"

rebuild=0
if [ "${1:-}" = "--rebuild" ]; then
    rebuild=1
fi

if [ ! -x /usr/bin/quickshell ] && [ ! -x /usr/bin/qs ]; then
    echo "portal-setup-nextkde: quickshell missing" >&2
    exit 1
fi

# Ensure quickshell/qs report root ownership even under PRoot fallback
# (tawcroot already reports 0:0 for /usr/**).
for bin in /usr/bin/quickshell /usr/bin/qs; do
    [ -e "$bin" ] && chown 0:0 "$bin" 2>/dev/null || true
done

mkdir -p "$DESKTOP_HOME/.config/autostart" \
         "$DESKTOP_HOME/.local/share/kos" \
         /var/lib/localdesktop

# Development builds edited kwin/glass in this checkout. Put upstream's file
# back and rebuild, so the installed shell is upstream's and the updater does
# not refuse a modified tree.
glass_cpp="$KOS_SRC/kwin/glass/src/glass.cpp"
if [ -f "$glass_cpp" ] && grep -q PORTAL_GLASS_REBLUR_THROTTLE "$glass_cpp"; then
    runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
        git -C "$KOS_SRC" checkout -q -- kwin/glass/src/glass.cpp
    rebuild=1
fi

# Build and deploy NextKde as the desktop user if not already installed (or
# when --rebuild is explicitly requested). kosctl uses sudo only to copy the
# compiled KWin effects and decoration into /usr.
if [ "$rebuild" -eq 1 ] || [ ! -x "$KOS_PLATFORM" ] || [ ! -x "$KOS_DATA" ] || [ ! -f "$KOS_QML" ]; then
    if ! command -v git >/dev/null 2>&1 || ! command -v cmake >/dev/null 2>&1 || ! command -v ninja >/dev/null 2>&1 || ! command -v go >/dev/null 2>&1; then
        echo "portal-setup-nextkde: build tools (git, cmake, ninja, go) missing" >&2
        exit 1
    fi
    if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
        chown -R 1000:1000 "$DESKTOP_HOME/.local" 2>/dev/null || true
    fi
    echo "PORTAL_NEXTKDE_STAGE=cloning"
    # A checkout without a commit was cut short, and may hold a stale git lock.
    if ! runuser -u "$DESKTOP_USER" -- git -C "$KOS_SRC" rev-parse -q --verify HEAD >/dev/null 2>&1; then
        rm -rf "$KOS_SRC"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git init -q "$KOS_SRC"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" remote add origin "$KOS_REPO"
    fi
    # First install: upstream's main branch, shallow like upstream's own
    # installer, so the updater's main channel follows it from here. A rebuild
    # keeps whatever revision the updater last selected.
    if ! runuser -u "$DESKTOP_USER" -- git -C "$KOS_SRC" rev-parse -q --verify HEAD >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" fetch -q --depth 1 --no-tags origin refs/heads/main
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$KOS_SRC" checkout -q --detach FETCH_HEAD
    fi
    if ! command -v pkg-config >/dev/null 2>&1 && command -v pacman >/dev/null 2>&1; then
        pacman -S --noconfirm --needed pkgconf >/dev/null 2>&1 || true
    fi
    echo "PORTAL_NEXTKDE_STAGE=building"
    # Pipe empty lines so any future Arch build dependency that upstream kosctl
    # installs via `pacman -S --needed --` (without --noconfirm) accepts [Y/n]
    # cleanly instead of failing on EOF in a non-interactive setup run.
    runuser -u "$DESKTOP_USER" -- env \
        HOME="$DESKTOP_HOME" \
        USER="$DESKTOP_USER" \
        LOGNAME="$DESKTOP_USER" \
        PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
        KOS_BUILD_SPATIAL=OFF \
        KOS_SKIP_SYSTEMD=1 \
        sh -c 'cd "$1" && yes "" | ./tools/kosctl install' -- "$KOS_SRC"
    # Remove intermediate CMake/Ninja build objects after install to keep
    # workspace storage lean while retaining the source checkout for updates.
    rm -rf "$KOS_SRC/.build"
fi

if [ ! -x "$KOS_PLATFORM" ] || [ ! -x "$KOS_DATA" ] || [ ! -f "$KOS_QML" ]; then
    echo "portal-setup-nextkde: NextKde binaries or QML missing after install" >&2
    exit 1
fi

echo "PORTAL_NEXTKDE_STAGE=configuring"

# Suppress fcitx5 XDG autostart: fcitx5 is installed for NextKde's input-panel
# module build, but Portal owns input methods via KWin's portal-ime-bridge and
# IBus. Leaving fcitx5 autostarted triggers a "Wayland Diagnose" notification
# on every login and competes with Android keyboard input.
cat > "$DESKTOP_HOME/.config/autostart/org.fcitx.Fcitx5.desktop" <<'EOF'
[Desktop Entry]
Name=Fcitx 5
Type=Application
Hidden=true
EOF
chmod 0644 "$DESKTOP_HOME/.config/autostart/org.fcitx.Fcitx5.desktop"

# Ensure KWin uses NextKde's Liquid Glass effect (mutually exclusive with
# stock KWin blur), KOS bridges, Plasma wallpaper-only takeover, and no splash.
kwinrc="$DESKTOP_HOME/.config/kwinrc"
plasmashellrc="$DESKTOP_HOME/.config/plasmashellrc"
ksplashrc="$DESKTOP_HOME/.config/ksplashrc"
if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file "$kwinrc" --group Plugins --key blurEnabled false
    kwriteconfig6 --file "$kwinrc" --group Plugins --key glassEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_bridgeEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_dock_window_animationEnabled true
    kwriteconfig6 --file "$kwinrc" --group Plugins --key kos_context_menu_inputEnabled true
    kwriteconfig6 --file "$plasmashellrc" --group Shell --key ShellPackage org.kos.desktop
    kwriteconfig6 --file "$ksplashrc" --group KSplash --key Engine none
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.config/autostart/org.fcitx.Fcitx5.desktop" \
        "$kwinrc" "$plasmashellrc" "$ksplashrc" 2>/dev/null || true
    if command -v kbuildsycoca6 >/dev/null 2>&1 && command -v runuser >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    fi
fi

printf 'nextkde\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
