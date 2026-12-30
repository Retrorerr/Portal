#!/usr/bin/python3 -I
"""Display inhibition and battery time for Portal's Plasma session, which runs without PowerDevil."""

import itertools
import os
import socket


SCREENSAVER = "org.freedesktop.ScreenSaver"
POWER_MANAGEMENT = "org.kde.Solid.PowerManagement"
POLICY_AGENT = POWER_MANAGEMENT + ".PolicyAgent"
BUS_NAME = "org.freedesktop.DBus"
BUS_PATH = "/org/freedesktop/DBus"
CHANGE_SCREEN_SETTINGS = 4

INTROSPECTION = f"""<node>
    <interface name="{SCREENSAVER}">
        <method name="Inhibit">
            <arg type="s" direction="in"/><arg type="s" direction="in"/>
            <arg type="u" direction="out"/>
        </method>
        <method name="UnInhibit"><arg type="u" direction="in"/></method>
    </interface>
    <interface name="{POLICY_AGENT}">
        <method name="AddInhibition">
            <arg type="u" direction="in"/><arg type="s" direction="in"/>
            <arg type="s" direction="in"/><arg type="u" direction="out"/>
        </method>
        <method name="ReleaseInhibition"><arg type="u" direction="in"/></method>
    </interface>
    <interface name="{POWER_MANAGEMENT}">
        <method name="batteryRemainingTime"><arg type="t" direction="out"/></method>
        <method name="smoothedBatteryRemainingTime"><arg type="t" direction="out"/></method>
        <signal name="batteryRemainingTimeChanged"><arg type="t"/></signal>
        <signal name="smoothedBatteryRemainingTimeChanged"><arg type="t"/></signal>
    </interface>
</node>"""


class Inhibitions:
    """One connection to Portal for each kind of request: True keeps the
    display on, False only the work going once it is off."""

    def __init__(self, address):
        self.addresses = {True: address, False: address + ".cpu"}
        self.cookies = itertools.count(1)
        self.requests = {}
        self.connections = {}

    def add(self, owner, display):
        if display not in self.connections:
            connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            try:
                connection.connect(self.addresses[display])
            except OSError:
                connection.close()
                raise
            self.connections[display] = connection
        cookie = next(self.cookies)
        self.requests[cookie] = owner, display
        return cookie

    def release(self, owner, cookie):
        request = self.requests.get(cookie)
        if request is not None and request[0] == owner:
            del self.requests[cookie]
            self.close_if_idle()

    def disconnected(self, owner):
        self.requests = {cookie: request for cookie, request in self.requests.items() if request[0] != owner}
        self.close_if_idle()

    def close_if_idle(self):
        wanted = {display for _, display in self.requests.values()}
        for display in self.connections.keys() - wanted:
            self.connections.pop(display).close()


class RemainingTime:
    """PowerDevil's battery time for Plasma's battery applet, from UPower.

    PowerDevil does not run in Portal's session; without this the applet
    shows "Estimating…" for as long as the battery discharges.
    """

    UPOWER = "org.freedesktop.UPower"
    DISPLAY = "/org/freedesktop/UPower/devices/DisplayDevice"

    def __init__(self, session, Gio, GLib):
        self.session = session
        self.Gio = Gio
        self.GLib = GLib
        self.msec = 0
        try:
            self.system = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        except GLib.Error:
            self.system = None
            return
        self.system.signal_subscribe(self.UPOWER, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                                     self.DISPLAY, None, Gio.DBusSignalFlags.NONE, lambda *_: self.refresh())
        self.refresh()

    def refresh(self):
        try:
            reply = self.system.call_sync(self.UPOWER, self.DISPLAY, "org.freedesktop.DBus.Properties", "GetAll",
                                          self.GLib.Variant("(s)", ("org.freedesktop.UPower.Device",)), None,
                                          self.Gio.DBusCallFlags.NONE, 2000, None)
            device = reply.unpack()[0]
        except self.GLib.Error:
            device = {}
        state = device.get("State", 0)
        # PowerDevil's convention: time to empty while discharging, to full while charging.
        seconds = device.get("TimeToEmpty", 0) if state == 2 else device.get("TimeToFull", 0) if state == 1 else 0
        msec = max(0, int(seconds)) * 1000
        if msec != self.msec:
            self.msec = msec
            for signal in ("batteryRemainingTimeChanged", "smoothedBatteryRemainingTimeChanged"):
                self.session.emit_signal(None, "/org/kde/Solid/PowerManagement", POWER_MANAGEMENT, signal,
                                         self.GLib.Variant("(t)", (msec,)))

    def method_call(self, connection, sender, path, interface, method, args, invocation):
        invocation.return_value(self.GLib.Variant("(t)", (self.msec,)))


def start(bus, Gio, GLib):
    """Answers on `bus`; False when another process already does.

    The desktop bridge runs this in its own process. The bus starts it alone
    for a call that comes earlier, or once the bridge is gone.
    """
    def request_name(name):
        # DO_NOT_QUEUE. Leave a name that another desktop service already owns alone.
        reply = bus.call_sync(BUS_NAME, BUS_PATH, BUS_NAME, "RequestName", GLib.Variant("(su)", (name, 4)),
                              None, Gio.DBusCallFlags.NONE, -1, None)
        return reply.unpack()[0] == 1  # PRIMARY_OWNER

    # The bus can activate several public names at once. One process serves them all.
    if not request_name("org.portal.ScreenInhibition"):
        return False

    state = Inhibitions("\0" + os.environ["PORTAL_SCREEN_INHIBIT_SOCKET"])

    def method_call(connection, sender, path, interface, method, args, invocation):
        if method in ("Inhibit", "AddInhibition"):
            # KDE's portal uses bit 4 for display idle and bit 1 for suspend.
            display = method == "Inhibit" or bool(args.get_child_value(0).get_uint32() & CHANGE_SCREEN_SETTINGS)
            try:
                cookie = state.add(sender, display)
            except OSError as error:
                invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", str(error))
            else:
                invocation.return_value(GLib.Variant("(u)", (cookie,)))
        else:
            state.release(sender, args.get_child_value(0).get_uint32())
            invocation.return_value(None)

    def owner_changed(connection, sender, path, interface, signal, args):
        name, old_owner, new_owner = args.unpack()
        if name == old_owner and not new_owner:
            state.disconnected(name)

    interfaces = Gio.DBusNodeInfo.new_for_xml(INTROSPECTION)
    for path in ("/ScreenSaver", "/org/freedesktop/ScreenSaver"):
        bus.register_object(path, interfaces.lookup_interface(SCREENSAVER), method_call, None, None)
    bus.register_object("/org/kde/Solid/PowerManagement/PolicyAgent", interfaces.lookup_interface(POLICY_AGENT),
                        method_call, None, None)
    bus.signal_subscribe(BUS_NAME, BUS_NAME, "NameOwnerChanged", BUS_PATH, None, Gio.DBusSignalFlags.NONE, owner_changed)
    remaining = RemainingTime(bus, Gio, GLib)
    bus.register_object("/org/kde/Solid/PowerManagement", interfaces.lookup_interface(POWER_MANAGEMENT),
                        remaining.method_call, None, None)
    for name in (SCREENSAVER, POWER_MANAGEMENT, POLICY_AGENT):
        request_name(name)
    return True


def main():
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    bus.set_exit_on_close(True)
    if start(bus, Gio, GLib):
        GLib.MainLoop().run()


if __name__ == "__main__":
    main()
