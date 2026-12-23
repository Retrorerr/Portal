#!/bin/sh
# Seed a minimal, editable Hyprland desktop. Re-selecting Vanilla must never
# overwrite a user's configuration or the dotfiles of another desktop.
set -eu
state=/var/lib/localdesktop
user=desktop
if [ -r "$state/desktop-user" ]; then
    name=$(tr -d ' \t\r\n' < "$state/desktop-user")
    case "$name" in
        ""|root|*[!a-z0-9_-]*) ;;
        *) user=$name ;;
    esac
fi
dir="/home/$user/.config/portal-hypr/vanilla"
for tool in Hyprland waybar nwg-drawer mako; do
    if [ ! -x "/usr/bin/$tool" ]; then
        echo "Vanilla Hyprland requires $tool" >&2
        exit 1
    fi
done

mkdir -p "$dir" "$state"
# Commit each default only after a complete write so setup can be resumed.
seed() {
    file=$dir/$1
    if [ ! -e "$file" ] && [ ! -L "$file" ]; then
        tmp=$(mktemp "$dir/.seed.XXXXXX")
        cat > "$tmp"
        chmod "$2" "$tmp"
        chown "$user:" "$tmp"
        mv "$tmp" "$file"
    fi
}
chown "$user:" "$dir" "$dir/.."

seed hyprland.lua 644 <<'LUA'
-- Portal handles the display, keyboard and session. Personal overrides in
-- user.lua load last. Keep the upstream dwindle layout and gradient border.
hl.config({
  general = {
    gaps_in = 5, gaps_out = 20, border_size = 2,
    col = {
      active_border = { colors = { "rgba(33ccffee)", "rgba(00ff99ee)" }, angle = 45 },
      inactive_border = "rgba(595959aa)",
    },
    resize_on_border = true, layout = "dwindle",
  },
  decoration = {
    rounding = 10,
    shadow = { enabled = true, range = 4, render_power = 3, color = "rgba(1a1a1aee)" },
    blur = { enabled = true, size = 3, passes = 1, vibrancy = 0.1696 },
  },
  animations = { enabled = true },
  dwindle = { preserve_split = true },
  misc = { disable_splash_rendering = true },
  xwayland = { force_zero_scaling = true },
})

local launcher = hl.dsp.exec_cmd('sh "$HOME/.config/portal-hypr/vanilla/launcher"')
hl.bind("SUPER + space", launcher)
hl.bind("SUPER + R", launcher)
hl.bind("SUPER + Return", hl.dsp.exec_cmd(os.getenv("TERMINAL") or "foot"))
hl.bind("SUPER + E", hl.dsp.exec_cmd([[xdg-open "$HOME"]]))
hl.bind("SUPER + Q", hl.dsp.window.close())
hl.bind("SUPER + V", hl.dsp.window.float({ action = "toggle" }))
hl.bind("SUPER + F", hl.dsp.window.fullscreen({ mode = "fullscreen", action = "toggle" }))
hl.bind("SUPER + SHIFT + E", hl.dsp.exit())
-- Print saves the screen, Super+Shift+S an area. Both also copy it.
hl.bind("Print", hl.dsp.exec_cmd('sh "$HOME/.config/portal-hypr/vanilla/screenshot"'))
hl.bind("SUPER + SHIFT + S", hl.dsp.exec_cmd('sh "$HOME/.config/portal-hypr/vanilla/screenshot" area'))
hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true })
hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true })
for _, direction in ipairs({ "left", "right", "up", "down" }) do
  hl.bind("SUPER + " .. direction, hl.dsp.focus({ direction = direction }))
end
for i = 1, 10 do
  local key = tostring(i % 10)
  hl.bind("SUPER + " .. key, hl.dsp.focus({ workspace = tostring(i) }))
  hl.bind("SUPER + SHIFT + " .. key, hl.dsp.window.move({ workspace = tostring(i) }))
end

hl.on("hyprland.start", function()
  hl.exec_cmd('mako -c "$HOME/.config/portal-hypr/vanilla/mako.conf"')
  hl.exec_cmd([[
    dir="$HOME/.config/portal-hypr/vanilla"
    exec waybar -c "$dir/waybar.json" -s "$dir/style.css"
  ]])
end)
LUA

