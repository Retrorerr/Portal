-- Portal puts large apps to sleep while it is in the background. Hyprland
-- asks every window for a sign of life and opens an "application not
-- responding" dialog for one that stays silent, so its check pauses while
-- apps sleep. Portal keeps the marker file and calls portal_apps_changed over
-- Hyprland's IPC (src/android/guest/hyprland.rs).
--
-- Loaded by portal-hyprland.lua and portal-omarchy.lua after the user's own
-- configuration, whose setting applies the rest of the time.

local runtime = os.getenv("XDG_RUNTIME_DIR")
if not runtime or not hl.get_config("misc.enable_anr_dialog") then return end

function _G.portal_apps_changed()
  local asleep = io.open(runtime .. "/portal-apps-asleep")
  if asleep then asleep:close() end
  hl.config({ misc = { enable_anr_dialog = not asleep } })
end

_G.portal_apps_changed()
