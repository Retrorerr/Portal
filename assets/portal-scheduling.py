#!/usr/bin/python3 -I
"""Publish Portal's unprivileged scheduling policy on the guest system bus.

Android grants no realtime priority. A privileged Linux scheduling broker
also relies on a dedicated kernel UID for its process limit. Guest UIDs all
share the app's kernel UID, so it can acquire the bus name but then fail to
create its watchdog threads and never service even a property read.
"""

import resource


NAME = "org.freedesktop.RealtimeKit1"
PATH = "/org/freedesktop/RealtimeKit1"
INTERFACE = f"""<node>
  <interface name="{NAME}">
    <property name="MaxRealtimePriority" type="i" access="read"/>
    <property name="MinNiceLevel" type="i" access="read"/>
    <property name="RTTimeUSecMax" type="x" access="read"/>
    <method name="MakeThreadRealtime"><arg type="t"/><arg type="u"/></method>
    <method name="MakeThreadRealtimeWithPID"><arg type="t"/><arg type="t"/><arg type="u"/></method>
    <method name="MakeThreadHighPriority"><arg type="t"/><arg type="i"/></method>
    <method name="MakeThreadHighPriorityWithPID"><arg type="t"/><arg type="t"/><arg type="i"/></method>
  </interface>
</node>"""


def scheduling_limits(hard_timeout):
    # This property is signed. Zero would tell clients to clamp their
    # realtime CPU budget to zero even when the kernel imposes no limit.
    maximum = (1 << 63) - 1
    return {
        "MaxRealtimePriority": ("i", 0),
        "MinNiceLevel": ("i", 0),
        "RTTimeUSecMax": ("x", maximum if hard_timeout == resource.RLIM_INFINITY else min(maximum, hard_timeout)),
    }


def main():
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.set_exit_on_close(True)
    limits = scheduling_limits(resource.getrlimit(resource.RLIMIT_RTTIME)[1])

    def get_property(connection, sender, path, interface, name):
        return GLib.Variant(*limits[name])

    def request(connection, sender, path, interface, method, parameters, invocation):
        invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied",
                                     "Android does not delegate priority changes to the guest")

    info = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    bus.register_object(PATH, info.lookup_interface(NAME), request, get_property, None)
    result = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                           "org.freedesktop.DBus", "RequestName", GLib.Variant("(su)", (NAME, 4)),
                           None, Gio.DBusCallFlags.NONE, -1, None)
    if result.unpack()[0] == 1:
        GLib.MainLoop().run()


if __name__ == "__main__":
    main()
