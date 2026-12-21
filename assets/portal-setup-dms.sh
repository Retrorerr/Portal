#!/bin/sh
# Idempotent Portal setup for Dux / DankMaterialShell (DMS) on direct-Anland
# Hyprland for Arch Linux ARM workspaces.
# Configures DMS headless Hyprland Lua fragments, isolated Portal Hyprland
# entry config (~/.config/portal-hypr/dms/hyprland.lua), bundled wallpapers,
# Portal-appropriate default settings (only if absent), and activates `dms`
# in /var/lib/localdesktop/desktop-shell.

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

if [ ! -x /usr/bin/Hyprland ] || [ ! -x /usr/bin/dms ] || [ ! -x /usr/bin/quickshell ]; then
    echo "portal-setup-dms: hyprland, dms or quickshell missing" >&2
    exit 1
fi

chown 0:0 /usr/bin/quickshell /usr/bin/dms /usr/bin/Hyprland 2>/dev/null || true
if [ ! -e /usr/bin/qs ] && [ ! -e /usr/local/bin/qs ]; then
    ln -sf /usr/bin/quickshell /usr/local/bin/qs
fi

PORTAL_HYPR_DIR="$DESKTOP_HOME/.config/portal-hypr/dms"
WALLPAPER_DIR="$DESKTOP_HOME/Pictures/Wallpapers"
PORTAL_XDG_DIR="$DESKTOP_HOME/.config/xdg-desktop-portal"
DMS_CFG_DIR="$DESKTOP_HOME/.config/DankMaterialShell"

mkdir -p "$PORTAL_HYPR_DIR" \
         "$DESKTOP_HOME/.config/hypr/dms" \
         "$DMS_CFG_DIR" \
         "$DESKTOP_HOME/.config/qt6ct/colors" \
         "$DESKTOP_HOME/.config/gtk-3.0" \
         "$DESKTOP_HOME/.config/gtk-4.0" \
         "$DESKTOP_HOME/.config/dgop" \
         "$DESKTOP_HOME/.local/share/color-schemes" \
         "$WALLPAPER_DIR" \
         "$PORTAL_XDG_DIR" \
         "$DESKTOP_HOME/.local/state/portal" \
         /var/lib/localdesktop
[ -f "$DESKTOP_HOME/.config/qt6ct/qt6ct.conf" ] || touch "$DESKTOP_HOME/.config/qt6ct/qt6ct.conf"

