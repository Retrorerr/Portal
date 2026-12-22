#!/bin/sh
# Idempotent Portal setup for End-4 Illogical Impulse (ii) on direct-Anland
# Hyprland for Arch Linux ARM workspaces.
# Clones unmodified upstream end-4/dots-hyprland, deploys the Quickshell `ii`
# shell and isolated Hyprland Lua config under
# ~/.config/portal-hypr/illogical-impulse/, installs the Google
# fonts it uses + a Python theming venv, and activates
# `illogical-impulse` in /var/lib/localdesktop/desktop-shell.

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
II_REPO="https://github.com/end-4/dots-hyprland.git"
II_SRC="$DESKTOP_HOME/.local/share/illogical-impulse/src"
II_QML_DIR="$DESKTOP_HOME/.config/quickshell/ii"
II_HYPR_DIR="$DESKTOP_HOME/.config/portal-hypr/illogical-impulse"
II_VENV="$DESKTOP_HOME/.local/state/quickshell/.venv"
WALLPAPER_DIR="$DESKTOP_HOME/Pictures/Wallpapers"
PORTAL_XDG_DIR="$DESKTOP_HOME/.config/xdg-desktop-portal"

rebuild=0
if [ "${1:-}" = "--rebuild" ]; then
    rebuild=1
fi

if [ ! -x /usr/bin/Hyprland ] || [ ! -x /usr/bin/quickshell ]; then
    echo "portal-setup-illogical-impulse: hyprland or quickshell missing" >&2
    exit 1
fi

chown 0:0 /usr/bin/quickshell /usr/bin/Hyprland 2>/dev/null || true
if [ ! -e /usr/bin/qs ] && [ ! -e /usr/local/bin/qs ]; then
    ln -sf /usr/bin/quickshell /usr/local/bin/qs
fi

mkdir -p "$DESKTOP_HOME/.local/share/illogical-impulse" \
         "$DESKTOP_HOME/.config/quickshell" \
         "$II_HYPR_DIR" \
         "$DESKTOP_HOME/.local/state/quickshell/user/generated" \
         "$DESKTOP_HOME/.local/share/fonts/material-symbols" \
         "$WALLPAPER_DIR" \
         "$PORTAL_XDG_DIR" \
         /var/lib/localdesktop

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.local/share/illogical-impulse" \
        "$DESKTOP_HOME/.config/quickshell" \
        "$DESKTOP_HOME/.config/portal-hypr" \
        "$DESKTOP_HOME/.local/state/quickshell" \
        "$DESKTOP_HOME/.local/share/fonts" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

# 1. Fetch upstream end-4/dots-hyprland (shallow clone with submodules, left clean for updates).
if [ "$rebuild" -eq 1 ] || [ ! -f "$II_QML_DIR/shell.qml" ] || [ ! -f "$II_QML_DIR/modules/common/widgets/shapes/material-shapes.js" ]; then
    echo "PORTAL_SHELL_STAGE=cloning"
    if [ ! -d "$II_SRC/.git" ] || [ ! -f "$II_SRC/dots/.config/quickshell/ii/shell.qml" ]; then
        # Setup can be cut short at any point. Only a finished clone gets the
        # final name, so what is left of another one never counts.
        rm -rf "$II_SRC" "$II_SRC.part"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git clone --depth 1 --no-tags --recurse-submodules --shallow-submodules "$II_REPO" "$II_SRC.part"
        mv "$II_SRC.part" "$II_SRC"
    else
        if [ "$rebuild" -eq 1 ]; then
            runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
                git -C "$II_SRC" pull --ff-only || true
        fi
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$II_SRC" submodule update --init --recursive --depth 1 || true
    fi

    echo "PORTAL_SHELL_STAGE=deploying"
    if [ -d "$II_SRC/dots/.config/quickshell/ii" ]; then
        rm -rf "$II_QML_DIR" "$II_QML_DIR.part"
        cp -a "$II_SRC/dots/.config/quickshell/ii" "$II_QML_DIR.part"
        mv "$II_QML_DIR.part" "$II_QML_DIR"
    fi
    if [ -d "$II_SRC/dots/.config/hypr" ]; then
        # custom/ holds the user's own settings once it exists.
        kept_custom=
        if [ -d "$II_HYPR_DIR/custom" ]; then
            kept_custom="$II_HYPR_DIR/.custom.kept"
            rm -rf "$kept_custom"
            cp -a "$II_HYPR_DIR/custom" "$kept_custom"
        fi
        cp -a "$II_SRC/dots/.config/hypr/." "$II_HYPR_DIR/"
        if [ -n "$kept_custom" ]; then
            cp -a "$kept_custom/." "$II_HYPR_DIR/custom/"
            rm -rf "$kept_custom"
        fi
        # Ensure all bundled scripts are executable.
        find "$II_HYPR_DIR" "$II_QML_DIR" -name '*.sh' -exec chmod +x {} + 2>/dev/null || true
    fi
    # Deploy matugen templates if absent so dynamic color generation works.
    if [ -d "$II_SRC/dots/.config/matugen" ] && [ ! -d "$DESKTOP_HOME/.config/matugen" ]; then
        cp -a "$II_SRC/dots/.config/matugen" "$DESKTOP_HOME/.config/matugen"
    fi
