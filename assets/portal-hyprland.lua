-- Portal's shared entry config for direct-Anland Hyprland on Arch Linux ARM.
--
-- Wires Android's ANLAND-1 output scale/pre-rotation, Portal's Wayland IME
-- bridge, D-Bus activation environment, and user service manager before
-- delegating to the active desktop shell's isolated Hyprland Lua config under
-- ~/.config/portal-hypr/<shell>/hyprland.lua (or ~/.config/hypr/hyprland.lua).

local home = os.getenv("HOME") or "/home/desktop"
local shell = os.getenv("PORTAL_DESKTOP_SHELL") or ""

local function file_exists(path)
  local f = io.open(path, "r")
  if f then
    f:close()
    return true
  end
  return false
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
-- (Anland renders pre-rotated buffers so SurfaceFlinger composes on HWC).
hl.monitor({
  output = "ANLAND-1",
  mode = "preferred",
  position = "auto",
  scale = scale,
  transform = read_transform(),
})

local function current_monitor()
  if not hl.get_monitors then return nil end
  for _, monitor in ipairs(hl.get_monitors()) do
    if monitor.name == "ANLAND-1" then return monitor end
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
  hl.monitor({ output = "ANLAND-1", mode = announced_mode(mode, t), position = "auto", scale = current_scale(), transform = t })
  fit_windows("ANLAND-1")
end

-- Called by Portal's scale helper: each screen keeps a scale of its own.
function _G.portal_set_scale(s)
  s = tonumber(s)
  if s and s >= 0.5 and s <= 5 then
    hl.monitor({ output = "ANLAND-1", scale = s })
    fit_windows("ANLAND-1")
  end
end

-- Start Portal's IME bridge, D-Bus activation env, user units and first-run
-- proof helper ahead of shell services so Android's keyboard owns the seat's
-- exclusive input-method-v2 slot.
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
    /usr/local/bin/localdesktop-apply-initial-appearance &
    /usr/local/bin/localdesktop-output-scale &
    wait "$ime_pid"
  ]])
end)

-- Add shell-specific and ~/.config/hypr Lua module paths so upstream shell
-- configs using require(...) resolve cleanly despite -c pointing here.
local extra_paths = {}
local shell_dir = ""
local shell_cfg = ""
if shell ~= "" then
  shell_dir = home .. "/.config/portal-hypr/" .. shell
  shell_cfg = shell_dir .. "/hyprland.lua"
  table.insert(extra_paths, shell_dir .. "/?.lua")
  table.insert(extra_paths, shell_dir .. "/?/init.lua")
end
table.insert(extra_paths, home .. "/.config/hypr/?.lua")
table.insert(extra_paths, home .. "/.config/hypr/?/init.lua")
package.path = table.concat(extra_paths, ";") .. ";" .. package.path

local function safe_dofile(path)
  local ok, err = pcall(dofile, path)
  if not ok then
    io.stderr:write("portal-hyprland: error loading " .. path .. ": " .. tostring(err) .. "\n")
  end
end

if shell_cfg ~= "" and file_exists(shell_cfg) then
  safe_dofile(shell_cfg)
elseif file_exists(home .. "/.config/hypr/hyprland.lua") then
  safe_dofile(home .. "/.config/hypr/hyprland.lua")
end

-- Re-assert Portal's hardware invariants after upstream shell defaults so
-- Android fractional scales and software cursor compositing stay intact.
hl.monitor({
  output = "ANLAND-1",
  mode = "preferred",
  position = "auto",
  scale = scale,
  transform = read_transform(),
})
hl.config({
  -- Android's density gives scales such as 2.23333 that don't divide the mode.
  debug = { disable_scale_checks = true },
  -- Anland composites the cursor into the frame; it has no cursor plane.
  cursor = { no_hardware_cursors = true },
  -- Shells blank the output when idle. Android still sends input then, so any
  -- touch, pointer or key has to bring the picture back.
  misc = { mouse_move_enables_dpms = true, key_press_enables_dpms = true },
  -- Disable Hyprland's default update/donation popups on first run.
  ecosystem = {
    no_update_news = true,
    no_donation_nag = true,
  },
})

-- Per-shell user overrides load last so custom ANLAND-1 scales or binds win.
if shell_dir ~= "" then
  local user_override = shell_dir .. "/user.lua"
  if file_exists(user_override) then
    safe_dofile(user_override)
  end
end

-- After the user's configuration, whose setting it reads.
pcall(dofile, "/usr/local/lib/portal/portal-hyprland-sleep.lua")

-- Remember this screen, for the first change and after a reload.
fit_windows("ANLAND-1")
