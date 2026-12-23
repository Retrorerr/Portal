"""Android's network as org.freedesktop.NetworkManager on the guest's system bus.

Android runs the network, so NetworkManager has nothing to manage in Portal and
every panel, `nmcli` and network-aware app would think the desktop is offline.
Portal writes the active network to /run/portal/network (AndroidNetwork.kt);
this publishes it read-only through the interfaces those clients read. Requests
to change it are refused with a message that says where to do it.
portal-bus runs it.
"""

import ipaddress
import re
import subprocess
import uuid

READING = "/run/portal/network"
BUS_NAME = "org.freedesktop.NetworkManager"
ROOT = "/org/freedesktop"
NM = ROOT + "/NetworkManager"
SETTINGS = NM + "/Settings"
AGENTS = NM + "/AgentManager"
NONE = "/"

# Android hides the hardware address from apps and reports this one instead.
HIDDEN_MAC = "02:00:00:00:00:00"
DEVICE_DISCONNECTED, DEVICE_ACTIVATED = 30, 100
MANAGER_DISCONNECTED, MANAGER_CONNECTED = 20, 70
CONNECTIVITY_NONE, CONNECTIVITY_PORTAL, CONNECTIVITY_LIMITED, CONNECTIVITY_FULL = 1, 2, 3, 4
AP_PRIVACY = 1
CCMP = 0x8 | 0x80
# WifiInfo.getCurrentSecurityType(): the access point's RSN flags.
SECURITY = {0: 0, 1: 0, 3: 0x200 | CCMP, 4: 0x400 | CCMP, 6: 0x800 | CCMP}
RSN_PSK = 0x100 | CCMP

# transport: (object number, NM device type, connection type, name, interface)
TRANSPORTS = {
    "wifi": (1, 2, "802-11-wireless", "Wi-Fi", "wlan0"),
    "ethernet": (2, 1, "802-3-ethernet", "Ethernet", "eth0"),
    "cellular": (3, 8, "gsm", "Mobile data", "rmnet0"),
    "other": (4, 14, "generic", "Android network", "net0"),
}

PREFIX = BUS_NAME + "."
DEVICE = PREFIX + "Device"
CONNECTION = PREFIX + "Settings.Connection"
ACTIVE = PREFIX + "Connection.Active"
SETTINGS_TYPE = "a{sa{sv}}"

# Methods as name: (argument types, result types), then signals.
METHODS = {
    BUS_NAME: {
        "Reload": ("u", ""), "GetDevices": ("", "ao"), "GetAllDevices": ("", "ao"),
        "GetDeviceByIpIface": ("s", "o"), "ActivateConnection": ("ooo", "o"),
        "AddAndActivateConnection": (SETTINGS_TYPE + "oo", "oo"),
        "AddAndActivateConnection2": (SETTINGS_TYPE + "ooa{sv}", "ooa{sv}"),
        "DeactivateConnection": ("o", ""), "Sleep": ("b", ""), "Enable": ("b", ""),
        "GetPermissions": ("", "a{ss}"), "SetLogging": ("ss", ""), "GetLogging": ("", "ss"),
        "CheckConnectivity": ("", "u"), "state": ("", "u"),
    },
    DEVICE: {
        "Reapply": (SETTINGS_TYPE + "tu", ""), "GetAppliedConnection": ("u", SETTINGS_TYPE + "t"),
        "Disconnect": ("", ""), "Delete": ("", ""),
    },
    DEVICE + ".Wireless": {
        "GetAccessPoints": ("", "ao"), "GetAllAccessPoints": ("", "ao"), "RequestScan": ("a{sv}", ""),
    },
    PREFIX + "Settings": {
        "ListConnections": ("", "ao"), "GetConnectionByUuid": ("s", "o"),
        "AddConnection": (SETTINGS_TYPE, "o"), "AddConnectionUnsaved": (SETTINGS_TYPE, "o"),
        "AddConnection2": (SETTINGS_TYPE + "ua{sv}", "oa{sv}"),
        "ReloadConnections": ("", "b"), "SaveHostname": ("s", ""),
    },
    CONNECTION: {
        "GetSettings": ("", SETTINGS_TYPE), "GetSecrets": ("s", SETTINGS_TYPE), "ClearSecrets": ("", ""),
        "Update": (SETTINGS_TYPE, ""), "UpdateUnsaved": (SETTINGS_TYPE, ""),
        "Update2": (SETTINGS_TYPE + "ua{sv}", "a{sv}"), "Delete": ("", ""), "Save": ("", ""),
    },
    PREFIX + "AgentManager": {
        "Register": ("s", ""), "RegisterWithCapabilities": ("su", ""), "Unregister": ("", ""),
    },
    "org.freedesktop.DBus.ObjectManager": {"GetManagedObjects": ("", "a{oa{sa{sv}}}")},
}
SIGNALS = {
    BUS_NAME: {"CheckPermissions": "", "StateChanged": "u", "DeviceAdded": "o", "DeviceRemoved": "o"},
    DEVICE: {"StateChanged": "uuu"},
    DEVICE + ".Wireless": {"AccessPointAdded": "o", "AccessPointRemoved": "o"},
    PREFIX + "Settings": {"NewConnection": "o", "ConnectionRemoved": "o"},
    CONNECTION: {"Updated": "", "Removed": ""},
    ACTIVE: {"StateChanged": "uu"},
    "org.freedesktop.DBus.ObjectManager": {
        "InterfacesAdded": "oa{sa{sv}}", "InterfacesRemoved": "oas",
    },
}
PERMISSIONS = (
    "enable-disable-network", "enable-disable-wifi", "enable-disable-wwan", "enable-disable-wimax",
    "sleep-wake", "network-control", "wifi.share.protected", "wifi.share.open", "settings.modify.system",
    "settings.modify.own", "settings.modify.hostname", "settings.modify.global-dns", "reload",
    "checkpoint-rollback", "enable-disable-statistics", "enable-disable-connectivity-check", "wifi.scan",
)


