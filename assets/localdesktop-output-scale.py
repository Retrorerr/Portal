#!/usr/bin/env python3
"""Give each Android screen size its own desktop scale (Plasma or Hyprland).

Portal shows one KWin output whatever Android screen it runs on, and KScreen
keeps one scale per output. A foldable's cover screen (904 px across on a
Galaxy Z Fold5) therefore inherited the inner screen's scale and left Plasma
402 logical pixels wide: the panel clock clipped and windows spilled off.

Portal rewrites /tmp/localdesktop-output whenever its window changes size.
This helper remembers each display by the profile and density Android
reports. Older hosts fall back to the sorted window dimensions. Rotating a
window keeps the same profile. A new display inherits
the user's interface-size choice relative to the device baseline that setup
uses (src/core/install_plan.rs): Android's density, held back so the shorter
side keeps at least 640 logical pixels.

Hyprland keeps no scale of its own between sessions, so its session script asks
for the last one with --remembered.
"""

import ctypes
import json
import math
import os
import select
import subprocess
import sys
import time
from pathlib import Path

OUTPUT_STATE = Path("/tmp/localdesktop-output")
HYPRLAND = bool(os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"))
OUTPUT = os.environ.get("PORTAL_OUTPUT_NAME") or "ANLAND-1"
STATE_PATH = Path.home() / (
    ".local/state/portal/output-scales-hyprland.json"
    if HYPRLAND
    else ".local/state/portal/output-scales.json"
)
# Keep in step with MIN_LOGICAL_SHORT_SIDE_PX in src/core/install_plan.rs.
MIN_LOGICAL_SHORT_SIDE_PX = 640
MAX_REMEMBERED_SIZES = 16
# Setup's interface sizes span Compact (0.85x the baseline) to Large (1.15x).
# A scale that implies more than this was chosen for a different screen.
MULTIPLIER_RANGE = (0.8, 1.2)
# Android resizes in bursts (rotation, fold, freeform drags): act once the
# size has held this long.
SETTLE_SECONDS = 1.5

IN_CLOSE_WRITE = 0x00000008
IN_MOVED_TO = 0x00000080


def log(message):
    print(f"localdesktop-output-scale: {message}", file=sys.stderr, flush=True)


def read_output_state():
    """Return (short, long, density, profile) from Portal's output file, or None."""
    values = {}
    try:
        for line in OUTPUT_STATE.read_text(encoding="utf-8").splitlines():
            key, _, value = line.partition("=")
            values[key.strip()] = value.strip()
    except OSError:
        return None
    try:
        width, height = (int(part) for part in values["LOCALDESKTOP_OUTPUT_MODE"].split("x"))
        density = int(values["LOCALDESKTOP_OUTPUT_DENSITY"])
    except (KeyError, ValueError):
        return None
    if width <= 0 or height <= 0 or density <= 0:
        return None
    return min(width, height), max(width, height), density, values.get("LOCALDESKTOP_OUTPUT_PROFILE")


def baseline_scale(short_side, density):
    cap = max(160, short_side * 160 // MIN_LOGICAL_SHORT_SIDE_PX)
    return min(density, cap) / 160.0


def quantized(scale):
    # KWin keeps output scales in 1/120 steps.
    return math.floor(scale * 120.0 + 0.5) / 120.0


def seeded_scale(short_side, density, multiplier):
    low, high = MULTIPLIER_RANGE
    multiplier = min(high, max(low, multiplier))
    return quantized(min(5.0, max(1.0, baseline_scale(short_side, density) * multiplier)))


def scale_text(scale):
    text = f"{scale:.5f}".rstrip("0")
    return text.rstrip(".")


def live_output():
    """Return (id, scale) of the single enabled output."""
    if HYPRLAND:
        result = subprocess.run(
            ["hyprctl", "-j", "monitors"], capture_output=True, text=True, timeout=20, check=True
        )
        for item in json.loads(result.stdout):
            if item.get("name") == OUTPUT:
                return int(item["id"]), float(item["scale"])
        raise RuntimeError("Hyprland has no Portal output yet")
    result = subprocess.run(
        ["kscreen-doctor", "--json"], capture_output=True, text=True, timeout=20, check=True
    )
    outputs = json.loads(result.stdout).get("outputs", [])
    active = [
        item
        for item in outputs
        if isinstance(item, dict)
        and item.get("connected") is True
        and item.get("enabled", True) is not False
    ]
    if len(active) != 1:
        raise RuntimeError(f"expected one enabled output, found {len(active)}")
    return int(active[0]["id"]), float(active[0]["scale"])


def set_scale(output_id, scale):
    if HYPRLAND:
        subprocess.run(
            ["hyprctl", "eval", f"_G.portal_set_scale({scale_text(scale)})"],
            capture_output=True,
            timeout=20,
            check=True,
        )
        # The rule is applied after the reply.
        for _ in range(20):
            time.sleep(0.1)
            if abs(live_output()[1] - scale) < 0.01:
                return
        raise RuntimeError(f"Hyprland did not take scale {scale_text(scale)}")
    subprocess.run(
        ["kscreen-doctor", f"output.{output_id}.scale.{scale_text(scale)}"],
        capture_output=True,
        timeout=20,
        check=True,
    )


def load_state():
    """The remembered scales. Anything a damaged file got wrong is dropped."""
    try:
        state = json.loads(STATE_PATH.read_text(encoding="utf-8"))
    except (OSError, ValueError):  # ValueError covers bad JSON and bad UTF-8.
        state = None
    if not isinstance(state, dict) or not isinstance(state.get("scales"), dict):
        return {"current": None, "scales": {}}
    state["scales"] = {
        size: scale
        for size, scale in state["scales"].items()
        if isinstance(scale, (int, float)) and not isinstance(scale, bool) and 0.5 <= scale <= 5
    }
    if not isinstance(state.get("current"), str):
        state["current"] = None
    if not isinstance(state.get("short"), int):
        state.pop("short", None)
    return state


def save_state(state):
    scales = state["scales"]
    # Dicts keep insertion order: drop the sizes seen longest ago.
    while len(scales) > MAX_REMEMBERED_SIZES:
        scales.pop(next(iter(scales)))
    STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    temporary = STATE_PATH.with_suffix(".tmp")
    temporary.write_text(json.dumps(state, indent=1), encoding="utf-8")
    os.replace(temporary, STATE_PATH)


def size_key(short_side, long_side):
    return f"{short_side}x{long_side}"


def remembered_density(state, fallback):
    density = state.get("density")
    if isinstance(density, int) and not isinstance(density, bool) and density > 0:
        return density
    return fallback


def apply_size(observed):
    short_side, long_side, density = observed[:3]
    profile = observed[3] if len(observed) > 3 else None
    size = size_key(short_side, long_side)
    # Android reports physical mode separately from freeform window bounds.
    # A density change on the same reported monitor may mean a different dock.
    key = f"{profile or size}@{density}"
    state = load_state()
    previous = state.get("current")
    if previous and "@" not in previous:
        old_key = f"{profile if previous == size and profile else previous}@{remembered_density(state, density)}"
        if previous in state["scales"]:
            state["scales"][old_key] = state["scales"].pop(previous)
        previous = state["current"] = old_key
        save_state(state)
    if previous == key:
        if state.get("density") != density:
            state["density"] = density
            save_state(state)
        return
    output_id, live_scale = live_output()
    scales = state["scales"]
    if previous is None:
        # First run: adopt the live scale for this size, unless it plainly
        # belongs to another screen (setup ran unfolded, Portal now runs on
        # the cover screen).
        target = live_scale
        multiplier = live_scale / baseline_scale(short_side, density)
        if not MULTIPLIER_RANGE[0] <= multiplier <= MULTIPLIER_RANGE[1]:
            target = seeded_scale(short_side, density, multiplier)
            set_scale(output_id, target)
        scales[key] = target
        state["current"] = key
        state["short"] = short_side
        state["density"] = density
        save_state(state)
        log(f"tracking size={key} scale={scale_text(live_scale)}->{scale_text(target)}")
        return

    # The live scale belongs to the size Portal just left, including any
    # change the user made in System Settings while on it.
    scales.pop(previous, None)
    scales[previous] = live_scale
    target = scales.get(key, scales.pop(size, None))
    if target is None:
        try:
            old_short = int(state.get("short") or previous.split("x")[0])
        except ValueError:
            old_short = short_side
        # The live scale is relative to the screen Portal left, so measure it
        # against that screen's density: a monitor reports a far lower one
        # than the phone it is connected to.
        old_density = remembered_density(state, density)
        multiplier = live_scale / baseline_scale(old_short, old_density)
        target = seeded_scale(short_side, density, multiplier)
    scales.pop(key, None)
    scales[key] = target
    state["current"] = key
    state["short"] = short_side
    state["density"] = density
    if abs(target - live_scale) > 0.001:
        set_scale(output_id, target)
        log(f"size={previous}->{key} scale={scale_text(live_scale)}->{scale_text(target)}")
    save_state(state)


def watch_fd():
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.inotify_init1(os.O_CLOEXEC)
    if fd < 0:
        raise OSError(ctypes.get_errno(), "inotify_init1")
    mask = IN_CLOSE_WRITE | IN_MOVED_TO
    if libc.inotify_add_watch(fd, str(OUTPUT_STATE.parent).encode(), mask) < 0:
        raise OSError(ctypes.get_errno(), "inotify_add_watch")
    config = Path.home() / ".config"
    libc.inotify_add_watch(fd, os.fsencode(config), mask)
    return fd


def publish_live_scale():
    output, scale = live_output()
    if HYPRLAND:
        path = Path(os.environ["XDG_RUNTIME_DIR"]) / "portal-hyprland-scale"
        text = f"{scale_text(scale)}\n"
    else:
        path = Path("/run/user/1000/portal-output-scale")
        text = f"{output} {scale}\n"
    temporary = path.with_suffix(".tmp")
    temporary.write_text(text)
    os.replace(temporary, path)


def remembered_scale():
    """The scale of the screen the last session ended on, or None."""
    state = load_state()
    return state["scales"].get(state["current"])


def main():
    if sys.argv[1:] == ["--remembered"]:
        scale = remembered_scale()
        if scale is not None:
            print(scale_text(scale))
        return
    fd = watch_fd()
    deadline = time.monotonic() + SETTLE_SECONDS
    retries = 0
    while True:
        timeout = None if deadline is None else max(0, deadline - time.monotonic())
        ready, _, _ = select.select([fd], [], [], timeout)
        if ready:
            events = os.read(fd, 4096)
            if OUTPUT_STATE.name.encode() in events or b"kwinoutputconfig.json" in events:
                deadline = time.monotonic() + SETTLE_SECONDS
                retries = 0
        # Other applications also write to ~/.config. Those events must
        # neither postpone an outstanding update nor trigger a new one.
        if deadline is None or time.monotonic() < deadline:
            continue
        deadline = None
        observed = read_output_state()
        if observed is None:
            continue
        try:
            apply_size(observed)
            publish_live_scale()
        except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as error:
            log(f"could not apply the scale for {size_key(observed[0], observed[1])}: {error}")
            # KWin may still be starting or restarting: try again shortly,
            # then wait for the next size change.
            if retries < 6:
                retries += 1
                deadline = time.monotonic() + 5


if __name__ == "__main__":
    main()