seed waybar.json 644 <<'JSON'
{
  "layer": "top",
  "height": 44,
  "modules-left": ["custom/apps", "hyprland/workspaces"],
  "modules-center": ["clock"],
  "modules-right": ["tray", "pulseaudio", "battery", "custom/close"],
  "custom/apps": {
    "format": "Apps",
    "tooltip": false,
    "on-click": "sh \"$HOME/.config/portal-hypr/vanilla/launcher\""
  },
  "custom/close": {
    "format": "\u00d7",
    "tooltip-format": "Close the active window",
    "on-click": "hyprctl dispatch 'hl.dsp.window.close()'"
  },
  "hyprland/workspaces": {
    "format": "{name}",
    "persistent-workspaces": {"*": 3},
    "on-click": "activate",
    "disable-scroll": true
  },
  "clock": {"format": "{:%a  %H:%M}", "tooltip-format": "{:%A, %e %B}"},
  "tray": {"icon-size": 20, "spacing": 12},
  "pulseaudio": {
    "format": "Vol {volume}%",
    "format-muted": "Muted",
    "tooltip-format": "Click to mute, scroll to change the volume",
    "on-click": "pactl set-sink-mute @DEFAULT_SINK@ toggle"
  },
  "battery": {
    "format": "Bat {capacity}%",
    "format-charging": "Bat {capacity}% +",
    "states": {"low": 15}
  }
}
JSON

seed style.css 644 <<'CSS'
* { font-family: "Noto Sans", sans-serif; font-size: 14px; font-weight: 600; }
window#waybar { background: rgba(12, 21, 30, 0.94); color: #ecf6ff; }
#custom-apps {
  margin: 5px 8px;
  padding: 0 16px;
  border-radius: 11px;
  background: linear-gradient(120deg, #69d9ff, #6df5bb);
  color: #0c1923;
}
#workspaces button {
  min-width: 44px; padding: 0; border: none; border-radius: 0;
  color: #a8bbca; background: transparent; box-shadow: none;
}
#workspaces button.active { color: #72f2d1; box-shadow: inset 0 -3px #72f2d1; }
#workspaces button:hover, #pulseaudio:hover { background: rgba(123, 224, 245, 0.12); }
#tray, #pulseaudio, #battery { padding: 0 10px; }
#pulseaudio.muted, #battery.low:not(.charging) { color: #ffaf96; }
#custom-close { min-width: 44px; font-size: 20px; }
#custom-close:hover { background: rgba(255, 175, 150, 0.2); }
CSS

# mako's own defaults never dismiss a notification.
seed mako.conf 644 <<'CONF'
font=Noto Sans 11
background-color=#0c151ef0
text-color=#ecf6ff
border-color=#69d9ff
border-size=1
border-radius=14
padding=12
margin=12
width=360
height=160
default-timeout=6000
on-touch=dismiss

[urgency=critical]
border-color=#ffaf96
default-timeout=0
CONF

seed screenshot 755 <<'SH'
#!/bin/sh
dir=$(xdg-user-dir PICTURES 2>/dev/null)/Screenshots
mkdir -p "$dir" || exit 1
file=$dir/$(date +%Y-%m-%d_%H-%M-%S).png
if [ "${1:-}" = area ]; then
    area=$(slurp) || exit 0
    grim -g "$area" "$file" || exit 1
else
    grim "$file" || exit 1
fi
wl-copy --type image/png < "$file"
notify-send -a Screenshot "Screenshot saved" "$file"
SH

seed drawer.css 644 <<'CSS'
window { background-color: rgba(10, 20, 29, 0.96); color: #ecf6ff; }
entry {
  min-height: 44px; padding: 0 16px; border-radius: 16px;
  background: #182935; color: #ecf6ff; border: 1px solid #405562;
}
entry:focus { border-color: #72f2d1; box-shadow: none; }
button, image { background: none; border: none; box-shadow: none; color: #ecf6ff; }
button { min-height: 44px; min-width: 44px; border-radius: 14px; }
button:hover, button:focus { background: rgba(105, 217, 255, 0.12); }
button:active { background: rgba(109, 245, 187, 0.22); }
#pinned-box { padding-bottom: 10px; border-bottom: 1px solid #314653; }
CSS

seed launcher 755 <<'SH'
#!/bin/sh
# Recalculate the grid on each open, including after a display rotation.
columns=$(hyprctl -j monitors | python3 -c '
import json, sys
m = next(m for m in json.load(sys.stdin) if m["name"] == "ANLAND-1")
width = m["height" if m["transform"] % 2 else "width"] / m["scale"]
print(max(2, min(7, int(width // 165))))' 2>/dev/null) || columns=3
exec nwg-drawer -s "$HOME/.config/portal-hypr/vanilla/drawer.css" \
    -ovl -closebtn right -nocats -nofs -fm xdg-open -term "${TERMINAL:-foot}" \
    -c "$columns" -is 56 -spacing 16
SH

printf 'vanilla\n' > "$state/desktop-shell.tmp"
chmod 0644 "$state/desktop-shell.tmp"
mv -f "$state/desktop-shell.tmp" "$state/desktop-shell"
