#!/bin/sh
# Idempotent Portal setup for Ambxst (Axenide/Ambxst) on direct-Anland
# Hyprland for Arch Linux ARM workspaces.
# Clones upstream Axenide/Ambxst, installs official prebuilt linux-arm64
# ambxst + axctl binaries (with SHA-256 verification), installs Phosphor Icons
# fonts, generates an isolated Hyprland Lua config under
# ~/.config/portal-hypr/ambxst/hyprland.lua, and activates `ambxst` in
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
AMBXST_REPO="https://github.com/Axenide/Ambxst.git"
AMBXST_SRC="$DESKTOP_HOME/.local/src/ambxst"
AMBXST_SHARE="$DESKTOP_HOME/.local/share/ambxst"
AMBXST_HYPR_DIR="$DESKTOP_HOME/.config/portal-hypr/ambxst"
WALLPAPER_DIR="$DESKTOP_HOME/Pictures/Wallpapers"
PORTAL_XDG_DIR="$DESKTOP_HOME/.config/xdg-desktop-portal"

rebuild=0
if [ "${1:-}" = "--rebuild" ]; then
    rebuild=1
fi

if [ ! -x /usr/bin/Hyprland ] || [ ! -x /usr/bin/quickshell ]; then
    echo "portal-setup-ambxst: hyprland or quickshell missing" >&2
    exit 1
fi

chown 0:0 /usr/bin/quickshell /usr/bin/Hyprland 2>/dev/null || true
if [ ! -e /usr/bin/qs ] && [ ! -e /usr/local/bin/qs ]; then
    ln -sf /usr/bin/quickshell /usr/local/bin/qs
fi

mkdir -p "$DESKTOP_HOME/.local/src" \
         "$AMBXST_SHARE" \
         "$AMBXST_HYPR_DIR" \
         "$DESKTOP_HOME/.config/ambxst" \
         "$DESKTOP_HOME/.local/share/fonts/phosphor" \
         "$DESKTOP_HOME/.local/share/applications" \
         "$WALLPAPER_DIR" \
         "$PORTAL_XDG_DIR" \
         /var/lib/localdesktop

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.local/src" \
        "$AMBXST_SHARE" \
        "$DESKTOP_HOME/.config/portal-hypr" \
        "$DESKTOP_HOME/.config/ambxst" \
        "$DESKTOP_HOME/.local/share/fonts" \
        "$DESKTOP_HOME/.local/share/applications" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

# 1. Shallow clone upstream Ambxst QML shell sources.
if [ "$rebuild" -eq 1 ] || [ ! -f "$AMBXST_SRC/shell.qml" ]; then
    echo "PORTAL_SHELL_STAGE=cloning"
    if [ ! -d "$AMBXST_SRC/.git" ] || [ ! -f "$AMBXST_SRC/shell.qml" ]; then
        # Setup can be cut short at any point. Only a finished clone gets the
        # final name, so what is left of another one never counts.
        rm -rf "$AMBXST_SRC" "$AMBXST_SRC.part"
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git clone --depth 1 --no-tags "$AMBXST_REPO" "$AMBXST_SRC.part"
        mv "$AMBXST_SRC.part" "$AMBXST_SRC"
    else
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" \
            git -C "$AMBXST_SRC" pull --ff-only || true
    fi
fi
printf '%s\n' "$AMBXST_SRC" > "$AMBXST_SHARE/shell_repo"

# 2. Download official prebuilt linux-arm64 ambxst binary with SHA-256 verification.
if [ "$rebuild" -eq 1 ] || [ ! -x /usr/local/bin/ambxst ]; then
    echo "PORTAL_SHELL_STAGE=binaries"
    tmp_bin=$(mktemp -d)
    trap 'rm -rf "$tmp_bin"' EXIT
    base_url="https://github.com/Axenide/Ambxst/releases/latest/download"
    curl -fsSL --retry 3 "$base_url/ambxst-linux-arm64" -o "$tmp_bin/ambxst-linux-arm64"
    curl -fsSL --retry 3 "$base_url/SHA256SUMS" -o "$tmp_bin/SHA256SUMS"
    (cd "$tmp_bin" && sha256sum --check --ignore-missing SHA256SUMS >/dev/null)
    install -m 0755 "$tmp_bin/ambxst-linux-arm64" /usr/local/bin/ambxst
    rm -rf "$tmp_bin"
    trap - EXIT
