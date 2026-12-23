#!/usr/bin/python3 -I
"""Portal's stand-ins for the hardware services on the guest's system bus.

Runs the `start(bus, Gio, GLib)` of every script named on the command line in
one process: each on its own would load the same 11 MB of libraries again.
portal-system-services starts it with the system bus.
"""

import runpy
import sys


def main(scripts):
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.set_exit_on_close(True)
    services = []
    for script in scripts:
        # One that can't start must not take the others with it.
        try:
            services.append(runpy.run_path(script)["start"](bus, Gio, GLib))
        except Exception as error:
            print(f"portal-bus: {script} did not start: {error!r}", file=sys.stderr)
    if any(services):
        GLib.MainLoop().run()


if __name__ == "__main__":
    main(sys.argv[1:])
