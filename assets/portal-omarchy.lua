-- Portal's entry config for Omarchy's Hyprland.
--
-- Hyprland loads the user's own ~/.config/hypr/hyprland.lua exactly as on a
-- native Omarchy machine (Omarchy defaults, then the user's files). Portal
-- adds only what its Android output needs, and nothing that replaces an
-- Omarchy default or binding.

local home = os.getenv("HOME")
local OUTPUT = os.getenv("PORTAL_OUTPUT_NAME") or "ANLAND-1"

-- Until Portal 3.3.2 the screen was ANLAND-1, so rules a user wrote for it
-- must still reach it.
for _, rule in ipairs({ "monitor", "workspace_rule" }) do
  local add = hl[rule]
  if add then
    hl[rule] = function(options)
      if type(options) == "table" then
        for _, key in ipairs({ "output", "monitor" }) do
          if options[key] == "ANLAND-1" then options[key] = OUTPUT end
        end
      end
      return add(options)
    end
  end
end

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

-- The scale of the screen Portal is on, published by its scale helper, so a
-- configuration reload on a monitor does not bring back the phone's.
local function live_scale()
  local runtime = os.getenv("XDG_RUNTIME_DIR")
  local f = runtime and io.open(runtime .. "/portal-hyprland-scale", "r")
  if not f then return nil end
  local value = tonumber(f:read("*l"))
  f:close()
  return value
end

local scale = live_scale() or tonumber(os.getenv("PORTAL_DESKTOP_SCALE")) or 1
if scale < 0.5 or scale > 5 then scale = 1 end
_G.portal_scale = scale

-- Android's screen: Portal's scale for its density and the current rotation
-- (Anland renders pre-rotated buffers). A rule the user writes for eDP-1
-- in hypr/monitors.lua is more specific than Omarchy's catch-all default and
-- loads later, so it wins.
hl.monitor({ output = OUTPUT, mode = "preferred", position = "auto", scale = scale, transform = read_transform() })

local function current_monitor()
  if not hl.get_monitors then return nil end
  for _, monitor in ipairs(hl.get_monitors()) do
    if monitor.name == OUTPUT then return monitor end
  end
  return nil
end

local function current_scale()
  local monitor = current_monitor()
  if monitor and monitor.scale and monitor.scale >= 0.5 and monitor.scale <= 5 then
    return monitor.scale
  end
  return _G.portal_scale
end

-- Brings floating windows back into view after the screen changed size.
local fits, fit_windows = pcall(dofile, "/usr/local/lib/portal/portal-hyprland-windows.lua")
if not fits then fit_windows = function() end end

-- Hyprland applies a rule that differs only in its transform without telling
-- running programs. Xwayland then keeps the old orientation, and full-screen
-- X11 games end up small or partly off the screen. A mode that also names a
-- refresh rate some thousandths of a hertz higher, one step per rotation, is
-- the same mode but gets announced.
local function announced_mode(mode, t)
  local size, hz = mode:match("^(%d+x%d+)@([%d.]+)$")
  if not size then
    local monitor = current_monitor()
    if mode ~= "preferred" or not monitor then return mode end
    size, hz = string.format("%dx%d", monitor.width, monitor.height), monitor.refresh_rate
  end
  return string.format("%s@%.3f", size, tonumber(hz) + (t + 1) / 1000)
end

-- Called over Hyprland's IPC when the desktop moves to a screen of another
-- size or refresh rate (a monitor, a foldable's other screen) or rotates.
function _G.portal_set_output(mode, t)
  t = tonumber(t) or 0
  if t < 0 or t > 3 then t = 0 end
  t = math.floor(t)
  hl.monitor({ output = OUTPUT, mode = announced_mode(mode, t), position = "auto", scale = current_scale(), transform = t })
  fit_windows(OUTPUT)
end

-- Called by Portal's scale helper: each screen keeps a scale of its own.
function _G.portal_set_scale(s)
  s = tonumber(s)
  if s and s >= 0.5 and s <= 5 then
    hl.monitor({ output = OUTPUT, scale = s })
    fit_windows(OUTPUT)
  end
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

-- After the user's configuration, whose setting it reads.
pcall(dofile, "/usr/local/lib/portal/portal-hyprland-sleep.lua")

-- What uwsm does once the compositor is up: connect Portal's Wayland input
-- method bridge before user services start so Android's keyboard owns the
-- seat's exclusive input-method-v2 slot, hand the session environment to the
-- user service manager, and start graphical-session.target and XDG autostart.
hl.on("hyprland.start", function()
  local wanted = read_transform()
  local monitor = current_monitor()
  if monitor and monitor.transform ~= wanted then
    _G.portal_set_output("preferred", wanted)
  end
  hl.exec_cmd([[
    echo "$HYPRLAND_INSTANCE_SIGNATURE" > "$XDG_RUNTIME_DIR/portal-hyprland"
    ime_ready="$XDG_RUNTIME_DIR/portal-ime-ready"
    rm -f "$ime_ready"
    PORTAL_IME_READY_FILE="$ime_ready" /usr/local/bin/portal-ime-bridge &
    ime_pid=$!
    for _ in $(seq 1 40); do
      [ -f "$ime_ready" ] && break
      kill -0 "$ime_pid" 2>/dev/null || break
      sleep 0.05
    done
    dbus-update-activation-environment --all
    systemctl --user import-environment
    systemctl --user start default.target graphical-session.target xdg-desktop-autostart.target
    # Portal's first-run check that the chosen display scale took effect.
    /usr/local/bin/localdesktop-apply-initial-appearance &
    /usr/local/bin/localdesktop-output-scale &
    wait "$ime_pid"
  ]])
end)

-- Remember this screen, for the first change and after a reload.
fit_windows(OUTPUT)
