-- Use upstream Omarchy defaults, with Portal owning the display, input
-- devices and session lifetime. Keep the user's Hyprland config separate.
dofile(os.getenv("OMARCHY_PATH") .. "/default/hypr/bootstrap.lua")
omarchy_preinstalled_bindings = false
require("default.hypr.helpers")
require("default.hypr.monitor-workspaces")
require("default.hypr.bindings.tiling")
require("default.hypr.bindings.utilities")
require("default.hypr.bindings.applications")
require("default.hypr.looknfeel")
require("default.hypr.input")
require("default.hypr.envs")
require("default.hypr.require_optional").module("omarchy.current.theme.hyprland")

-- The outer output already uses the workspace's scale.
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = tonumber(os.getenv("AQ_NESTED_SCALE")) or 1 })
hl.config({
  misc = { disable_hyprland_logo = true, disable_splash_rendering = true },
  input = { kb_options = "" },
  cursor = { no_hardware_cursors = true },
})
-- Android may reserve the Meta key on external keyboards.
o.bind("ALT + RETURN", "Terminal", o.launch_terminal())
o.bind("ALT + SPACE", "Omarchy menu", { menu = "root" })
o.bind("ALT + SHIFT + SPACE", "Apps", { ipc = "omarchy.dock.apps" })
hl.env("QT_QPA_PLATFORMTHEME", "kde")
hl.on("hyprland.start", function()
  hl.exec_cmd('echo "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/portal-nested-display"; dbus-update-activation-environment --all; exec omarchy-launch-shell')
end)
local extra = io.open(os.getenv("HOME") .. "/.config/omarchy/portal.lua", "r")
if extra then
  extra:close()
  dofile(os.getenv("HOME") .. "/.config/omarchy/portal.lua")
end