def parse(text):
    """The key=value reading, or None when Portal has not written one."""
    values = {}
    for line in text.splitlines():
        key, separator, value = line.partition("=")
        if separator:
            values[key] = value
    return values if "transport" in values else None


def integer(values, key, default=0, low=0, high=2**31 - 1):
    try:
        value = int(values[key])
    except (KeyError, ValueError):
        return default
    return value if low <= value <= high else default


def strength(values):
    """NetworkManager's percentage for a signal in dBm, in steps of five so
    ordinary jitter does not wake every panel."""
    rssi = integer(values, "rssi", None, -127, 0)
    if rssi is None:
        return 100
    return max(5, min(100, 5 * round(2 * (rssi + 100) / 5)))


def connectivity(values):
    if values.get("transport") not in TRANSPORTS:
        return CONNECTIVITY_NONE
    if values.get("captive") == "1":
        return CONNECTIVITY_PORTAL
    return CONNECTIVITY_FULL if values.get("validated") == "1" else CONNECTIVITY_LIMITED


def split_type(signature):
    """The complete types in a D-Bus signature, for one <arg> each."""
    types, start, depth = [], 0, 0
    for index, char in enumerate(signature):
        depth += (char in "({") - (char in ")}")
        if depth == 0 and char != "a":
            types.append(signature[start:index + 1])
            start = index + 1
    return types


def ip_config(values, version):
    """Properties of IP4Config or IP6Config, or None without an address."""
    addresses, servers, gateway = [], [], ""
    for item in values.get("addresses", "").split(","):
        try:
            address = ipaddress.ip_interface(item)
        except ValueError:
            continue
        if address.version == version:
            addresses.append(address)
    if not addresses:
        return None
    for item in values.get("dns", "").split(","):
        try:
            server = ipaddress.ip_address(item.partition("%")[0])
        except ValueError:
            continue
        if server.version == version:
            servers.append(server)
    for item in values.get("gateways", "").split(","):
        try:
            candidate = ipaddress.ip_address(item.partition("%")[0])
        except ValueError:
            continue
        if candidate.version == version and not candidate.is_unspecified:
            gateway = gateway or str(candidate)
    data = [{"address": ("s", str(a.ip)), "prefix": ("u", a.network.prefixlen)} for a in addresses]
    routes = [{"dest": ("s", str(a.network.network_address)), "prefix": ("u", a.network.prefixlen)}
              for a in addresses]
    if gateway:
        routes.append({"dest": ("s", "0.0.0.0" if version == 4 else "::"), "prefix": ("u", 0),
                       "next-hop": ("s", gateway)})
    properties = {
        "AddressData": ("aa{sv}", data), "Gateway": ("s", gateway), "RouteData": ("aa{sv}", routes),
        "Domains": ("as", []), "Searches": ("as", []), "DnsOptions": ("as", []), "DnsPriority": ("i", 100),
    }
    # Addresses in network byte order, the form older clients read.
    if version == 4:
        order = lambda address: int.from_bytes(address.packed, "little")
        via = order(ipaddress.ip_address(gateway)) if gateway else 0
        properties.update({
            "Addresses": ("aau", [[order(a.ip), a.network.prefixlen, via] for a in addresses]),
            "Routes": ("aau", []), "Nameservers": ("au", [order(s) for s in servers]),
            "NameserverData": ("aa{sv}", [{"address": ("s", str(s))} for s in servers]),
            "WinsServers": ("au", []), "WinsServerData": ("as", []),
        })
    else:
        via = list(ipaddress.ip_address(gateway).packed) if gateway else [0] * 16
        properties.update({
            "Addresses": ("a(ayuay)", [(list(a.ip.packed), a.network.prefixlen, via) for a in addresses]),
            "Routes": ("a(ayuayu)", []), "Nameservers": ("aay", [list(s.packed) for s in servers]),
        })
    return properties


