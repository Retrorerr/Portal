"""Expose Android display inhibition and the desktop session on the guest system bus.

The guest has one login and no machine to turn off. Power Off, Restart and
Log Out all end that desktop session, as they do in Plasma. Portal then closes,
or starts the desktop again after a Restart.
Android owns suspend and hibernation, so those report "na". It also owns
locking until the user sets a password: a guest lock screen could then only
trap them, since some lockers reject an empty password.
"""

import errno
import os
import pwd
import socket
import struct
import subprocess


NAME = "org.freedesktop.login1"
PATH = "/org/freedesktop/login1"
MANAGER = NAME + ".Manager"
DELAY_MS = 5000
UID = 1000
RUNTIME = f"/run/user/{UID}"
BACKLIGHT = "/sys/class/backlight"
SESSION_ID = "1"
SESSION = NAME + ".Session"
SESSION_PATH = PATH + "/session/_31"
USER_PATH = f"{PATH}/user/_{UID}"
SEAT_PATH = PATH + "/seat/seat0"
# Clients may name their own session without looking up its ID.
SESSION_PATHS = (SESSION_PATH, PATH + "/session/self", PATH + "/session/auto")
END = ("PowerOff", "Reboot", "Halt")
# Everything a program may ask login1 to hold back. Android owns the lid, the
# power keys and turning the device off, so locks on those are granted and
# hold nothing, as on a computer without a lid.
LOCKS = {"shutdown", "sleep", "idle", "handle-power-key", "handle-suspend-key",
         "handle-hibernate-key", "handle-reboot-key", "handle-lid-switch"}
UNAVAILABLE = ("Suspend", "Hibernate", "HybridSleep", "SuspendThenHibernate", "Sleep")


def method(name, inputs="", output=""):
    arguments = "".join(f'<arg type="{kind}" direction="in"/>' for kind in inputs)
    if output:
        arguments += f'<arg type="{output}" direction="out"/>'
    return f'<method name="{name}">{arguments}</method>'


MANAGER_METHODS = "".join((
    *(method("Can" + verb, output="s") for verb in END + UNAVAILABLE),
    *(method(verb, "b") + method(verb + "WithFlags", "t") for verb in END),
    method("GetSession", "s", "o"),
    method("GetSessionByPID", "u", "o"),
    method("GetUser", "u", "o"),
    method("GetSeat", "s", "o"),
    method("ListSessions", output="a(susso)"),
    method("ActivateSession", "s"),
    method("TerminateSession", "s"),
    method("TerminateUser", "u"),
    method("LockSession", "s"),
    method("UnlockSession", "s"),
    method("LockSessions"),
    method("UnlockSessions"),
))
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
    {MANAGER_METHODS}
  </interface>
  <interface name="{SESSION}">
    <property name="Id" type="s" access="read"/>
    <property name="User" type="(uo)" access="read"/>
    <property name="Name" type="s" access="read"/>
    <property name="Seat" type="(so)" access="read"/>
    <property name="Type" type="s" access="read"/>
    <property name="Class" type="s" access="read"/>
    <property name="Desktop" type="s" access="read"/>
    <property name="State" type="s" access="read"/>
    <property name="Active" type="b" access="read"/>
    <property name="Remote" type="b" access="read"/>
    <property name="IdleHint" type="b" access="read"/>
    <property name="LockedHint" type="b" access="read"/>
    <signal name="Lock"/>
    <signal name="Unlock"/>
    <method name="Activate"/>
    <method name="Terminate"/>
    <method name="Lock"/>
    <method name="Unlock"/>
    <method name="SetBrightness">
      <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="u" direction="in"/>
    </method>
    <method name="SetIdleHint"><arg type="b" direction="in"/></method>
    <method name="SetLockedHint"><arg type="b" direction="in"/></method>
  </interface>
