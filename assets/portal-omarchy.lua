-- Use upstream Omarchy defaults, with Portal owning the Android surface, input
-- devices and session lifetime. Keep the user's Hyprland config separate.
dofile(os.getenv("OMARCHY_PATH") .. "/default/hypr/bootstrap.lua")
require("default.hypr.helpers")
require("default.hypr.monitor-workspaces")
require("default.hypr.bindings.media")
require("default.hypr.bindings.clipboard")
require("default.hypr.bindings.tiling")
require("default.hypr.bindings.utilities")
require("default.hypr.bindings.applications")
require("default.hypr.gestures")
require("default.hypr.looknfeel")
require("default.hypr.qconsole")
require("default.hypr.input")
require("default.hypr.windows")
require("default.hypr.pop")
require("default.hypr.envs")
require("default.hypr.require_optional").module("omarchy.current.theme.hyprland")

local scale = tonumber(os.getenv("PORTAL_DESKTOP_SCALE")) or 1
if scale < 0.5 or scale > 5 then scale = 1 end
_G.portal_scale = scale

local function read_transform()
  local runtime = os.getenv("XDG_RUNTIME_DIR")
  if not runtime or runtime == "" then return 0 end
  local f = io.open(runtime .. "/portal-anland-transform", "r")
  if not f then return 0 end
  local t = tonumber(f:read("*l")) or 0
  f:close()
  if t < 0 or t > 3 then return 0 end
  return math.floor(t)
end

function _G.portal_set_transform(t)
  t = tonumber(t) or 0
  if t < 0 or t > 3 then t = 0 end
  hl.monitor({ output = "ANLAND-1", mode = "preferred", position = "auto", scale = _G.portal_scale, transform = math.floor(t) })
end

hl.monitor({ output = "", mode = "preferred", position = "auto", scale = scale, transform = read_transform() })
hl.config({
  debug = { disable_scale_checks = true },
  misc = { disable_hyprland_logo = true, disable_splash_rendering = true },
  input = { kb_options = "" },
  cursor = { no_hardware_cursors = true },
})
-- Android may reserve the Meta key on external keyboards.
o.bind("ALT + RETURN", "Terminal", o.launch_terminal())
o.bind("ALT + SPACE", "Omarchy menu", { menu = "root" })
o.bind("ALT + SHIFT + SPACE", "Apps", { ipc = "omarchy.dock.apps" })
o.bind("ALT + F4", "Close window", hl.dsp.window.close())
o.bind("CTRL + ALT + LEFT", "Previous workspace", hl.dsp.focus({ workspace = "m-1" }))
o.bind("CTRL + ALT + RIGHT", "Next workspace", hl.dsp.focus({ workspace = "m+1" }))
hl.on("hyprland.start", function()
  hl.exec_cmd([[
    echo "$HYPRLAND_INSTANCE_SIGNATURE" > "$XDG_RUNTIME_DIR/portal-hyprland"
    dbus-update-activation-environment --all
    # Start the graphical session's wallpaper service without a systemd user manager.
    owed --prepare-intro "$(omarchy-theme-bg-boot-intro --resolve-startup)" &
    /usr/local/bin/portal-ime-bridge &
    /usr/local/bin/portal-ibus-lazy &
    if [ -x /usr/local/bin/localdesktop-apply-initial-appearance ]; then
      /usr/local/bin/localdesktop-apply-initial-appearance &
    fi
    omarchy-theme-set-gnome &
    exec omarchy-launch-shell
  ]])
end)
local optional = require("default.hypr.require_optional")
for _, name in ipairs({"input", "bindings", "looknfeel", "autostart"}) do
  optional.module("hypr." .. name)
end
require("default.hypr.toggles")
local extra = io.open(os.getenv("HOME") .. "/.config/omarchy/portal.lua", "r")
if extra then
  extra:close()
  dofile(os.getenv("HOME") .. "/.config/omarchy/portal.lua")
end