def client_version():
    """The installed client's version. It warns about any other on every use."""
    try:
        text = subprocess.run(["nmcli", "--version"], capture_output=True, text=True, timeout=5).stdout
    except (OSError, subprocess.SubprocessError):
        text = ""
    found = re.search(r"(\d+)\.(\d+)\.(\d+)", text)
    return tuple(map(int, found.groups())) if found else (1, 50, 0)


def objects(values, version=(1, 50, 0)):
    """Every exported object: {path: {interface: {property: (type, value)}}}."""
    transport = values.get("transport")
    online = transport in TRANSPORTS
    # Offline, a laptop shows its Wi-Fi card without a connection.
    number, device_type, kind, name, interface = TRANSPORTS[transport if online else "wifi"]
    interface = values.get("interface") or interface
    device, active = f"{NM}/Devices/{number}", f"{NM}/ActiveConnection/{number}"
    connection, point = f"{SETTINGS}/{number}", f"{NM}/AccessPoint/1"
    ssid = values.get("ssid") or name
    metered = 1 if values.get("metered") == "1" else 2
    reach = connectivity(values)
    wifi = online and transport == "wifi"
    configs = {4: NONE, 6: NONE}
    result = {}
    for family in configs:
        properties = ip_config(values, family) if online else None
        if properties:
            configs[family] = f"{NM}/IP{family}Config/1"
            result[configs[family]] = {f"{PREFIX}IP{family}Config": properties}

    speed = integer(values, "speed")
    hardware = {"HwAddress": ("s", HIDDEN_MAC), "PermHwAddress": ("s", HIDDEN_MAC)}
    result[device] = {
        DEVICE: {
            "Udi": ("s", f"/sys/class/net/{interface}"), "Path": ("s", ""), "Interface": ("s", interface),
            "IpInterface": ("s", interface if online else ""), "Driver": ("s", "android"),
            "DriverVersion": ("s", ""), "FirmwareVersion": ("s", ""), "Capabilities": ("u", 1),
            "State": ("u", DEVICE_ACTIVATED if online else DEVICE_DISCONNECTED),
            "StateReason": ("(uu)", (DEVICE_ACTIVATED if online else DEVICE_DISCONNECTED, 0)),
            "ActiveConnection": ("o", active if online else NONE),
            "Ip4Config": ("o", configs[4]), "Dhcp4Config": ("o", NONE),
            "Ip6Config": ("o", configs[6]), "Dhcp6Config": ("o", NONE),
            "Managed": ("b", True), "Autoconnect": ("b", True), "FirmwareMissing": ("b", False),
            "NmPluginMissing": ("b", False), "DeviceType": ("u", device_type),
            "AvailableConnections": ("ao", [connection] if online else []), "PhysicalPortId": ("s", ""),
            "Mtu": ("u", integer(values, "mtu", 1500, 1)), "Metered": ("u", metered if online else 0),
            "LldpNeighbors": ("aa{sv}", []), "Real": ("b", True),
            "Ip4Connectivity": ("u", reach if configs[4] != NONE else CONNECTIVITY_NONE),
            "Ip6Connectivity": ("u", reach if configs[6] != NONE else CONNECTIVITY_NONE),
            "InterfaceFlags": ("u", 0x10003 if online else 1), "HwAddress": ("s", HIDDEN_MAC),
            "Ports": ("ao", []),
        },
    }
    if device_type == 2:
        result[device][DEVICE + ".Wireless"] = {
            **hardware, "Mode": ("u", 2), "Bitrate": ("u", speed * 1000),
            "AccessPoints": ("ao", [point] if wifi else []), "ActiveAccessPoint": ("o", point if wifi else NONE),
            # Ciphers, WPA, RSN, 2.4 and 5 GHz.
            "WirelessCapabilities": ("u", 0x73F), "LastScan": ("x", 1),
        }
    elif device_type == 1:
        result[device][DEVICE + ".Wired"] = {
            **hardware, "Speed": ("u", speed), "S390Subchannels": ("as", []), "Carrier": ("b", True),
        }
    elif device_type == 8:
        result[device][DEVICE + ".Modem"] = {
            "ModemCapabilities": ("u", 8), "CurrentCapabilities": ("u", 8), "DeviceId": ("s", ""),
            "OperatorCode": ("s", ""), "Apn": ("s", ""),
        }
    else:
        result[device][DEVICE + ".Generic"] = {
            "HwAddress": ("s", HIDDEN_MAC), "TypeDescription": ("s", "android"),
        }
    if wifi:
        security = integer(values, "security", -1)
        rsn = SECURITY.get(security, RSN_PSK)
        result[point] = {PREFIX + "AccessPoint": {
            "Flags": ("u", 0 if security == 0 else AP_PRIVACY), "WpaFlags": ("u", 0), "RsnFlags": ("u", rsn),
            "Ssid": ("ay", list(ssid.encode()[:32])), "Frequency": ("u", integer(values, "frequency")),
            "HwAddress": ("s", HIDDEN_MAC), "Mode": ("u", 2), "MaxBitrate": ("u", speed * 1000),
            "Bandwidth": ("u", 0), "Strength": ("y", strength(values)), "LastSeen": ("i", 1),
        }}
    label = ssid if wifi else name
    identity = str(uuid.uuid5(uuid.NAMESPACE_DNS, f"portal-{number}-{label}"))
    if online:
        result[connection] = {CONNECTION: {
            "Unsaved": ("b", False), "Flags": ("u", 0), "Filename": ("s", ""), "VersionId": ("t", 1),
        }}
        result[active] = {ACTIVE: {
            "Connection": ("o", connection), "SpecificObject": ("o", point if wifi else NONE),
            "Id": ("s", label), "Uuid": ("s", identity), "Type": ("s", kind), "Devices": ("ao", [device]),
            "State": ("u", 2), "StateFlags": ("u", 0xC), "Default": ("b", configs[4] != NONE),
            "Ip4Config": ("o", configs[4]), "Dhcp4Config": ("o", NONE), "Default6": ("b", configs[6] != NONE),
            "Ip6Config": ("o", configs[6]), "Dhcp6Config": ("o", NONE), "Vpn": ("b", False),
            "Controller": ("o", NONE), "Master": ("o", NONE),
        }}
    result[SETTINGS] = {PREFIX + "Settings": {
        "Connections": ("ao", [connection] if online else []), "Hostname": ("s", ""),
        "CanModify": ("b", False), "VersionId": ("t", 1),
    }}
    result[AGENTS] = {PREFIX + "AgentManager": {}}
    result[NM] = {BUS_NAME: {
        "Devices": ("ao", [device]), "AllDevices": ("ao", [device]), "Checkpoints": ("ao", []),
        "NetworkingEnabled": ("b", True), "WirelessEnabled": ("b", True), "WirelessHardwareEnabled": ("b", True),
        "WwanEnabled": ("b", True), "WwanHardwareEnabled": ("b", True), "WimaxEnabled": ("b", False),
        "WimaxHardwareEnabled": ("b", False), "RadioFlags": ("u", 1),
        "ActiveConnections": ("ao", [active] if online else []), "PrimaryConnection": ("o", active if online else NONE),
        "PrimaryConnectionType": ("s", kind if online else ""), "Metered": ("u", metered if online else 0),
        "ActivatingConnection": ("o", NONE), "Startup": ("b", False), "Version": ("s", "%d.%d.%d" % version),
        "VersionInfo": ("au", [version[0] << 16 | version[1] << 8 | version[2]]), "Capabilities": ("au", []),
        "State": ("u", MANAGER_CONNECTED if online else MANAGER_DISCONNECTED), "Connectivity": ("u", reach),
        "ConnectivityCheckAvailable": ("b", False), "ConnectivityCheckEnabled": ("b", False),
        "ConnectivityCheckUri": ("s", ""), "GlobalDnsConfiguration": ("a{sv}", {}),
    }}
    result[ROOT] = {"org.freedesktop.DBus.ObjectManager": {}}
    return result