fi

if [ ! -f "$II_QML_DIR/shell.qml" ]; then
    echo "portal-setup-illogical-impulse: Quickshell ii QML missing after deploy" >&2
    exit 1
fi

# 2. Install the variable fonts ii names in its appearance settings.
echo "PORTAL_SHELL_STAGE=fonts"
FONT_DIR="$DESKTOP_HOME/.local/share/fonts/material-symbols"
fetch_font() {
    [ -s "$FONT_DIR/$1" ] && return 0
    curl -fsSL --retry 2 "$2" -o "$FONT_DIR/$1.tmp" 2>/dev/null \
        && mv -f "$FONT_DIR/$1.tmp" "$FONT_DIR/$1" \
        || rm -f "$FONT_DIR/$1.tmp"
}
google_fonts=https://raw.githubusercontent.com/google/fonts/main/ofl
fetch_font MaterialSymbolsRounded.ttf \
    "https://raw.githubusercontent.com/google/material-design-icons/master/variablefont/MaterialSymbolsRounded%5BFILL%2CGRAD%2Copsz%2Cwght%5D.ttf"
fetch_font Rubik.ttf "$google_fonts/rubik/Rubik%5Bwght%5D.ttf"
fetch_font GoogleSansFlex.ttf \
    "$google_fonts/googlesansflex/GoogleSansFlex%5BROND%2Copsz%2Cslnt%2Cwdth%2Cwght%5D.ttf"
fetch_font ReadexPro.ttf "$google_fonts/readexpro/ReadexPro%5BHEXP%2Cwght%5D.ttf"
fetch_font SpaceGrotesk.ttf "$google_fonts/spacegrotesk/SpaceGrotesk%5Bwght%5D.ttf"
if command -v fc-cache >/dev/null 2>&1; then
    runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" fc-cache -f "$FONT_DIR" >/dev/null 2>&1 || true
fi

# 3. Provision the Python venv behind ii's colors, wallpaper analysis and
# thumbnails. materialyoucolor has no ARM wheel, and Arch Linux ARM's Python
# names distcc's compiler, so say which compiler to build it with.
echo "PORTAL_SHELL_STAGE=python"
in_venv() {
    runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" CC=gcc CXX=g++ "$@"
}
# The color libraries change their interfaces, so take the versions ii names; the
# others need a version with a wheel for Arch's current Python.
ii_pin() {
    grep -m1 "^$1==" "$II_SRC/sdata/uv/requirements.txt" 2>/dev/null | cut -d' ' -f1 | grep . || echo "$1"
}
if ! in_venv "$II_VENV/bin/python" -c 'import cv2, materialyoucolor' >/dev/null 2>&1; then
    in_venv uv venv --clear --system-site-packages "$II_VENV" || true
    in_venv uv pip install --python "$II_VENV/bin/python" \
        "$(ii_pin materialyoucolor)" "$(ii_pin material-color-utilities)" opencv-contrib-python \
        numpy pillow click loguru tqdm setproctitle \
        || echo "portal-setup-illogical-impulse: colors from the wallpaper will be limited" >&2
    # Its D-Bus binding comes from the python-dbus package.
    in_venv uv pip install --no-deps --python "$II_VENV/bin/python" \
        "$(ii_pin kde-material-you-colors)" || true
fi

