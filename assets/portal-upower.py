#!/usr/bin/python3 -I
"""The Android battery as org.freedesktop.UPower on the guest's system bus.

Android denies apps /sys/class/power_supply, so upowerd finds no battery in
Portal. Portal writes each Android battery reading to /run/portal/battery
(src/core/battery.rs); this service publishes it the way upowerd would, so
Plasma's battery indicator (Solid's UPower backend) and `upower -d` show it.
portal-system-services starts it with the system bus.
"""

import os
import sys
import time

READING = "/run/portal/battery"
BUS_NAME = "org.freedesktop.UPower"
UPOWER_PATH = "/org/freedesktop/UPower"
DEVICES = UPOWER_PATH + "/devices/"
BATTERY_PATH = DEVICES + "battery_portal"
LINE_POWER_PATH = DEVICES + "line_power_portal"
DISPLAY_PATH = DEVICES + "DisplayDevice"
# Catches a reading the file monitor missed; the monitor normally wakes us.
POLL_SECONDS = 30

# UPower enums.
TYPE_LINE_POWER, TYPE_BATTERY = 1, 2
STATE_UNKNOWN, STATE_CHARGING, STATE_DISCHARGING, STATE_EMPTY, STATE_FULL, STATE_PENDING_CHARGE = 0, 1, 2, 3, 4, 5
WARNING_NONE, WARNING_LOW, WARNING_CRITICAL = 1, 3, 4
LEVEL_NONE = 1
TECHNOLOGY = {"li-ion": 1, "li-poly": 2, "lifepo4": 3, "lead-acid": 4, "nicd": 5, "nimh": 6}

DEVICE_PROPERTIES = (
    ("NativePath", "s"), ("Vendor", "s"), ("Model", "s"), ("Serial", "s"), ("UpdateTime", "t"),
    ("Type", "u"), ("PowerSupply", "b"), ("HasHistory", "b"), ("HasStatistics", "b"), ("Online", "b"),
    ("Energy", "d"), ("EnergyEmpty", "d"), ("EnergyFull", "d"), ("EnergyFullDesign", "d"),
    ("EnergyRate", "d"), ("Voltage", "d"), ("ChargeCycles", "i"), ("Luminosity", "d"),
    ("TimeToEmpty", "x"), ("TimeToFull", "x"), ("Percentage", "d"), ("Temperature", "d"),
    ("IsPresent", "b"), ("State", "u"), ("IsRechargeable", "b"), ("Capacity", "d"),
    ("Technology", "u"), ("WarningLevel", "u"), ("BatteryLevel", "u"), ("IconName", "s"),
)

INTROSPECTION = f"""<node>
  <interface name="org.freedesktop.UPower">
    <method name="EnumerateDevices"><arg type="ao" direction="out"/></method>
    <method name="GetDisplayDevice"><arg type="o" direction="out"/></method>
    <method name="GetCriticalAction"><arg type="s" direction="out"/></method>
    <signal name="DeviceAdded"><arg type="o"/></signal>
    <signal name="DeviceRemoved"><arg type="o"/></signal>
    <property name="DaemonVersion" type="s" access="read"/>
    <property name="OnBattery" type="b" access="read"/>
    <property name="LidIsClosed" type="b" access="read"/>
    <property name="LidIsPresent" type="b" access="read"/>
  </interface>
  <interface name="org.freedesktop.UPower.Device">
    <method name="Refresh"/>
    <method name="GetHistory">
      <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="u" direction="in"/>
      <arg type="a(udu)" direction="out"/>
    </method>
    <method name="GetStatistics">
      <arg type="s" direction="in"/><arg type="a(dd)" direction="out"/>
    </method>
    {"".join(f'<property name="{name}" type="{kind}" access="read"/>' for name, kind in DEVICE_PROPERTIES)}
  </interface>
</node>"""


def read_reading():
    """The key=value reading, or {} when Portal has not written one."""
    try:
        with open(READING, encoding="utf-8") as reading:
            text = reading.read(4096)
    except OSError:
        return {}
    values = {}
    for line in text.splitlines():
        key, separator, value = line.partition("=")
        if separator:
            values[key] = value
    return values


def number(values, key, default=0.0):
    try:
        return float(values[key])
    except (KeyError, ValueError):
        return default


def battery_icon(percentage, state):
    if state == STATE_FULL:
        return "battery-full-charged-symbolic"
    level = "full" if percentage >= 60 else "good" if percentage >= 30 else "low" if percentage >= 10 else "caution"
    if percentage < 1 and state != STATE_CHARGING:
        level = "empty"
    return f"battery-{level}{'-charging' if state in (STATE_CHARGING, STATE_PENDING_CHARGE) else ''}-symbolic"


