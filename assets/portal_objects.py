"""D-Bus objects described by a table, for Portal's stand-in system services.

A service builds {path: {interface: {property: (type, value)}}} from whatever
Android last reported. `Objects.replace` exports it, and announces only what
differs from the table before.
"""

MANAGER = "org.freedesktop.DBus.ObjectManager"
PROPERTIES = "org.freedesktop.DBus.Properties"
MANAGER_METHODS = {"GetManagedObjects": ("", "a{oa{sa{sv}}}")}
MANAGER_SIGNALS = {"InterfacesAdded": "oa{sa{sv}}", "InterfacesRemoved": "oas"}


def split_type(signature):
    """The complete types in a D-Bus signature, for one <arg> each."""
    types, start, depth = [], 0, 0
    for index, char in enumerate(signature):
        depth += (char in "({") - (char in ")}")
        if depth == 0 and char != "a":
            types.append(signature[start:index + 1])
            start = index + 1
    return types


def introspection(interface, properties, methods, signals):
    """`methods` as {name: (argument types, result types)}, `signals` as {name: types}."""
    escape = lambda text: text.replace("&", "&amp;")
    parts = [f'<node><interface name="{interface}">']
    for method, (inputs, outputs) in methods.items():
        arguments = [f'<arg type="{t}" direction="in"/>' for t in split_type(inputs)]
        arguments += [f'<arg type="{t}" direction="out"/>' for t in split_type(outputs)]
        parts.append(f'<method name="{method}">{"".join(arguments)}</method>')
    for signal, signature in signals.items():
        arguments = "".join(f'<arg type="{t}"/>' for t in split_type(signature))
        parts.append(f'<signal name="{signal}">{arguments}</signal>')
    parts += [f'<property name="{name}" type="{escape(kind)}" access="read"/>'
              for name, (kind, _) in properties.items()]
    return "".join(parts) + "</interface></node>"


class Refused(Exception):
    """A call the service turns down; the message is for the user."""


class Objects:
    """The exported table. A service subclasses it with its METHODS and
    SIGNALS by interface, `answer`, and the signals of its own."""

    METHODS = {}
    SIGNALS = {}
    # The object with the ObjectManager interface, and what it manages.
    ROOT = "/"
    MANAGED = "/"
    REFUSED = "org.freedesktop.DBus.Error.Failed"

    def __init__(self, bus, Gio, GLib):
        self.bus, self.Gio, self.GLib = bus, Gio, GLib
        self.registrations = {}
        self.table = {}

    def answer(self, path, interface, method, arguments):
        """A method's result values, or raise Refused."""
        raise Refused(f"{method} is not available in Portal.")

    def added(self, path):
        """An object exists now, and every property that names it is still to come."""

    def changed(self, path, interface, names, before):
        """Properties `names` of an object differ from `before`."""

    def removed(self, path, interfaces):
        """An object is about to go."""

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

    def managed(self):
        return {path: self.interfaces(path) for path in self.table if path.startswith(self.MANAGED)}

    def method_call(self, connection, sender, path, interface, method, arguments, invocation):
        if interface == MANAGER:
            result, signature = (self.managed(),), MANAGER_METHODS[method][1]
        else:
            try:
                result = self.answer(path, interface, method, arguments.unpack())
            except Refused as error:
                invocation.return_dbus_error(self.REFUSED, str(error))
                return
            signature = self.METHODS[interface][method][1]
        invocation.return_value(self.GLib.Variant(f"({signature})", result) if signature else None)

    def get_property(self, connection, sender, path, interface, name):
        return self.variant(self.table[path][interface][name])

    def register(self, path):
        self.registrations[path] = [
            self.bus.register_object(path, self.describe(interface, properties), self.method_call,
                                     self.get_property, None)
            for interface, properties in self.table[path].items()]

    def describe(self, interface, properties):
        methods, signals = ((MANAGER_METHODS, MANAGER_SIGNALS) if interface == MANAGER else
                            (self.METHODS.get(interface, {}), self.SIGNALS.get(interface, {})))
        return self.Gio.DBusNodeInfo.new_for_xml(
            introspection(interface, properties, methods, signals)).interfaces[0]

    def emit(self, path, interface, signal, signature, values):
        self.bus.emit_signal(None, path, interface, signal, self.GLib.Variant(f"({signature})", values))

    def replace(self, table):
        """Export `table` in place of the current one."""
        old, self.table = self.table, table
        gone = old.keys() - table.keys()
        for path in gone:
            for registration in self.registrations.pop(path, []):
                self.bus.unregister_object(registration)
        new = table.keys() - old.keys()
        for path in new:
            self.register(path)
        if not old:
            return
        # Announce new objects before the properties that point at them.
        for path in new:
            self.emit(self.ROOT, MANAGER, "InterfacesAdded", MANAGER_SIGNALS["InterfacesAdded"],
                      (path, self.interfaces(path)))
            self.added(path)
        for path in table.keys() & old.keys():
            for interface, properties in table[path].items():
                before = old[path].get(interface, {})
                changed = {name: self.variant(pair) for name, pair in properties.items() if before.get(name) != pair}
                if changed:
                    self.emit(path, PROPERTIES, "PropertiesChanged", "sa{sv}as", (interface, changed, []))
                    self.changed(path, interface, changed.keys(), before)
        for path in gone:
            self.removed(path, old[path])
            self.emit(self.ROOT, MANAGER, "InterfacesRemoved", MANAGER_SIGNALS["InterfacesRemoved"],
                      (path, list(old[path])))

    def own(self, name):
        """Take the service's name. False when the real service has it."""
        reply = self.bus.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
            self.GLib.Variant("(su)", (name, 4)), None, self.Gio.DBusCallFlags.NONE, -1, None)
        return reply.unpack()[0] == 1

    def follow(self, path, changed):
        """Call `changed` whenever the file is replaced. Keep the result."""
        monitor = self.Gio.File.new_for_path(path).monitor_file(self.Gio.FileMonitorFlags.WATCH_MOVES, None)
        monitor.connect("changed", lambda *_: changed())
        return monitor