def connection_settings(table, path):
    """GetSettings for the one connection: what clients need to name it."""
    active = next((o[ACTIVE] for o in table.values() if ACTIVE in o and o[ACTIVE]["Connection"][1] == path), None)
    if active is None:
        return {}
    kind = active["Type"][1]
    settings = {
        "connection": {"id": active["Id"], "uuid": active["Uuid"], "type": ("s", kind),
                       "permissions": ("as", [])},
        "ipv4": {"method": ("s", "auto")}, "ipv6": {"method": ("s", "auto")}, kind: {},
    }
    point = table.get(active["SpecificObject"][1], {}).get(PREFIX + "AccessPoint")
    if point:
        settings[kind] = {"ssid": point["Ssid"], "mode": ("s", "infrastructure")}
        if point["RsnFlags"][1]:
            sae = point["RsnFlags"][1] & 0x400
            settings[kind + "-security"] = {"key-mgmt": ("s", "sae" if sae else "wpa-psk")}
    return settings


def introspection(interface, properties):
    escape = lambda text: text.replace("&", "&amp;")
    parts = [f'<node><interface name="{interface}">']
    for method, (inputs, outputs) in METHODS.get(interface, {}).items():
        arguments = [f'<arg type="{t}" direction="in"/>' for t in split_type(inputs)]
        arguments += [f'<arg type="{t}" direction="out"/>' for t in split_type(outputs)]
        parts.append(f'<method name="{method}">{"".join(arguments)}</method>')
    for signal, signature in SIGNALS.get(interface, {}).items():
        arguments = "".join(f'<arg type="{t}"/>' for t in split_type(signature))
        parts.append(f'<signal name="{signal}">{arguments}</signal>')
    parts += [f'<property name="{name}" type="{escape(kind)}" access="read"/>'
              for name, (kind, _) in properties.items()]
    return "".join(parts) + "</interface></node>"