class DischargeRate:
    """Time to empty from how fast the charge has been falling.

    Android tells apps neither the discharge current reliably nor a time
    estimate, so this measures it the way a person would: the time between
    whole-percent drops since the device was unplugged. Until two drops have
    been seen it reports 0, which UPower clients show as "estimating".
    """

    WINDOW_SECONDS = 30 * 60

    def __init__(self):
        self.drops = []  # (monotonic seconds, percentage) at each observed drop
        self.last = None

    def update(self, values):
        now = time.monotonic()
        percentage = number(values, "percentage", -1.0)
        discharging = values.get("present") == "1" and values.get("state") == str(STATE_DISCHARGING)
        if not discharging:
            self.drops.clear()
            self.last = None
            return 0
        if self.last is not None and percentage < self.last:
            # A jump of several points within minutes is a recalibration or a
            # resumed reading, not consumption: measure again from here.
            if self.last - percentage > 5 and (not self.drops or now - self.drops[-1][0] < 300):
                self.drops.clear()
            self.drops.append((now, percentage))
            # Keep recent drops, but always the two needed for a rate.
            while len(self.drops) > 2 and now - self.drops[0][0] > self.WINDOW_SECONDS:
                self.drops.pop(0)
        elif self.last is not None and percentage > self.last:
            self.drops.clear()
        self.last = percentage
        if len(self.drops) < 2:
            return 0
        (start, first), (end, latest) = self.drops[0], self.drops[-1]
        if end - start < 60 or first <= latest:
            return 0
        per_second = (first - latest) / (end - start)
        return max(0, int(latest / per_second - (now - end)))


def device_properties(values, time_to_empty=0):
    """UPower Device properties for the battery, line power and display device."""
    present = values.get("present") == "1"
    online = values.get("online") == "1"
    percentage = max(0.0, min(100.0, number(values, "percentage")))
    try:
        state = int(values.get("state", STATE_UNKNOWN))
    except ValueError:
        state = STATE_UNKNOWN
    if state == STATE_DISCHARGING and percentage < 1:
        state = STATE_EMPTY
    if state == STATE_DISCHARGING and percentage <= 5:
        warning = WARNING_CRITICAL
    elif state == STATE_DISCHARGING and percentage <= 10:
        warning = WARNING_LOW
    else:
        warning = WARNING_NONE
    if state == STATE_DISCHARGING and values.get("low") == "1":
        warning = max(warning, WARNING_LOW)
    try:
        cycles = int(values.get("cycle_count", -1))
    except ValueError:
        cycles = -1
    now = int(time.time())
    common = {
        "NativePath": "", "Vendor": "", "Model": "", "Serial": "", "UpdateTime": now,
        "Type": TYPE_BATTERY, "PowerSupply": True, "HasHistory": False, "HasStatistics": False,
        "Online": False, "Energy": 0.0, "EnergyEmpty": 0.0, "EnergyFull": 0.0, "EnergyFullDesign": 0.0,
        "EnergyRate": 0.0, "Voltage": 0.0, "ChargeCycles": -1, "Luminosity": 0.0,
        "TimeToEmpty": 0, "TimeToFull": 0, "Percentage": 0.0, "Temperature": 0.0, "IsPresent": False,
        "State": STATE_UNKNOWN, "IsRechargeable": False, "Capacity": 0.0, "Technology": 0,
        "WarningLevel": WARNING_NONE, "BatteryLevel": LEVEL_NONE, "IconName": "",
    }
    battery = dict(common)
    if present:
        battery.update({
            "NativePath": "android-battery", "Model": "Android battery", "Voltage": number(values, "voltage"),
            "Energy": max(0.0, number(values, "energy_nwh")) / 1_000_000_000,
            "ChargeCycles": cycles if 0 <= cycles <= 2**31 - 1 else -1,
            # Unsigned as upowerd reports it. Zero means unavailable here.
            "EnergyRate": max(0.0, number(values, "power")),
            "TimeToFull": int(number(values, "time_to_full")), "Percentage": percentage, "TimeToEmpty": time_to_empty,
            "Temperature": number(values, "temperature"), "IsPresent": True, "IsRechargeable": True, "State": state,
            "Technology": TECHNOLOGY.get(values.get("technology", "").lower(), 0),
            "WarningLevel": warning, "IconName": battery_icon(percentage, state),
        })
    sources = {"usb": "USB", "ac": "AC", "wireless": "Wireless", "dock": "Dock"}
    line_power = dict(common, NativePath="android-charger",
                      Model=sources.get(values.get("source"), "Android charger"),
                      Type=TYPE_LINE_POWER, Online=online,
                      IconName="ac-adapter-symbolic")
    # Without a battery the display device is empty, as upowerd leaves it.
    display = dict(battery, NativePath="", Model="", PowerSupply=present)
    return present, online, {BATTERY_PATH: battery, LINE_POWER_PATH: line_power, DISPLAY_PATH: display}


