-- Keeps floating windows reachable when the screen changes size: Android
-- rotates, a foldable opens, or the desktop moves to a monitor. Hyprland
-- leaves a floating window at its old coordinates, which on the new screen
-- can be partly or wholly outside it.
--
-- Loaded by portal-hyprland.lua and portal-omarchy.lua. Returns a function
-- that takes the output's name and, once Hyprland has applied a change,
-- brings the windows back.

local EDGE = 8 -- Gap kept from the screen's edges, in logical pixels.
local areas = {}
local pending = {}
local spots_of = {}

local function usable_area(output)
  for _, monitor in ipairs(hl.get_monitors()) do
    if monitor.name == output and monitor.scale and monitor.scale > 0 then
      local reserved = type(monitor.reserved) == "table" and monitor.reserved or {}
      local left, top = reserved.left or 0, reserved.top or 0
      -- The mode's size is the panel's own, before it is turned.
      local width, height = monitor.width, monitor.height
      if (tonumber(monitor.transform) or 0) % 2 == 1 then width, height = height, width end
      return {
        x = monitor.x + left,
        y = monitor.y + top,
        w = width / monitor.scale - left - (reserved.right or 0),
        h = height / monitor.scale - top - (reserved.bottom or 0),
      }
    end
  end
end

-- Position along one axis: keep the window's share of the free space, so a
-- centred window stays centred and one in a corner stays in that corner.
local function place(at, size, old_start, old_length, start, length)
  local free, old_free = length - size, old_length - size
  if free <= 2 * EDGE then return start + free / 2 end
  local share = old_free > 0 and (at - old_start) / old_free or 0.5
  local wanted = start + math.min(1, math.max(0, share)) * free
  return math.min(start + free - EDGE, math.max(start + EDGE, wanted))
end

local function key(area)
  return string.format("%.0f,%.0f,%.0f,%.0f", area.x, area.y, area.w, area.h)
end

local function same(window, spot)
  return math.abs(window.at.x - spot.x) < 2 and math.abs(window.at.y - spot.y) < 2
    and math.abs(window.size.x - spot.w) < 2 and math.abs(window.size.y - spot.h) < 2
end

local function fit(output)
  local area = usable_area(output)
  local old = areas[output]
  areas[output] = area
  if not area or not old or key(area) == key(old) then return end
  local kept = {}
  for _, window in ipairs(hl.get_windows()) do
    local on_output = window.monitor and window.monitor.name == output
    if on_output and window.floating and window.mapped and (window.fullscreen or 0) == 0 then
      -- Where this window was on each screen shape, for turning back. Moving
      -- it by hand makes the other places out of date.
      local spots = spots_of[window.address]
      if not spots or not spots.last or not same(window, spots.last) then spots = {} end
      kept[window.address] = spots
      spots[key(old)] = { x = window.at.x, y = window.at.y, w = window.size.x, h = window.size.y }
      local spot = spots[key(area)]
      if not spot then
        local w = math.min(window.size.x, area.w - 2 * EDGE)
        local h = math.min(window.size.y, area.h - 2 * EDGE)
        spot = {
          x = math.floor(place(window.at.x, w, old.x, old.w, area.x, area.w)),
          y = math.floor(place(window.at.y, h, old.y, old.h, area.y, area.h)),
          w = math.floor(w),
          h = math.floor(h),
        }
      end
      spots.last = spot
      local target = "address:" .. window.address
      if math.abs(spot.w - window.size.x) >= 1 or math.abs(spot.h - window.size.y) >= 1 then
        hl.dispatch(hl.dsp.window.resize({ x = spot.w, y = spot.h, window = target }))
      end
      hl.dispatch(hl.dsp.window.move({ x = spot.x, y = spot.y, window = target }))
    end
  end
  spots_of = kept
end

return function(output)
  if pending[output] then return end
  pending[output] = true
  -- A changed output takes effect after this script returns, and bars then
  -- set their reserved space again.
  hl.timer(function()
    pending[output] = nil
    fit(output)
  end, { timeout = 250, type = "oneshot" })
end
