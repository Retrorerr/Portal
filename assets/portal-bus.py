#!/usr/bin/python3 -I
"""Portal's stand-ins for D-Bus services that can't run on Android.

    portal-bus [--session] SCRIPT...

Runs the `start(bus, Gio, GLib)` of every script in one process: each on its
own would load the same 11 MB of libraries again. portal-system-services
starts those for the system bus; the session bus starts its own on demand.
"""

import importlib.util
import sys

# Isolated mode leaves out Portal's own modules (portal_objects).
sys.path.append("/usr/local/lib/portal/python")


def load(script):
    """The script as a module, whose bytecode Python keeps for next time."""
    spec = importlib.util.spec_from_file_location(script.rsplit("/", 1)[-1][:-3], script)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main(scripts):
    from gi.repository import Gio, GLib

    kind = Gio.BusType.SYSTEM
    if scripts[:1] == ["--session"]:
        kind, scripts = Gio.BusType.SESSION, scripts[1:]
    address = Gio.dbus_address_get_for_bus_sync(kind, None)
    flags = (Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
             | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION)
    services, loop = [], GLib.MainLoop()

    def closed(bus, _vanished, _error):
        # A service that is done closes its connection; the last one ends this.
        services[:] = [service for service in services if service[0] is not bus]
        if not any(started for _, started in services):
            loop.quit()

    for script in scripts:
        # One that can't start must not take the others with it.
        try:
            # A connection each. The bus applies its rules for every name a
            # connection owns, so on a shared one the restrictions on login1
            # would also refuse calls to the battery.
            bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
            bus.set_exit_on_close(True)
            bus.connect("closed", closed)
            services.append((bus, load(script).start(bus, Gio, GLib)))
        except Exception as error:
            print(f"portal-bus: {script} did not start: {error!r}", file=sys.stderr)
    if any(started for _, started in services):
        loop.run()


if __name__ == "__main__":
    main(sys.argv[1:])
