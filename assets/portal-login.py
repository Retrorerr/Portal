#!/usr/bin/python3 -I
"""Expose Android display inhibition on the guest system bus."""

import os
import socket


NAME = "org.freedesktop.login1"
PATH = "/org/freedesktop/login1"
MANAGER = NAME + ".Manager"
INTERFACE = f"""<node>
  <interface name="{MANAGER}">
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="h" direction="out"/>
    </method>
  </interface>
</node>"""


def main():
    from gi.repository import Gio, GLib

    address = "\0" + os.environ["PORTAL_SCREEN_INHIBIT_SOCKET"]
    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.set_exit_on_close(True)

    def request(connection, sender, path, interface, method, parameters, invocation):
        what, who, why, mode = parameters.unpack()
        if mode != "block" or not set(what.split(":")) <= {"idle", "sleep"}:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.NotSupported",
                                         "Only sleep and idle blocking are available")
            return
        try:
            # The returned descriptor owns the Android connection. Even a
            # crashed or exec'd client releases it on the last close.
            with socket.socket(socket.AF_UNIX) as sock:
                sock.connect(address)
                fds = Gio.UnixFDList.new()
                index = fds.append(sock.fileno())
                invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (index,)), fds)
        except (OSError, GLib.Error) as error:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", str(error))

    info = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    bus.register_object(PATH, info.lookup_interface(MANAGER), request, None, None)
    result = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                           "org.freedesktop.DBus", "RequestName", GLib.Variant("(su)", (NAME, 4)),
                           None, Gio.DBusCallFlags.NONE, -1, None)
    if result.unpack()[0] == 1:
        GLib.MainLoop().run()


if __name__ == "__main__":
    main()