</node>"""


def end_session():
    """Ask the running desktop to log out, so its apps can save or refuse."""
    fd = os.open(RUNTIME + "/portal-logout.fifo", os.O_WRONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    try:
        os.write(fd, b"logout\n")
    finally:
        os.close(fd)


def note_restart(wanted):
    """Tell Portal whether to start the desktop again once this one ends."""
    path = RUNTIME + "/portal-restart-requested"
    try:
        os.unlink(path)
    except FileNotFoundError:
        pass
    if wanted:
        os.close(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600))


class NoPassword(Exception):
    """A lock request for a user without a password to unlock with."""


class Session:
    """The desktop login as login1 describes it, for lockers and power menus."""

    def __init__(self, bus, glib, host_lock):
        self.bus = bus
        self.host_lock = host_lock
        self.variant = glib.Variant
        self.hints = {"IdleHint": False, "LockedHint": False}

    def signal(self, name):
        self.bus.emit_signal(None, SESSION_PATH, SESSION, name, None)

    def get_property(self, connection, sender, path, interface, name):
        if name in self.hints:
            return self.variant("b", self.hints[name])
        if name in ("Active", "Remote"):
            return self.variant("b", name == "Active")
        if name == "User":
            return self.variant("(uo)", (UID, USER_PATH))
        if name == "Seat":
            return self.variant("(so)", ("seat0", SEAT_PATH))
        return self.variant("s", {
            "Id": SESSION_ID, "Type": "wayland", "Class": "user", "State": "active",
            "Name": pwd.getpwuid(UID).pw_name}.get(name, ""))

    def call(self, method, arguments):
        """Return the reply, or None for a method another handler owns."""
        verb = method.removesuffix("WithFlags")
        if verb in END or method in ("Terminate", "TerminateSession", "TerminateUser"):
            note_restart(verb == "Reboot")
            end_session()
            return ()
        if method in ("Lock", "LockSession", "LockSessions"):
            if self.host_lock():
                raise NoPassword("Set a password with passwd to use the lock screen")
            self.signal("Lock")
            return ()
        if method in ("Unlock", "UnlockSession", "UnlockSessions"):
            self.signal("Unlock")
            return ()
        if method == "SetBrightness":
            subsystem, name, value = arguments
            if subsystem != "backlight" or name not in os.listdir(BACKLIGHT):
                raise FileNotFoundError(errno.ENODEV, f"No device {subsystem}:{name}")
            with open(os.path.join(BACKLIGHT, name, "brightness"), "w") as file:
                file.write(f"{value}\n")
            return ()
        if method in ("SetIdleHint", "SetLockedHint"):
            name = method[3:]
            if self.hints[name] != arguments[0]:
                self.hints[name] = arguments[0]
                self.bus.emit_signal(None, SESSION_PATH, "org.freedesktop.DBus.Properties",
                                     "PropertiesChanged", self.variant("(sa{sv}as)", (
                                         SESSION, {name: self.variant("b", arguments[0])}, [])))
            return ()
        if method in ("Activate", "ActivateSession"):
            return ()
        if method.startswith("Can"):
            return self.variant("(s)", ("yes" if method[3:] in END else "na",))
        if method in ("GetSession", "GetSessionByPID"):
            return self.variant("(o)", (SESSION_PATH,))
        if method == "GetUser":
            return self.variant("(o)", (USER_PATH,))
        if method == "GetSeat":
            return self.variant("(o)", (SEAT_PATH,))
        if method == "ListSessions":
            return self.variant("(a(susso))", ([(
                SESSION_ID, UID, pwd.getpwuid(UID).pw_name, "seat0", SESSION_PATH)],))
        return None


def android_lock_only():
    """Only a confirmed passwordless desktop relies on Android for wake."""
    try:
        user = pwd.getpwuid(UID).pw_name
        result = subprocess.run(["/usr/bin/passwd", "-S", user], capture_output=True,
                                timeout=1, check=True, env={"LC_ALL": "C", "PATH": "/usr/bin"})
        return result.stdout.split()[1:2] == [b"NP"]
    except (KeyError, OSError, subprocess.SubprocessError):
        return False


def lock_effect(what, mode):
    """What an inhibitor lock does here: "display" keeps the screen on,
    "delay" is told before sleep, "none" is granted without effect, and None
    means login1 would refuse it too."""
    wanted = set(what.split(":"))
    if not wanted <= LOCKS or mode not in ("block", "block-weak", "delay"):
        return None
    if mode == "delay":
        # login1 only delays shutdown and sleep.
        if not wanted <= {"shutdown", "sleep"}:
            return None
        return "delay" if "sleep" in wanted else "none"
    return "display" if wanted & {"idle", "sleep"} else "none"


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


def start(bus, Gio, GLib):
    address = "\0" + os.environ["PORTAL_SCREEN_INHIBIT_SOCKET"]
    events = SleepEvents(address, bus, GLib, android_lock_only)
    session = Session(bus, GLib, android_lock_only)

    def get_property(connection, sender, path, interface, name):
        if name == "InhibitDelayMaxUSec":
            return GLib.Variant("t", DELAY_MS * 1000)
        if name == "BlockInhibited":
            return GLib.Variant("s", "")
        if name == "DelayInhibited":
            return GLib.Variant("s", "sleep" if events.holders else "")
        return GLib.Variant("b", events.sleeping)

    def request(connection, sender, path, interface, method, parameters, invocation):
        if method != "Inhibit":
            try:
                reply = session.call(method, parameters.unpack())
            except NoPassword as error:
                invocation.return_dbus_error(NAME + ".NoPassword", str(error))
                return
            except OSError as error:
                invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed",
                                             error.strerror if method == "SetBrightness"
                                             else f"The desktop session is not running: {error.strerror}")
                return
            invocation.return_value(None if reply == () else reply)
            return
        what, who, why, mode = parameters.unpack()
        effect = lock_effect(what, mode)
        if effect is None:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs",
                                         f"Invalid inhibitor lock: {what} {mode}")
            return
        try:
            # The returned descriptor owns the Android connection. Even a
            # crashed or exec'd client releases it on the last close.
            with events.delay() if effect == "delay" else socket.socket(socket.AF_UNIX) as sock:
                if effect == "display":
                    sock.connect(address)
                fds = Gio.UnixFDList.new()
                index = fds.append(sock.fileno())
                invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (index,)), fds)
        except (OSError, GLib.Error) as error:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", str(error))

    info = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    bus.register_object(PATH, info.lookup_interface(MANAGER), request, get_property, None)
    for path in SESSION_PATHS:
        bus.register_object(path, info.lookup_interface(SESSION), request,
                            session.get_property, None)
    result = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                           "org.freedesktop.DBus", "RequestName", GLib.Variant("(su)", (NAME, 4)),
                           None, Gio.DBusCallFlags.NONE, -1, None)
    return result.unpack()[0] == 1 and (events, session)