fi

# 3. Download official prebuilt axctl linux-arm64 binary if not yet installed.
if [ "$rebuild" -eq 1 ] || [ ! -x /usr/local/bin/axctl ]; then
    tmp_ax=$(mktemp -d)
    trap 'rm -rf "$tmp_ax"' EXIT
    # Not through GitHub's API: that refuses an address after 60 requests an hour.
    curl -fsSL --retry 3 "https://github.com/Axenide/axctl/releases/latest/download/axctl_linux_arm64" \
        -o "$tmp_ax/axctl"
    install -m 0755 "$tmp_ax/axctl" /usr/local/bin/axctl
    rm -rf "$tmp_ax"
    trap - EXIT
fi

if [ ! -x /usr/local/bin/ambxst ] || [ ! -f "$AMBXST_SRC/shell.qml" ]; then
    echo "portal-setup-ambxst: ambxst binary or shell.qml missing after setup" >&2
    exit 1
fi

# 4. Install Phosphor Icons font (required for Ambxst UI glyphs).
echo "PORTAL_SHELL_STAGE=fonts"
FONT_DIR="$DESKTOP_HOME/.local/share/fonts/phosphor"
if [ -z "$(ls -A "$FONT_DIR" 2>/dev/null || true)" ]; then
    tmp_f=$(mktemp -d)
    trap 'rm -rf "$tmp_f"' EXIT
    if curl -fsSL --retry 2 "https://github.com/phosphor-icons/web/archive/refs/tags/v2.1.2.zip" -o "$tmp_f/phosphor.zip"; then
        unzip -q "$tmp_f/phosphor.zip" -d "$tmp_f"
        find "$tmp_f" -name '*.ttf' -exec cp {} "$FONT_DIR/" \;
    fi
    rm -rf "$tmp_f"
    trap - EXIT
    if command -v fc-cache >/dev/null 2>&1; then
        runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" fc-cache -f "$FONT_DIR" >/dev/null 2>&1 || true
    fi
fi

# The lock screen's clock face.
CLOCK_FONT="$DESKTOP_HOME/.local/share/fonts/LeagueGothic.ttf"
if [ ! -s "$CLOCK_FONT" ]; then
    curl -fsSL --retry 2 \
        "https://raw.githubusercontent.com/google/fonts/main/ofl/leaguegothic/LeagueGothic%5Bwdth%5D.ttf" \
        -o "$CLOCK_FONT.tmp" 2>/dev/null \
        && mv -f "$CLOCK_FONT.tmp" "$CLOCK_FONT" \
        || rm -f "$CLOCK_FONT.tmp"
fi

# 5. Seed wallpapers, mod handler desktop entry, and XDG portal preference.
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
if [ -f "$AMBXST_SRC/assets/ambxst/ambxst-mod-handler.desktop" ]; then
    install -m 0644 "$AMBXST_SRC/assets/ambxst/ambxst-mod-handler.desktop" \
        "$DESKTOP_HOME/.local/share/applications/ambxst-mod-handler.desktop"
fi
if [ ! -f "$PORTAL_XDG_DIR/hyprland-portals.conf" ]; then
    cat > "$PORTAL_XDG_DIR/hyprland-portals.conf" <<'EOF'
[preferred]
default=hyprland;kde;gtk
org.freedesktop.impl.portal.FileChooser=kde;gtk
EOF
    chmod 0644 "$PORTAL_XDG_DIR/hyprland-portals.conf"
fi

# 6. Write isolated Portal Hyprland Lua config for Ambxst (only if absent).
if [ ! -f "$AMBXST_HYPR_DIR/hyprland.lua" ]; then
    cat > "$AMBXST_HYPR_DIR/hyprland.lua" <<'EOF'
-- Portal-managed Hyprland Lua configuration for Ambxst.
-- Put personal overrides in ~/.config/portal-hypr/ambxst/user.lua.

local home = os.getenv("HOME") or "/home/desktop"

local function try_dofile(path)
  local f = io.open(path, "r")
  if f then
    f:close()
    local ok, err = pcall(dofile, path)
    if not ok then
      io.stderr:write("portal-ambxst: failed loading " .. path .. ": " .. tostring(err) .. "\n")
    end
  end
