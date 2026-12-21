#!/bin/bash
# Native Hyprland profile. The KDE port owns the system Caelestia paths.
set -euo pipefail
state=/var/lib/localdesktop
user=desktop
if [[ -r $state/desktop-user ]]; then
    user=$(tr -d '[:space:]' < "$state/desktop-user")
fi
[[ $user =~ ^[a-z_][a-z0-9_-]*$ && $user != root ]]
prefix=/opt/caelestia-hypr
test -x /usr/bin/Hyprland
test -x /usr/bin/quickshell
test -x "$prefix/bin/caelestia"
test -s "$prefix/quickshell/caelestia/shell.qml"
dir=/home/$user/.config/portal-hypr/caelestia-hypr
mkdir -p "$state" "$dir"
chown "$user:" "$dir" "$dir/.."
if [[ ! -e $dir/hyprland.lua && ! -L $dir/hyprland.lua ]]; then
    tmp=$(mktemp "$dir/.profile.XXXXXX")
    cat > "$tmp" <<'LUA'
hl.config({
  general = { gaps_in = 5, gaps_out = 10, border_size = 2, layout = "dwindle" },
  decoration = { rounding = 15, blur = { enabled = true, size = 5, passes = 2 } },
  misc = { disable_splash_rendering = true },
})
hl.bind("SUPER + Return", hl.dsp.exec_cmd(os.getenv("TERMINAL") or "foot"))
hl.bind("SUPER + space", hl.dsp.exec_cmd("quickshell -p /opt/caelestia-hypr/quickshell/caelestia ipc call drawers toggle launcher"))
hl.bind("SUPER + Q", hl.dsp.window.close())
hl.bind("SUPER + V", hl.dsp.window.float({ action = "toggle" }))
hl.bind("SUPER + F", hl.dsp.window.fullscreen({ mode = "fullscreen", action = "toggle" }))
hl.bind("SUPER + E", hl.dsp.exec_cmd([[xdg-open "$HOME"]]))
hl.bind("SUPER + SHIFT + E", hl.dsp.exit())
hl.bind("Print", hl.dsp.exec_cmd("caelestia screenshot"))
hl.bind("SUPER + SHIFT + S", hl.dsp.exec_cmd("quickshell -p /opt/caelestia-hypr/quickshell/caelestia ipc call picker open"))
for _, direction in ipairs({ "left", "right", "up", "down" }) do
  hl.bind("SUPER + " .. direction, hl.dsp.focus({ direction = direction }))
end
hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true })
hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true })
for i = 1, 10 do
  hl.bind("SUPER + " .. (i % 10), hl.dsp.focus({ workspace = tostring(i) }))
  hl.bind("SUPER + SHIFT + " .. (i % 10), hl.dsp.window.move({ workspace = tostring(i) }))
end
hl.on("hyprland.start", function()
  -- Bring the shell back if it crashes.
  hl.exec_cmd([[
    log=/var/lib/localdesktop/session/caelestia-hypr-shell.log
    delay=1
    while [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do
      started=$(date +%s)
      quickshell -n -p /opt/caelestia-hypr/quickshell/caelestia > "$log" 2>&1 && break
      [ $(($(date +%s) - started)) -ge 60 ] && delay=1
      sleep "$delay"
      [ "$delay" -ge 8 ] || delay=$((delay * 2))
    done
  ]])
end)
LUA
    chown "$user:" "$tmp"
    mv "$tmp" "$dir/hyprland.lua"
fi
printf 'caelestia-hypr\n' > "$state/desktop-shell"
