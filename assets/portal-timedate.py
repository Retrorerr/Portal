#!/usr/bin/python3 -I
"""Publish the clock and time zone on the guest system bus, for the desktop's
clock settings. Run as `timedatectl`, show and change them: the real command
refuses to run without a booted systemd.

Android sets the clock, and an app cannot. The time zone follows Android's
until the user picks one here: Portal then keeps that one, noted in OVERRIDE,
which the app reads at every start.
"""

import os
import subprocess
import sys
import time
from pathlib import Path


NAME = "org.freedesktop.timedate1"
PATH = "/org/freedesktop/timedate1"
ZONES = Path("/usr/share/zoneinfo")
OVERRIDE = Path("/var/lib/localdesktop/timezone")
IDLE_SECONDS = 30
CLIENT = "/usr/bin/timedatectl"
ANDROID = "Android sets the clock. Change it in Android's Date & time settings."
INTERFACE = f"""<node>
  <interface name="{NAME}">
    <property name="Timezone" type="s" access="read"/>
    <property name="LocalRTC" type="b" access="read"/>
    <property name="CanNTP" type="b" access="read"/>
    <property name="NTP" type="b" access="read"/>
    <property name="NTPSynchronized" type="b" access="read"/>
    <property name="TimeUSec" type="t" access="read"/>
    <property name="RTCTimeUSec" type="t" access="read"/>
    <method name="SetTime"><arg type="x" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
    <method name="SetTimezone"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
    <method name="SetLocalRTC"><arg type="b" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
    <method name="SetNTP"><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
    <method name="ListTimezones"><arg type="as" direction="out"/></method>
  </interface>
</node>"""


def current_zone(root=Path("/")):
    try:
        target = os.readlink(root / "etc/localtime")
    except OSError:
        return "UTC"
    return target.partition("zoneinfo/")[2] or "UTC"


def zone_names(zones=ZONES):
    """The zones timedatectl lists: those in tzdata's own table, and UTC."""
    names = {"UTC"}
    for table in ("tzdata.zi", "tzdata/tzdata.zi"):
        try:
            for line in (zones / table).read_text().splitlines():
                fields = line.split()
                if fields[:1] == ["Z"]:
                    names.add(fields[1])
                elif fields[:1] == ["L"]:
                    names.add(fields[2])
            return sorted(names)
        except (OSError, IndexError):
            continue
    try:
        lines = (zones / "zone1970.tab").read_text().splitlines()
    except OSError:
        lines = []
    return sorted(names | {line.split("\t")[2] for line in lines if line.count("\t") >= 2 and line[0] != "#"})


def is_zone(name, zones=ZONES):
    parts = name.split("/")
    return bool(name) and all(part not in ("", ".", "..") for part in parts) and (zones / name).is_file()


def set_zone(name, root=Path("/")):
    """Use this zone now and after every start of Portal."""
    link = root / "etc/localtime"
    new = link.with_name("localtime.portal-new")
    new.unlink(missing_ok=True)
    new.symlink_to(f"/usr/share/zoneinfo/{name}")
    new.replace(link)
    (root / "etc/timezone").write_text(name + "\n")
    override = root / OVERRIDE.relative_to("/")
    override.parent.mkdir(parents=True, exist_ok=True)
    override.write_text(name + "\n")