# Seed bundled wallpapers if ~/Pictures/Wallpapers is empty so DMS wallpaper
# picker and Matugen dynamic theming work immediately on first launch.
if [ -z "$(ls -A "$WALLPAPER_DIR" 2>/dev/null || true)" ]; then
    [ -f /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png "$WALLPAPER_DIR/plasma-next-dark.png"
    [ -f /usr/share/wallpapers/Next/contents/images/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images/5120x2880.png "$WALLPAPER_DIR/plasma-next-light.png"
    [ -f /usr/share/noctalia/assets/noctalia-wallpaper.png ] && \
        ln -sf /usr/share/noctalia/assets/noctalia-wallpaper.png "$WALLPAPER_DIR/noctalia-default.png"
    # The small Arch base has no Plasma wallpapers; Hyprland brings its own.
    for wallpaper in /usr/share/hypr/wall[0-9].png; do
        [ -f "$wallpaper" ] && ln -sf "$wallpaper" "$WALLPAPER_DIR/hyprland-${wallpaper##*/}"
    done
fi

# Prefer Hyprland for screencast/global shortcuts and KDE/GTK for FileChooser.
if [ ! -f "$PORTAL_XDG_DIR/hyprland-portals.conf" ]; then
    cat > "$PORTAL_XDG_DIR/hyprland-portals.conf" <<'EOF'
[preferred]
default=hyprland;kde;gtk
org.freedesktop.impl.portal.FileChooser=kde;gtk
EOF
    chmod 0644 "$PORTAL_XDG_DIR/hyprland-portals.conf"
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.config/portal-hypr" \
        "$DESKTOP_HOME/.config/hypr" \
        "$DMS_CFG_DIR" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

# Let DMS deploy its official Hyprland Lua fragments (~/.config/hypr/dms/*.lua)
# non-interactively without systemd integration, preserving existing files.
if [ ! -f "$DESKTOP_HOME/.config/hypr/dms/binds.lua" ] && command -v runuser >/dev/null 2>&1; then
    runuser -u "$DESKTOP_USER" -- env \
        HOME="$DESKTOP_HOME" \
        USER="$DESKTOP_USER" \
        LOGNAME="$DESKTOP_USER" \
        XDG_CONFIG_HOME="$DESKTOP_HOME/.config" \
        PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
        dms setup headless --compositor hyprland --no-systemd --skip-existing >/dev/null 2>&1 || true
fi

# Write isolated Portal Hyprland Lua entry config for DMS (only if absent, so
# user edits persist across restarts and shell switches).
if [ ! -f "$PORTAL_HYPR_DIR/hyprland.lua" ]; then
    cat > "$PORTAL_HYPR_DIR/hyprland.lua" <<'EOF'
-- Portal-managed Hyprland Lua configuration for Dux / DankMaterialShell (DMS).
-- Put personal overrides in ~/.config/portal-hypr/dms/user.lua.

local home = os.getenv("HOME") or "/home/desktop"

local function try_dofile(path)
  local f = io.open(path, "r")
  if f then
    f:close()
    local ok, err = pcall(dofile, path)
    if not ok then
      io.stderr:write("portal-dms: failed loading " .. path .. ": " .. tostring(err) .. "\n")
    end
  end
end

hl.env("QT_QPA_PLATFORM", "wayland;xcb")
hl.env("ELECTRON_OZONE_PLATFORM_HINT", "auto")

-- Core Hyprland look & feel tuned for 144 Hz tablets and DMS Material 3 UI.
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
    rounding = 14,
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
      vibrancy = 0.22,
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
      tap_to_click = true,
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

hl.layer_rule({ match = { namespace = "^(quickshell)$" }, no_anim = true })
hl.layer_rule({ match = { namespace = "^dms:.*" }, no_anim = true })

-- Load DMS-generated Hyprland Lua fragments (colors, layout, binds, rules).
for _, name in ipairs({
  "colors.lua",
  "layout.lua",
  "cursor.lua",
  "windowrules.lua",
  "input.lua",
  "binds.lua",
  "binds-user.lua",
}) do
  try_dofile(home .. "/.config/hypr/dms/" .. name)
end

-- Use the session terminal and file manager.
hl.bind("SUPER + Return", hl.dsp.exec_cmd(os.getenv("TERMINAL") or "foot"))
hl.bind("SUPER + T", hl.dsp.exec_cmd(os.getenv("TERMINAL") or "foot"))
hl.bind("SUPER + E", hl.dsp.exec_cmd([[xdg-open "$HOME"]]))
hl.bind("SUPER + B", hl.dsp.exec_cmd([[gtk-launch "$(xdg-settings get default-web-browser)"]]))
hl.bind("SUPER + Q", hl.dsp.window.close())
hl.bind("SUPER + space", hl.dsp.exec_cmd("dms ipc call spotlight toggle"))
hl.bind("SUPER + A", hl.dsp.exec_cmd("dms ipc call control-center toggle"))
hl.bind("SUPER + V", hl.dsp.exec_cmd("dms ipc call clipboard toggle"))
hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true })
hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true })

-- Start DMS daemon + clipboard watchers cleanly under supervision.
hl.on("hyprland.start", function()
  hl.exec_cmd([[
    state_dir=/var/lib/localdesktop/session
    mkdir -p "$state_dir"
    log="$state_dir/dms-shell.log"
    if command -v wl-paste >/dev/null 2>&1 && command -v cliphist >/dev/null 2>&1; then
      wl-paste --type text --watch cliphist store >/dev/null 2>&1 &
      wl-paste --type image --watch cliphist store >/dev/null 2>&1 &
    fi
    (
      delay=1
      while [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do
        started=$(date +%s)
        dms run >> "$log" 2>&1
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
    chmod 0644 "$PORTAL_HYPR_DIR/hyprland.lua"
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$PORTAL_HYPR_DIR" \
        "$DESKTOP_HOME/.config/hypr" \
        "$DMS_CFG_DIR" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

printf 'dms\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