# 4. Seed wallpapers and XDG portal preference.
echo "PORTAL_SHELL_STAGE=configuring"
if [ -z "$(ls -A "$WALLPAPER_DIR" 2>/dev/null || true)" ]; then
    [ -f /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png "$WALLPAPER_DIR/plasma-next-dark.png"
    [ -f /usr/share/wallpapers/Next/contents/images/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images/5120x2880.png "$WALLPAPER_DIR/plasma-next-light.png"
    # The small Arch base has no Plasma wallpapers; Hyprland brings its own.
    for wallpaper in /usr/share/hypr/wall[0-9].png; do
        [ -f "$wallpaper" ] && ln -sf "$wallpaper" "$WALLPAPER_DIR/hyprland-${wallpaper##*/}"
    done
fi
if [ ! -f "$PORTAL_XDG_DIR/hyprland-portals.conf" ]; then
    cat > "$PORTAL_XDG_DIR/hyprland-portals.conf" <<'EOF'
[preferred]
default=hyprland;kde;gtk
org.freedesktop.impl.portal.FileChooser=kde;gtk
EOF
    chmod 0644 "$PORTAL_XDG_DIR/hyprland-portals.conf"
fi

# 5. Add Portal-compatible overrides in the isolated custom/ directory so upstream
# scripts resolve inside ~/.config/portal-hypr/illogical-impulse and work cleanly
# on Android tablets (no systemd/geoclue/hypridle lock loops, Konsole/Dolphin/Firefox).
mkdir -p "$II_HYPR_DIR/custom"
if [ ! -f "$II_HYPR_DIR/custom/portal-overrides.lua" ]; then
    cat > "$II_HYPR_DIR/custom/portal-overrides.lua" <<'EOF'
-- Portal Android guest integration for Illogical Impulse.
local home = os.getenv("HOME") or "/home/desktop"
hl.env("qsConfig", "ii")
hl.env("ILLOGICAL_IMPULSE_VIRTUAL_ENV", home .. "/.local/state/quickshell/.venv")

hl.config({
  xwayland = {
    force_zero_scaling = true,
  },
  misc = {
    force_default_wallpaper = 0,
    disable_hyprland_logo = true,
    disable_splash_rendering = true,
  },
})

-- Clean Portal logout shortcut.
hl.bind("SUPER + SHIFT + E", hl.dsp.exit())
EOF
    chmod 0644 "$II_HYPR_DIR/custom/portal-overrides.lua"
fi

# Patch the isolated entrypoint to load portal-overrides.lua and reference its
# isolated directory for bundled helper scripts (leaving upstream src untouched).
if [ -f "$II_HYPR_DIR/hyprland.lua" ] && ! grep -q "portal-overrides" "$II_HYPR_DIR/hyprland.lua"; then
    cat >> "$II_HYPR_DIR/hyprland.lua" <<'EOF'

-- Portal integration overrides (keeps upstream dots untouched)
if is_file_exists(HOME .. "/.config/portal-hypr/illogical-impulse/custom/portal-overrides.lua") then
    dofile(HOME .. "/.config/portal-hypr/illogical-impulse/custom/portal-overrides.lua")
end
EOF
fi

# ii's settings app, wallpaper colors and volume mixer button, and its guide to
# customizing, all use ~/.config/hypr/{hyprland,hyprlock,custom}, while Hyprland
# loads ii's files from the isolated directory. Make them the same files.
mkdir -p "$DESKTOP_HOME/.config/hypr"
for name in hyprland hyprlock custom; do
    shared="$DESKTOP_HOME/.config/hypr/$name"
    [ -L "$shared" ] && continue
    mkdir -p "$II_HYPR_DIR/$name"
    if [ -d "$shared" ]; then
        # Keep what ii or the user wrote there, but not ii's comment-only stubs.
        for stub in "$shared"/*.lua; do
            if [ -f "$stub" ] && ! grep -qvE '^[[:space:]]*(--.*)?$' "$stub"; then
                rm -f "$stub"
            fi
        done
        cp -a "$shared/." "$II_HYPR_DIR/$name/"
        rm -rf "$shared"
    fi
    ln -s "$II_HYPR_DIR/$name" "$shared"
    chown -h 1000:1000 "$shared" "$DESKTOP_HOME/.config/hypr" 2>/dev/null || true
done
if [ -d "$II_HYPR_DIR/hyprland" ]; then
    # Disable hypridle auto-lock and easyeffects/geoclue in the isolated execs.lua
    # so Android handles screen wake/locking and PipeWire stays clean.
    if [ -f "$II_HYPR_DIR/hyprland/execs.lua" ]; then
        sed -i \
            -e 's|^\([[:space:]]*hl\.exec_cmd("hypridle")\)|-- \1|' \
            -e 's|^\([[:space:]]*hl\.exec_cmd("easyeffects\)|-- \1|' \
            -e 's|^\([[:space:]]*hl\.exec_cmd("gnome-keyring-daemon\)|-- \1|' \
            -e 's|^\([[:space:]]*hl\.exec_cmd(".*/start_geoclue_agent\.sh\)|-- \1|' \
            -e 's|^\([[:space:]]*hl\.exec_cmd(".*/scripts/true"\)|-- \1|' \
            "$II_HYPR_DIR/hyprland/execs.lua" 2>/dev/null || true
    fi
fi

# Generate initial Material You colors from ii's default wallpaper if not yet present.
DEFAULT_WP="$II_QML_DIR/assets/images/default_wallpaper.png"
if [ ! -s "$DESKTOP_HOME/.local/state/quickshell/user/generated/material_colors.scss" ] \
    && [ -f "$DEFAULT_WP" ] \
    && [ -x "$II_QML_DIR/scripts/colors/switchwall.sh" ]; then
    runuser -u "$DESKTOP_USER" -- env \
        HOME="$DESKTOP_HOME" \
        ILLOGICAL_IMPULSE_VIRTUAL_ENV="$II_VENV" \
        PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
        "$II_QML_DIR/scripts/colors/switchwall.sh" --noswitch "$DEFAULT_WP" >/dev/null 2>&1 || true
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.local/share/illogical-impulse" \
        "$DESKTOP_HOME/.config/quickshell" \
        "$II_HYPR_DIR" \
        "$DESKTOP_HOME/.local/state/quickshell" \
        "$DESKTOP_HOME/.local/share/fonts" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

printf 'illogical-impulse\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