def client(args):
    """The `timedatectl` command."""
    if (os.path.isdir("/run/systemd/system") or any(arg in ("-h", "--help", "--version") for arg in args)
            or any(arg.startswith(("-H", "-M", "--host", "--machine")) for arg in args)):
        os.execv(CLIENT, [CLIENT, *args])
    words, wanted, value_only = [], [], False
    args = list(args)
    while args:
        arg = args.pop(0)
        if arg in ("-p", "--property", "-P") and args:
            wanted += args.pop(0).split(",")
            value_only |= arg == "-P"
        elif arg.startswith(("--property=", "-p", "-P")):
            wanted += (arg.partition("=")[2] if arg.startswith("--") else arg[2:]).split(",")
            value_only |= arg.startswith("-P")
        elif arg == "--value":
            value_only = True
        elif not arg.startswith("-"):
            words.append(arg)
    verb = words[0] if words else "status"
    zone = current_zone()
    now = time.time()
    if verb == "status":
        local = time.localtime(now)
        day = "%a %Y-%m-%d %H:%M:%S %Z"
        print(f"               Local time: {time.strftime(day, local)}\n"
              f"           Universal time: {time.strftime(day[:-3], time.gmtime(now))} UTC\n"
              f"                 RTC time: n/a\n"
              f"                Time zone: {zone} ({time.strftime('%Z, %z', local)})\n"
              f"System clock synchronized: no\n"
              f"              NTP service: n/a\n"
              f"          RTC in local TZ: no\n\n{ANDROID}")
    elif verb == "show":
        values = {"Timezone": zone, "LocalRTC": "no", "CanNTP": "no", "NTP": "no", "NTPSynchronized": "no",
                  "TimeUSec": time.strftime("%a %Y-%m-%d %H:%M:%S %Z", time.localtime(now))}
        for key in wanted or values:
            if key in values:
                print(values[key] if value_only else f"{key}={values[key]}")
    elif verb == "list-timezones":
        print("\n".join(zone_names()))
    elif verb == "set-timezone" and len(words) == 2:
        # Asked for on the bus, where polkit decides who may.
        return subprocess.call(["busctl", "--system", "--quiet", "call", NAME, PATH, NAME, "SetTimezone", "sb",
                                words[1], "true"])
    elif verb in ("set-time", "set-ntp", "set-local-rtc"):
        print(f"Failed to {verb}: {ANDROID}", file=sys.stderr)
        return 1
    else:
        print(f"timedatectl {' '.join(words)}: not available in Portal, which runs without systemd", file=sys.stderr)
        return 1
    return 0


def main():
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.set_exit_on_close(True)
    loop = GLib.MainLoop()
    last_use = [time.monotonic()]

    def ask(name, path, interface, method, arguments, timeout=5000):
        return bus.call_sync(name, path, interface, method, arguments, None,
                             Gio.DBusCallFlags.NONE, timeout, None).unpack()

    def allowed(sender, interactive):
        """Whether polkit lets this caller change the time zone."""
        if ask("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
               "GetConnectionUnixUser", GLib.Variant("(s)", (sender,)))[0] == 0:
            return True
        subject = ("system-bus-name", {"name": GLib.Variant("s", sender)})
        reply = ask("org.freedesktop.PolicyKit1", "/org/freedesktop/PolicyKit1/Authority",
                    "org.freedesktop.PolicyKit1.Authority", "CheckAuthorization",
                    GLib.Variant("((sa{sv})sa{ss}us)", (subject, NAME + ".set-timezone", {}, int(interactive), "")),
                    120000)
        return reply[0][0]

    def get_property(connection, sender, path, interface, name):
        last_use[0] = time.monotonic()
        if name == "Timezone":
            return GLib.Variant("s", current_zone())
        if name.endswith("TimeUSec"):
            # Apps may not read the hardware clock, which Android keeps in UTC.
            return GLib.Variant("t", 0 if name.startswith("RTC") else int(time.time() * 1e6))
        return GLib.Variant("b", False)

    def request(connection, sender, path, interface, method, parameters, invocation):
        last_use[0] = time.monotonic()
        arguments = parameters.unpack()
        if method == "ListTimezones":
            invocation.return_value(GLib.Variant("(as)", (zone_names(),)))
        elif method != "SetTimezone":
            invocation.return_dbus_error("org.freedesktop.DBus.Error.NotSupported", ANDROID)
        elif not is_zone(arguments[0]):
            invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs",
                                         f"Invalid or not installed time zone '{arguments[0]}'")
        else:
            try:
                if not allowed(sender, arguments[1]):
                    invocation.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied",
                                                 "Not authorized to change the time zone")
                    return
                set_zone(arguments[0])
            except (OSError, GLib.Error) as error:
                invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", str(error))
                return
            connection.emit_signal(None, PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                                   GLib.Variant("(sa{sv}as)", (
                                       NAME, {"Timezone": GLib.Variant("s", arguments[0])}, [])))
            invocation.return_value(None)

    def leave_when_idle():
        # The bus starts it again for the next question.
        if time.monotonic() - last_use[0] > IDLE_SECONDS:
            loop.quit()
        return True

    info = Gio.DBusNodeInfo.new_for_xml(INTERFACE)
    bus.register_object(PATH, info.lookup_interface(NAME), request, get_property, None)
    if ask("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
           GLib.Variant("(su)", (NAME, 4)))[0] == 1:
        GLib.timeout_add_seconds(IDLE_SECONDS, leave_when_idle)
        loop.run()


if __name__ == "__main__":
    if os.path.basename(sys.argv[0]) == "timedatectl":
        sys.exit(client(sys.argv[1:]))
    main()
