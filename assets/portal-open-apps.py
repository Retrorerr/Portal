"""Which apps have a window open, and opening them again.

Portal asks for the list as it leaves the screen. If Android then ends the
desktop, Portal's screen offers to open the same apps in the next one. A
desktop tells which app a window belongs to by the name of its .desktop file;
Hyprland and KWin each have their own way to list windows.
"""

import glob
import json
import os
import socket
import tempfile
import threading


OBJECT = "/app/polarbear/OpenApps"
INTERFACE = "app.polarbear.OpenApps"
SCRIPT = "portal-open-apps"
MAX_APPS = 20
# Android's own apps, from portal-android-apps.
ANDROID = "portal-android."

# KWin 5 has clientList, KWin 6 windowList.
KWIN = """
const list = workspace.windowList ? workspace.windowList() : workspace.clientList();
const names = list.filter(w => w.normalWindow && !w.skipTaskbar && !w.transient)
                  .map(w => [String(w.desktopFileName || ""), String(w.resourceClass || "")]);
callDBus("%s", "%s", "%s", "Report", JSON.stringify(names));
"""


def last_part(name):
    return name.rpartition(".")[2]


def match(windows, apps):
    """The apps behind the windows, each once, in the windows' order.

    `windows` are the names a desktop has for each one, best first. `apps` are
    (id, name, window class) of what is installed.
    """
    by_name = {}
    for key in (lambda app: app[0], lambda app: app[2], lambda app: last_part(app[0])):
        for app in apps:
            if key(app):
                by_name.setdefault(key(app).lower(), app)
    found = {}
    for names in windows:
        for name in filter(None, names):
            app = by_name.get(name.lower().removesuffix(".desktop"))
            if app is not None:
                found.setdefault(app[0], app[1])
                break
    return [{"id": app, "name": name} for app, name in list(found.items())[:MAX_APPS]]


def hyprland_windows(runtime):
    """None when Hyprland is not the desktop."""
    for path in sorted(glob.glob(f"{runtime}/hypr/*/.socket.sock"), key=os.path.getmtime, reverse=True):
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                connection.settimeout(3)
                connection.connect(path)
                connection.sendall(b"j/clients")
                data = b"".join(iter(lambda: connection.recv(65536), b""))
            return [(window.get("class"), window.get("initialClass")) for window in json.loads(data)]
        except (OSError, ValueError):
            continue
    return None


class OpenApps:
    def __init__(self, bus, link, runtime, Gio, GLib):
        self.bus, self.link, self.runtime, self.Gio, self.GLib = bus, link, runtime, Gio, GLib
        node = Gio.DBusNodeInfo.new_for_xml(
            f'<node><interface name="{INTERFACE}"><method name="Report">'
            '<arg type="s" direction="in"/></method></interface></node>')
        bus.register_object(OBJECT, node.interfaces[0], self.reported, None, None)

    def installed(self):
        kind = self.desktop_app_info()
        # Called on the class, because some GLib versions bind it as a plain function.
        return [(app.get_id().removesuffix(".desktop"), app.get_name(), kind.get_startup_wm_class(app))
                for app in self.Gio.AppInfo.get_all() if app.should_show() and isinstance(app, kind)
                and not app.get_id().startswith(ANDROID)]

    def desktop_app_info(self):
        # GLib 2.80 moved it.
        try:
            import gi
            gi.require_version("GioUnix", "2.0")
            from gi.repository import GioUnix
            return GioUnix.DesktopAppInfo
        except (ImportError, ValueError, AttributeError):
            return self.Gio.DesktopAppInfo

    def entry(self, app):
        try:
            return self.desktop_app_info().new(f"{app}.desktop")
        except TypeError:
            return None  # It is gone.

    def takes(self, app, address):
        """Whether the app says that it opens links like this one."""
        entry, scheme = self.entry(app), address.partition(":")[0].lower()
        return entry is not None and f"x-scheme-handler/{scheme}" in (entry.get_supported_types() or ())

    def browser_behind(self, app):
        """The default browser, if `app` is only the desktop's launcher for it, or None.

        A default browser is set for links and for pages alike, but such a
        launcher takes no pages. So the app for those tells which one it opens.
        """
        links, pages = (self.default_for(kind) for kind in ("x-scheme-handler/https", "text/html"))
        return pages if app == links != pages else None

    def default_for(self, kind):
        entry = self.Gio.AppInfo.get_default_for_type(kind, False)
        return entry.get_id().removesuffix(".desktop") if entry is not None and entry.get_id() else None

    def started_by_bus(self, app):
        entry = self.entry(app)
        return entry is not None and self.desktop_app_info().get_boolean(entry, "DBusActivatable")

    def report(self):
        """Tell Android what is open now."""
        windows = hyprland_windows(self.runtime)
        if windows is None:
            self.ask_kwin()
        else:
            self.send(windows)

    def send(self, windows):
        self.link.send({"type": "apps", "apps": match(windows, self.installed())})

    def ask_kwin(self):
        def call(path, interface, method, args):
            return self.bus.call_sync("org.kde.KWin", path, interface, method, args, None,
                                      self.Gio.DBusCallFlags.NO_AUTO_START, 3000, None).unpack()

        text = self.GLib.Variant
        with tempfile.NamedTemporaryFile("w", suffix=".js", dir=self.runtime) as script:
            script.write(KWIN % (self.bus.get_unique_name(), OBJECT, INTERFACE))
            script.flush()
            try:
                call("/Scripting", "org.kde.kwin.Scripting", "unloadScript", text("(s)", (SCRIPT,)))
                number, = call("/Scripting", "org.kde.kwin.Scripting", "loadScript",
                               text("(ss)", (script.name, SCRIPT)))
                call(f"/Scripting/Script{number}", "org.kde.kwin.Script", "run", None)
            except self.GLib.Error:
                pass  # Another desktop, or KWin is gone.

    def reported(self, connection, sender, path, interface, method, args, invocation):
        invocation.return_value(None)
        windows = json.loads(args.unpack()[0])
        threading.Thread(target=self.send, args=(windows,), daemon=True).start()

    def open(self, wanted, environment, addresses=()):
        """Open the named apps, with `addresses`, in the desktop that `environment` is for."""
        for app in wanted[:MAX_APPS]:
            self.launch(app, list(addresses), environment)

    def launch(self, app, addresses, environment):
        """Open one app, with files or pages if there are `addresses`."""
        context = self.Gio.AppLaunchContext()
        for name in ("WAYLAND_DISPLAY", "DISPLAY"):
            if name in environment:
                context.setenv(name, environment[name])
        try:
            self.desktop_app_info().new(f"{app}.desktop").launch_uris(addresses, context)
        except (TypeError, self.GLib.Error) as error:
            print(f"portal-desktop-bridge: {app} did not open: {error}", flush=True)