class Refused(Exception):
    pass


class Service:
    def __init__(self, bus, Gio, GLib):
        self.bus, self.Gio, self.GLib = bus, Gio, GLib
        self.registrations = {}
        self.table = {}
        self.version = client_version()

    def wrap(self, value):
        """Turn the (type, value) pairs inside a{sv} into variants."""
        if isinstance(value, dict):
            return {key: self.GLib.Variant(v[0], self.wrap(v[1])) if isinstance(v, tuple) else self.wrap(v)
                    for key, v in value.items()}
        if isinstance(value, list):
            return [self.wrap(item) for item in value]
        return value

    def variant(self, pair):
        return self.GLib.Variant(pair[0], self.wrap(pair[1]))

    def interfaces(self, path):
        return {interface: {name: self.variant(pair) for name, pair in properties.items()}
                for interface, properties in self.table[path].items()}

    def answer(self, path, interface, method, arguments):
        """A method's result values, or Refused for anything Android decides."""
        table = self.table
        manager = table[NM][BUS_NAME]
        if method == "GetManagedObjects":
            return ({p: self.interfaces(p) for p in table if p.startswith(NM)},)
        if method in ("GetDevices", "GetAllDevices"):
            return (manager["Devices"][1],)
        if method == "GetDeviceByIpIface":
            for candidate in manager["Devices"][1]:
                if table[candidate][DEVICE]["Interface"][1] == arguments[0]:
                    return (candidate,)
            raise Refused("No device has that interface.")
        if method == "GetPermissions":
            return ({f"{BUS_NAME}.{name}": "no" for name in PERMISSIONS},)
        if method == "GetLogging":
            return ("INFO", "")
        if method == "CheckConnectivity":
            return (manager["Connectivity"][1],)
        if method == "state":
            return (manager["State"][1],)
        if method in ("GetAccessPoints", "GetAllAccessPoints"):
            return (table[path][interface]["AccessPoints"][1],)
        if method == "ListConnections":
            return (table[SETTINGS][PREFIX + "Settings"]["Connections"][1],)
        if method == "GetConnectionByUuid":
            for candidate in table.values():
                if ACTIVE in candidate and candidate[ACTIVE]["Uuid"][1] == arguments[0]:
                    return (candidate[ACTIVE]["Connection"][1],)
            raise Refused("No connection has that UUID.")
        if method == "GetSettings":
            return (self.wrap(connection_settings(table, path)),)
        if method == "GetAppliedConnection":
            applied = table[path][DEVICE]["ActiveConnection"][1]
            if applied == NONE:
                raise Refused("The device is not connected.")
            return (self.wrap(connection_settings(table, table[applied][ACTIVE]["Connection"][1])), 1)
        if method == "GetSecrets":
            return ({},)
        if method == "ReloadConnections":
            return (True,)
        if method in ("RequestScan", "Register", "RegisterWithCapabilities", "Unregister", "Reload", "SetLogging"):
            return ()
        raise Refused("Android manages this network. Change it in Android's settings.")

    def method_call(self, connection, sender, path, interface, method, arguments, invocation):
        try:
            result = self.answer(path, interface, method, arguments.unpack())
        except Refused as error:
            invocation.return_dbus_error(BUS_NAME + ".PermissionDenied", str(error))
            return
        signature = METHODS[interface][method][1]
        invocation.return_value(self.GLib.Variant(f"({signature})", result) if signature else None)

    def get_property(self, connection, sender, path, interface, name):
        return self.variant(self.table[path][interface][name])

    def register(self, path):
        self.registrations[path] = [
            self.bus.register_object(
                path, self.Gio.DBusNodeInfo.new_for_xml(introspection(interface, properties)).interfaces[0],
                self.method_call, self.get_property, None)
            for interface, properties in self.table[path].items()]

    def emit(self, path, interface, signal, signature, values):
        self.bus.emit_signal(None, path, interface, signal, self.GLib.Variant(f"({signature})", values))

    def read(self):
        try:
            with open(READING, encoding="utf-8") as reading:
                return parse(reading.read(8192))
        except (OSError, UnicodeDecodeError):
            return None

    def reload(self):
        values = self.read()
        if values is None:
            return
        old, self.table = self.table, objects(values, self.version)
        if old == self.table:
            return
        manager = "org.freedesktop.DBus.ObjectManager"
        for path in old.keys() - self.table.keys():
            for registration in self.registrations.pop(path, []):
                self.bus.unregister_object(registration)
        added = self.table.keys() - old.keys()
        for path in added:
            self.register(path)
        if not old:
            return
        # Announce new objects before the properties that point at them.
        for path in added:
            self.emit(ROOT, manager, "InterfacesAdded", "oa{sa{sv}}", (path, self.interfaces(path)))
            if DEVICE in self.table[path]:
                self.emit(NM, BUS_NAME, "DeviceAdded", "o", (path,))
            if CONNECTION in self.table[path]:
                self.emit(SETTINGS, PREFIX + "Settings", "NewConnection", "o", (path,))
        for path in self.table.keys() & old.keys():
            for interface, properties in self.table[path].items():
                before = old[path].get(interface, {})
                changed = {name: self.variant(pair) for name, pair in properties.items() if before.get(name) != pair}
                if not changed:
                    continue
                self.emit(path, "org.freedesktop.DBus.Properties", "PropertiesChanged", "sa{sv}as",
                          (interface, changed, []))
                if "State" in changed and interface == BUS_NAME:
                    self.emit(path, interface, "StateChanged", "u", (properties["State"][1],))
                if "State" in changed and interface == DEVICE:
                    self.emit(path, interface, "StateChanged", "uuu",
                              (properties["State"][1], before["State"][1], 0))
        for path in old.keys() - self.table.keys():
            if DEVICE in old[path]:
                self.emit(NM, BUS_NAME, "DeviceRemoved", "o", (path,))
            if CONNECTION in old[path]:
                self.emit(SETTINGS, PREFIX + "Settings", "ConnectionRemoved", "o", (path,))
            self.emit(ROOT, manager, "InterfacesRemoved", "oas", (path, list(old[path])))


def start(bus, Gio, GLib):
    """Publish the network. Returns what must stay referenced, or None when
    Portal has not said what the network is or another service has the name."""
    service = Service(bus, Gio, GLib)
    if service.read() is None:
        return None
    service.reload()
    reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                          GLib.Variant("(su)", (BUS_NAME, 4)), None, Gio.DBusCallFlags.NONE, -1, None)
    if reply.unpack()[0] != 1:
        return None
    monitor = Gio.File.new_for_path(READING).monitor_file(Gio.FileMonitorFlags.WATCH_MOVES, None)
    monitor.connect("changed", lambda *_: service.reload())
    return service, monitor
