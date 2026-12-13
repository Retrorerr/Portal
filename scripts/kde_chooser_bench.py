#!/usr/bin/env python3
"""Run inside a visible Plasma session. Keep the terminal beside the dialog.

Use the same folder, preview setting and desktop refresh rate for each route.
Enter marks visual milestones manually. Use video for precise frame timing.
No selected filename, process argument or clipboard content is recorded.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time


# Keep the D-Bus connection alive until the operator finishes measuring.
# A one-shot gdbus process can disconnect before the dialog is even shown.
PORTAL = r"""
import os, sys
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
options = {"current_folder": GLib.Variant("ay", os.fsencode(sys.argv[2]) + b"\0")}
request = bus.call_sync(
    "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
    "org.freedesktop.portal.FileChooser", sys.argv[1],
    GLib.Variant("(ssa{sv})", ("", "Portal chooser benchmark", options)),
    GLib.VariantType.new("(o)"), Gio.DBusCallFlags.NONE, 15000, None,
).unpack()[0]
sys.stdin.readline()
bus.call_sync("org.freedesktop.portal.Desktop", request,
              "org.freedesktop.portal.Request", "Close", None, None,
              Gio.DBusCallFlags.NONE, 3000, None)
"""


def command(route, folder, save, app):
    if route == "native":
        return ["kdialog", "--getsavefilename" if save else "--getopenfilename", str(folder) + "/"]
    client = ["python3"]
    if route == "flatpak":
        if not app or app.startswith("-"):
            raise ValueError("Provide an installed Flatpak ID with Python 3 and PyGObject")
        client = ["flatpak", "run", "--command=python3", app]
    return client + ["-c", PORTAL, "SaveFile" if save else "OpenFile", str(folder)]


def processes(proc=Path("/proc")):
    """Report CPU ticks keyed by PID and start time to exclude recycled PIDs."""
    result = {}
    for path in proc.glob("[0-9]*"):
        try:
            # comm is often truncated and tawcroot may expose a loader name.
            with (path / "cmdline").open("rb") as stream:
                args = stream.read(1024).split(b"\0", 2)
            names = [os.fsdecode(os.path.basename(arg)) for arg in args[:2]]
            name = next((n for n in names if n in (
                "xdg-desktop-portal", "xdg-desktop-portal-kde", "kdialog",
                "kioworker", "kioslave5", "kioexec", "kded6", "kwin_wayland",
            )), None)
            if name:
                fields = (path / "stat").read_bytes().rsplit(b") ", 1)[1].split()
                result[(name, path.name, fields[19])] = int(fields[11]) + int(fields[12])
        except (OSError, ValueError, IndexError):
            continue
    return result


def idle_cpu(before, after, elapsed, hz):
    total = {}
    for key in before.keys() & after.keys():
        total[key[0]] = total.get(key[0], 0) + after[key] - before[key]
    return {name: round(100 * ticks / (hz * elapsed), 2) for name, ticks in sorted(total.items())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("route", choices=["native", "portal", "flatpak"])
    parser.add_argument("folder", type=Path)
    parser.add_argument("--app", help="Installed Flatpak with Python 3 and PyGObject")
    parser.add_argument("--save", action="store_true")
    parser.add_argument("--previews", required=True, choices=["on", "off"], help="Observed setting")
    parser.add_argument("--renderer", required=True, choices=["anland", "smithay"])
    args = parser.parse_args()
    if not args.folder.is_dir():
        parser.error("Choose an existing folder")
    try:
        argv = command(args.route, args.folder.resolve(), args.save, args.app)
    except ValueError as error:
        parser.error(str(error))
    print("Press Enter at first paint, usable listing, then settled. Keep the dialog open.",
          file=sys.stderr, flush=True)
    start = time.monotonic()
    child = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
    try:
        marks = {}
        for milestone in ("paint", "usable", "settled"):
            print(milestone, file=sys.stderr, flush=True)
            input()
            if child.poll() is not None:
                raise SystemExit("Chooser exited before measurement")
            marks[milestone] = round((time.monotonic() - start) * 1000)
        before = processes()
        t = time.monotonic()
        time.sleep(10)
        after = processes()
        elapsed = time.monotonic() - t
        if child.poll() is not None:
            raise SystemExit("Chooser exited during measurement")
        print(json.dumps(dict(route=args.route, save=args.save, previews=args.previews,
                              renderer=args.renderer, manual_ms=marks, idle_seconds=round(elapsed, 3),
                              stable_process_cpu_percent=idle_cpu(before, after, elapsed, os.sysconf("SC_CLK_TCK")),
                              new_processes=len(after.keys() - before.keys()),
                              exited_processes=len(before.keys() - after.keys()))))
    finally:
        if args.route == "native" and child.poll() is None:
            child.terminate()
        child.stdin.close()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


if __name__ == "__main__":
    main()
