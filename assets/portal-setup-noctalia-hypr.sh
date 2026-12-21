#!/bin/sh
# Idempotent Portal setup for Noctalia Shell on direct-Anland Hyprland for
# Arch Linux ARM workspaces.
# Configures Noctalia's encrypted storage key, bundled wallpapers, Portal
# defaults (only if no config exists yet), an isolated 144 Hz Hyprland Lua
# config under ~/.config/portal-hypr/noctalia-hypr/hyprland.lua, and activates
# `noctalia-hypr` in /var/lib/localdesktop/desktop-shell.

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
HYPR_DIR="$DESKTOP_HOME/.config/portal-hypr/noctalia-hypr"
WALLPAPER_DIR="$DESKTOP_HOME/Pictures/Wallpapers"
PORTAL_XDG_DIR="$DESKTOP_HOME/.config/xdg-desktop-portal"

if [ ! -x /usr/bin/Hyprland ] || [ ! -x "$NOCTALIA_BIN" ]; then
    echo "portal-setup-noctalia-hypr: Hyprland or $NOCTALIA_BIN missing" >&2
    exit 1
fi

chown 0:0 "$NOCTALIA_BIN" /usr/bin/Hyprland 2>/dev/null || true

mkdir -p "$DESKTOP_HOME/.config/noctalia" \
         "$DESKTOP_HOME/.config/gtk-3.0" \
         "$DESKTOP_HOME/.config/gtk-4.0" \
         "$DESKTOP_HOME/.local/share/color-schemes" \
         "$DESKTOP_HOME/.local/state/noctalia" \
         "$HYPR_DIR" \
         "$WALLPAPER_DIR" \
         "$PORTAL_XDG_DIR" \
         /var/lib/localdesktop

# Provision a 64-character lowercase hex storage key for Noctalia's encrypted
# notification/clipboard storage so it never prompts for a keyring wizard.
storage_key="$DESKTOP_HOME/.local/state/noctalia/storage.key"
if [ ! -s "$storage_key" ]; then
    od -An -tx1 -N32 /dev/urandom | tr -d ' \n' > "$storage_key"
    printf '\n' >> "$storage_key"
    chmod 0600 "$storage_key"
fi

if [ -z "$(ls -A "$WALLPAPER_DIR" 2>/dev/null || true)" ]; then
    [ -f /usr/share/noctalia/assets/noctalia-wallpaper.png ] && \
        ln -sf /usr/share/noctalia/assets/noctalia-wallpaper.png "$WALLPAPER_DIR/noctalia-default.png"
    [ -f /usr/share/wallpapers/Next/contents/images/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images/5120x2880.png "$WALLPAPER_DIR/plasma-next-light.png"
    [ -f /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png ] && \
        ln -sf /usr/share/wallpapers/Next/contents/images_dark/5120x2880.png "$WALLPAPER_DIR/plasma-next-dark.png"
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

# Seed Portal defaults only when the user has not created any *.toml in
# ~/.config/noctalia/ yet. Logout command works cleanly on both Hyprland and KDE.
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
command = "sh -c 'if [ \"\$XDG_CURRENT_DESKTOP\" = Hyprland ]; then hyprctl dispatch \"hl.dsp.exit()\"; else qdbus6 org.kde.Shutdown /Shutdown logout; fi'"
enabled = true
shortcut = "1"

[[shell.session.actions]]
action = "shutdown"
command = "sh -c 'if [ \"\$XDG_CURRENT_DESKTOP\" = Hyprland ]; then hyprctl dispatch \"hl.dsp.exit()\"; else qdbus6 org.kde.Shutdown /Shutdown logout; fi'"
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

# Isolated 144 Hz Hyprland Lua config tailored for Noctalia.
if [ ! -f "$HYPR_DIR/hyprland.lua" ]; then
    cat > "$HYPR_DIR/hyprland.lua" <<'EOF'
-- Portal-managed Hyprland Lua configuration for Noctalia Shell.
-- Put personal overrides in ~/.config/portal-hypr/noctalia-hypr/user.lua.

hl.config({
  general = {
    gaps_in = 6,
    gaps_out = 12,
    border_size = 2,
    col = {
      active_border = { colors = { "rgba(e8c07dee)", "rgba(8b7ce8ee)" }, angle = 45 },
      inactive_border = "rgba(59595966)",
    },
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
      vibrancy = 0.25,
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

-- Essential tablet/desktop keybinds.
hl.bind("SUPER + Return", hl.dsp.exec_cmd(os.getenv("TERMINAL") or "foot"))
hl.bind("SUPER + E", hl.dsp.exec_cmd([[xdg-open "$HOME"]]))
hl.bind("SUPER + B", hl.dsp.exec_cmd([[gtk-launch "$(xdg-settings get default-web-browser)"]]))
hl.bind("SUPER + space", hl.dsp.exec_cmd("noctalia msg launcher-toggle"))
hl.bind("SUPER + N", hl.dsp.exec_cmd("noctalia msg control-center-toggle"))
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
    log="$state_dir/noctalia-shell.log"
    (
      delay=1
      while [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do
        started=$(date +%s)
        /usr/bin/noctalia >> "$log" 2>&1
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
    chmod 0644 "$HYPR_DIR/hyprland.lua"
fi

if id -u "$DESKTOP_USER" >/dev/null 2>&1; then
    chown -R 1000:1000 \
        "$DESKTOP_HOME/.config/noctalia" \
        "$DESKTOP_HOME/.local/state/noctalia" \
        "$HYPR_DIR" \
        "$WALLPAPER_DIR" \
        "$PORTAL_XDG_DIR" 2>/dev/null || true
fi

printf 'noctalia-hypr\n' > "$SHELL_STATE.tmp"
chmod 0644 "$SHELL_STATE.tmp"
mv -f "$SHELL_STATE.tmp" "$SHELL_STATE"
