#!/usr/bin/python3 -I
"""Expose Android display inhibition on the guest system bus."""

import os
import socket
import struct
import subprocess


NAME = "org.freedesktop.login1"
PATH = "/org/freedesktop/login1"
MANAGER = NAME + ".Manager"
DELAY_MS = 5000
INTERFACE = f"""<node>
  <interface name="{MANAGER}">
    <property name="InhibitDelayMaxUSec" type="t" access="read"/>
    <property name="PreparingForSleep" type="b" access="read"/>
    <property name="BlockInhibited" type="s" access="read"/>
    <property name="DelayInhibited" type="s" access="read"/>
    <signal name="PrepareForSleep"><arg type="b"/></signal>
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="h" direction="out"/>
    </method>
  </interface>
</node>"""


def android_lock_only():
    """Only a confirmed passwordless desktop relies on Android for wake."""
    import pwd

    try:
        user = pwd.getpwuid(1000).pw_name
        result = subprocess.run(["/usr/bin/passwd", "-S", user], capture_output=True,
                                timeout=1, check=True, env={"LC_ALL": "C", "PATH": "/usr/bin"})
        return result.stdout.split()[1:2] == [b"NP"]
    except (KeyError, OSError, subprocess.SubprocessError):
        return False


class SleepEvents:
    """Wait for holders present at screen-off, bounded by the broadcast budget."""

    def __init__(self, address, bus, glib, host_lock):
        self.bus = bus
        self.glib = glib
        self.host_lock = host_lock
        self.pid = int(address.rsplit(".", 1)[1])
        self.sleeping = False
        self.holders = set()
        self.waiting = set()
        self.pending = None
        self.timer = None
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(address + ".sleep")
        self.listener.listen()
        self.listener.setblocking(False)
        self.watch(self.listener, self.accept)

    def watch(self, sock, callback):
        self.glib.io_add_watch(sock, self.glib.IO_IN | self.glib.IO_HUP | self.glib.IO_ERR, callback)

    def accept(self, *_):
        try:
            peer, _ = self.listener.accept()
        except BlockingIOError:
            return True
        pid, _, _ = struct.unpack("3i", peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if pid != self.pid:
            peer.close()
        else:
            peer.setblocking(False)
            self.watch(peer, lambda *_: self.receive(peer))
        return True

    def receive(self, peer):
        try:
            value = peer.recv(1)
        except OSError:
            value = b""
        if value not in (b"\x00", b"\x01"):
            peer.close()
            return False
        self.finish()
        # A display blank is not a Linux suspend. Pair wake signals only
        # with guest sleep cycles, and recheck after password changes.
        sleeping = value == b"\x01"
        if sleeping == self.sleeping or (sleeping and self.host_lock()):
            peer.close()
            return False
        self.sleeping = sleeping
        if self.sleeping and self.holders:
            self.pending = peer
            self.waiting = self.holders.copy()
            self.timer = self.glib.timeout_add(DELAY_MS, self.expire)
        else:
            peer.close()
        self.bus.emit_signal(None, PATH, MANAGER, "PrepareForSleep",
                             self.glib.Variant("(b)", (self.sleeping,)))
        return False

    def expire(self):
        self.timer = None
        self.finish()
        return False

    def finish(self):
        if self.timer is not None:
            self.glib.source_remove(self.timer)
            self.timer = None
        if self.pending is not None:
            self.pending.close()
            self.pending = None
        self.waiting.clear()

    def delay(self):
        holder, client = socket.socketpair()
        self.holders.add(holder)

        def release(*_):
            self.holders.remove(holder)
            self.waiting.discard(holder)
            holder.close()
            if not self.waiting:
                self.finish()
            return False

        self.glib.io_add_watch(holder, self.glib.IO_HUP | self.glib.IO_ERR, release)
        return client


def main():
    from gi.repository import Gio, GLib

    address = "\0" + os.environ["PORTAL_SCREEN_INHIBIT_SOCKET"]
    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.set_exit_on_close(True)
    events = SleepEvents(address, bus, GLib, android_lock_only)

    def get_property(connection, sender, path, interface, name):
        if name == "InhibitDelayMaxUSec":
            return GLib.Variant("t", DELAY_MS * 1000)
        if name == "BlockInhibited":
            return GLib.Variant("s", "")
        if name == "DelayInhibited":
            return GLib.Variant("s", "sleep" if events.holders else "")
        return GLib.Variant("b", events.sleeping)

    def request(connection, sender, path, interface, method, parameters, invocation):
        what, who, why, mode = parameters.unpack()
        delay = mode == "delay" and what == "sleep"
        if not delay and (mode != "block" or not set(what.split(":")) <= {"idle", "sleep"}):
            invocation.return_dbus_error("org.freedesktop.DBus.Error.NotSupported",
                                         "Only display inhibition and sleep preparation are available")
            return
        try:
            # The returned descriptor owns the Android connection. Even a
            # crashed or exec'd client releases it on the last close.
            with events.delay() if delay else socket.socket(socket.AF_UNIX) as sock:
                if not delay:
                    sock.connect(address)
                fds = Gio.UnixFDList.new()
                index = fds.append(sock.fileno())
                invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (index,)), fds)
        except (OSError, GLib.Error) as error:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", str(error))

    info = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    bus.register_object(PATH, info.lookup_interface(MANAGER), request, get_property, None)
    result = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                           "org.freedesktop.DBus", "RequestName", GLib.Variant("(su)", (NAME, 4)),
                           None, Gio.DBusCallFlags.NONE, -1, None)
    if result.unpack()[0] == 1:
        GLib.MainLoop().run()


if __name__ == "__main__":
    main()