end

hl.config({
  general = {
    gaps_in = 5,
    gaps_out = 10,
    border_size = 2,
    resize_on_border = true,
    allow_tearing = false,
    layout = "dwindle",
  },
  decoration = {
    rounding = 16,
    active_opacity = 1.0,
    inactive_opacity = 0.96,
    shadow = {
      enabled = true,
      range = 20,
      render_power = 3,
      color = "rgba(00000048)",
    },
    blur = {
      enabled = true,
      size = 6,
      passes = 2,
      vibrancy = 0.2,
      new_optimizations = true,
    },
  },
  animations = {
    enabled = true,
  },
  dwindle = {
    preserve_split = true,
  },
  misc = {
    force_default_wallpaper = 0,
    disable_hyprland_logo = true,
    disable_splash_rendering = true,
  },
  input = {
    follow_mouse = 1,
    sensitivity = 0,
    touchpad = {
      natural_scroll = true,
    },
  },
  xwayland = {
    force_zero_scaling = true,
  },
})

hl.animation({ leaf = "windowsIn", enabled = true, speed = 3.5, bezier = "default" })
hl.animation({ leaf = "windowsOut", enabled = true, speed = 3.5, bezier = "default" })
hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, bezier = "default" })
hl.animation({ leaf = "workspaces", enabled = true, speed = 5, bezier = "default" })
hl.animation({ leaf = "fade", enabled = true, speed = 3, bezier = "default" })
hl.animation({ leaf = "border", enabled = true, speed = 3, bezier = "default" })

-- Source Ambxst's generated Hyprland Lua integration if present.
try_dofile(home .. "/.local/share/ambxst/hyprland.lua")

-- Essential tablet/desktop keybinds.
hl.bind("SUPER + Return", hl.dsp.exec_cmd(os.getenv("TERMINAL") or "foot"))
hl.bind("SUPER + E", hl.dsp.exec_cmd([[xdg-open "$HOME"]]))
hl.bind("SUPER + B", hl.dsp.exec_cmd([[gtk-launch "$(xdg-settings get default-web-browser)"]]))
hl.bind("SUPER + Q", hl.dsp.window.close())
hl.bind("SUPER + V", hl.dsp.window.float({ action = "toggle" }))
hl.bind("SUPER + F", hl.dsp.window.fullscreen({ mode = "fullscreen", action = "toggle" }))
hl.bind("SUPER + SHIFT + E", hl.dsp.exit())

for i = 1, 5 do
  hl.bind("SUPER + " .. tostring(i), hl.dsp.focus({ workspace = tostring(i) }))
  hl.bind("SUPER + SHIFT + " .. tostring(i), hl.dsp.window.move({ workspace = tostring(i) }))
end

hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true })
hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true })

hl.on("hyprland.start", function()
  hl.exec_cmd([[
    state_dir=/var/lib/localdesktop/session
    mkdir -p "$state_dir"
    log="$state_dir/ambxst-shell.log"
    if command -v wl-paste >/dev/null 2>&1 && command -v cliphist >/dev/null 2>&1; then
      wl-paste --type text --watch cliphist store >/dev/null 2>&1 &
      wl-paste --type image --watch cliphist store >/dev/null 2>&1 &
    fi
    (
      delay=1
      while [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do
        started=$(date +%s)
        /usr/local/bin/ambxst >> "$log" 2>&1
        rc=$?
        [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ] || break
        [ "$rc" -eq 0 ] && break
        now=$(date +%s)
        [ $((now - started)) -ge 60 ] && delay=1
        sleep "$delay"
        [ "$delay" -ge 8 ] || delay=$((delay * 2))
      done
    ) &
  ]])
end)
EOF
    chmod 0644 "$AMBXST_HYPR_DIR/hyprland.lua"
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$AMBXST_SRC" \
        "$AMBXST_SHARE" \
        "$AMBXST_HYPR_DIR" \
        "$DESKTOP_HOME/.config/ambxst" \
        "$DESKTOP_HOME/.local/share/fonts" \
        "$DESKTOP_HOME/.local/share/applications" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

printf 'ambxst\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