class Service:
    def __init__(self, bus, GLib, interfaces):
        self.bus = bus
        self.GLib = GLib
        self.interfaces = interfaces
        self.registrations = {}
        self.discharge = DischargeRate()
        self.present, self.online, self.devices = self.read()

    def read(self):
        values = read_reading()
        return device_properties(values, self.discharge.update(values))

    def variant(self, kind, value):
        return self.GLib.Variant(kind, value)

    def device_variant(self, path, name):
        kind = dict(DEVICE_PROPERTIES)[name]
        return self.variant(kind, self.devices[path][name])

    def manager_variant(self, name):
        return {
            "DaemonVersion": self.variant("s", "1.90.0"),
            "OnBattery": self.variant("b", self.present and not self.online),
            "LidIsClosed": self.variant("b", False),
            "LidIsPresent": self.variant("b", False),
        }[name]

    def exported_devices(self):
        return [LINE_POWER_PATH] + ([BATTERY_PATH] if self.present else [])

    def method_call(self, connection, sender, path, interface, method, args, invocation):
        if method == "EnumerateDevices":
            invocation.return_value(self.variant("(ao)", (self.exported_devices(),)))
        elif method == "GetDisplayDevice":
            invocation.return_value(self.variant("(o)", (DISPLAY_PATH,)))
        elif method == "GetCriticalAction":
            # Android shuts the device down itself; the guest does nothing.
            invocation.return_value(self.variant("(s)", ("Ignore",)))
        elif method == "Refresh":
            self.reload()
            invocation.return_value(None)
        elif method == "GetHistory":
            invocation.return_value(self.variant("(a(udu))", ([],)))
        elif method == "GetStatistics":
            invocation.return_value(self.variant("(a(dd))", ([],)))
        else:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method)

    def get_property(self, connection, sender, path, interface, name):
        if path == UPOWER_PATH:
            return self.manager_variant(name)
        return self.device_variant(path, name)

    def register(self, path, interface):
        if path not in self.registrations:
            self.registrations[path] = self.bus.register_object(
                path, self.interfaces.lookup_interface(interface),
                self.method_call, self.get_property, None)

    def unregister(self, path):
        registration = self.registrations.pop(path, None)
        if registration is not None:
            self.bus.unregister_object(registration)

    def start(self):
        self.register(UPOWER_PATH, "org.freedesktop.UPower")
        self.register(DISPLAY_PATH, "org.freedesktop.UPower.Device")
        for path in self.exported_devices():
            self.register(path, "org.freedesktop.UPower.Device")

    def properties_changed(self, path, interface, changed):
        if changed:
            self.bus.emit_signal(None, path, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                                 self.variant("(sa{sv}as)", (interface, changed, [])))

    def reload(self):
        old_present, old_online, old_devices = self.present, self.online, self.devices
        self.present, self.online, self.devices = self.read()
        if self.present and not old_present:
            self.register(BATTERY_PATH, "org.freedesktop.UPower.Device")
            self.bus.emit_signal(None, UPOWER_PATH, BUS_NAME, "DeviceAdded", self.variant("(o)", (BATTERY_PATH,)))
        elif old_present and not self.present:
            self.bus.emit_signal(None, UPOWER_PATH, BUS_NAME, "DeviceRemoved", self.variant("(o)", (BATTERY_PATH,)))
            self.unregister(BATTERY_PATH)
        for path, properties in self.devices.items():
            if path == BATTERY_PATH and not self.present:
                continue
            old = old_devices[path]
            changed = {name: self.device_variant(path, name) for name, _ in DEVICE_PROPERTIES
                       if name != "UpdateTime" and properties[name] != old[name]}
            if changed:
                changed["UpdateTime"] = self.device_variant(path, "UpdateTime")
            self.properties_changed(path, "org.freedesktop.UPower.Device", changed)
        if (old_present and not old_online) != (self.present and not self.online):
            self.properties_changed(UPOWER_PATH, BUS_NAME, {"OnBattery": self.manager_variant("OnBattery")})


def main():
    try:
        from gi.repository import Gio, GLib
    except ImportError:
        print("portal-upower: python3-gi is missing; the battery stays hidden", file=sys.stderr)
        return 1

    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
    bus.set_exit_on_close(True)
    # DO_NOT_QUEUE: a running upowerd keeps the name.
    reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                          GLib.Variant("(su)", (BUS_NAME, 4)), None, Gio.DBusCallFlags.NONE, -1, None)
    if reply.unpack()[0] != 1:
        return 0

    service = Service(bus, GLib, Gio.DBusNodeInfo.new_for_xml(INTROSPECTION))
    service.start()

    os.makedirs(os.path.dirname(READING), exist_ok=True)
    reading = Gio.File.new_for_path(READING)
    monitor = reading.monitor_file(Gio.FileMonitorFlags.WATCH_MOVES, None)
    monitor.connect("changed", lambda *_: service.reload())

    def poll():
        service.reload()
        return True

    GLib.timeout_add_seconds(POLL_SECONDS, poll)
    GLib.MainLoop().run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
