-- Portal's entry config for Omarchy's Hyprland.
--
-- Hyprland loads the user's own ~/.config/hypr/hyprland.lua exactly as on a
-- native Omarchy machine (Omarchy defaults, then the user's files). Portal
-- adds only what its Android output needs, and nothing that replaces an
-- Omarchy default or binding.

local home = os.getenv("HOME")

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

local scale = tonumber(os.getenv("PORTAL_DESKTOP_SCALE")) or 1
if scale < 0.5 or scale > 5 then scale = 1 end
_G.portal_scale = scale

-- Android's screen: Portal's scale for its density and the current rotation
-- (Anland renders pre-rotated buffers). A rule the user writes for ANLAND-1
-- in hypr/monitors.lua is more specific than Omarchy's catch-all default and
-- loads later, so it wins.
hl.monitor({ output = "ANLAND-1", mode = "preferred", position = "auto", scale = scale, transform = read_transform() })

-- Called over Hyprland's IPC when Android rotates the display.
function _G.portal_set_transform(t)
  t = tonumber(t) or 0
  if t < 0 or t > 3 then t = 0 end
  hl.monitor({ output = "ANLAND-1", mode = "preferred", position = "auto", scale = _G.portal_scale, transform = math.floor(t) })
end

-- The user's configuration, as Hyprland would load it without Portal.
local user_config = home .. "/.config/hypr/hyprland.lua"
local f = io.open(user_config, "r")
if f then
  f:close()
  dofile(user_config)
else
  -- Before Omarchy's first-run setup has given this user a config.
  dofile((os.getenv("OMARCHY_PATH") or "/usr/share/omarchy") .. "/default/hypr/bootstrap.lua")
  require("default.hypr.omarchy")
end

hl.config({
  -- Android's density gives scales such as 2.1 that don't divide the mode.
  debug = { disable_scale_checks = true },
  -- Anland composites the cursor into the frame; it has no cursor plane.
  cursor = { no_hardware_cursors = true },
})

-- What uwsm does once the compositor is up: hand the session environment to
-- the user service manager and start graphical-session.target, which starts
-- the user units Omarchy enabled (wallpaper, crash watch, notifications), and
-- xdg-desktop-autostart.target, which runs the XDG autostart entries.
-- Portal's input method bridge connects Android's keyboards.
hl.on("hyprland.start", function()
  hl.exec_cmd([[
    echo "$HYPRLAND_INSTANCE_SIGNATURE" > "$XDG_RUNTIME_DIR/portal-hyprland"
    dbus-update-activation-environment --all
    systemctl --user import-environment
    systemctl --user start graphical-session.target xdg-desktop-autostart.target
    # Portal's first-run check that the chosen display scale took effect.
    /usr/local/bin/localdesktop-apply-initial-appearance &
    exec /usr/local/bin/portal-ime-bridge
  ]])
end)
