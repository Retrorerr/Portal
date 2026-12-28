"""Tells Android's keyboard when a terminal is in front.

Most terminals say so in their text field, but not all: Konsole's looks like
any other. Every terminal's .desktop file has the category TerminalEmulator,
and the desktop knows which window is active.
"""

import json
import socket
import threading
import time


OBJECT = "/app/polarbear/ActiveWindow"
INTERFACE = "app.polarbear.ActiveWindow"
SCRIPT = "portal-active-window"
CATEGORY = "TerminalEmulator"
HYPRLAND_CHECK = 5
KWIN_STARTS = 20

KWIN = """
const tell = w => callDBus(%(bus)s, %(object)s, %(interface)s, "Active",
    JSON.stringify(w ? [w.desktopFileName, w.resourceClass].map(name => String(name || "")) : []));
workspace.windowActivated.connect(tell);
tell(workspace.activeWindow);
"""


class ActiveWindow:
    def __init__(self, open_apps, match, kwin):
        """`match` is that of portal-open-apps, `kwin` the class of portal-app-windows."""
        self.bus, self.link, self.runtime = open_apps.bus, open_apps.link, open_apps.runtime
        self.Gio, self.GLib = open_apps.Gio, open_apps.GLib
        self.open_apps, self.match = open_apps, match
        self.known = {}  # a window's names -> whether it is a terminal
        self.told = False
        self.lock = threading.Lock()
        self.on_kwin = False
        self.kwin = kwin(self)
        node = self.Gio.DBusNodeInfo.new_for_xml(
            f'<node><interface name="{INTERFACE}"><method name="Active">'
            '<arg type="s" direction="in"/></method></interface></node>')
        self.bus.register_object(OBJECT, node.interfaces[0], self.called, None, None)
        # Also when KWin comes back after a crash.
        self.Gio.bus_watch_name_on_connection(
            self.bus, "org.kde.KWin", self.Gio.BusNameWatcherFlags.NONE, self.kwin_came, None)
        threading.Thread(target=self.follow_hyprland, daemon=True).start()

    def kwin_came(self, *_):
        self.on_kwin = True
        threading.Thread(target=self.ask_kwin, daemon=True).start()

    def ask_kwin(self):
        # It has its name before it takes scripts.
        for _ in range(KWIN_STARTS):
            if self.kwin.run(SCRIPT, KWIN, object=OBJECT, interface=INTERFACE):
                return
            time.sleep(1)

    def called(self, connection, sender, path, interface, method, args, invocation):
        invocation.return_value(None)
        self.active(json.loads(args.unpack()[0]))

    def follow_hyprland(self):
        while True:
            try:
                with open(f"{self.runtime}/portal-hyprland", encoding="utf-8") as file:
                    path = f"{self.runtime}/hypr/{file.read().strip()}/.socket2.sock"
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                    connection.connect(path)
                    for line in connection.makefile(encoding="utf-8", errors="replace"):
                        name, _, data = line.rstrip("\n").partition(">>")
                        if name == "activewindow":
                            self.active([data.partition(",")[0]])
            except OSError:
                pass  # Another desktop, or it is not up yet.
            if self.on_kwin:
                return
            time.sleep(HYPRLAND_CHECK)

    def active(self, names):
        """A window with these names is in front."""
        names = tuple(filter(None, names))
        with self.lock:
            if names not in self.known:
                self.known[names] = self.is_terminal(names)
            if self.known[names] != self.told:
                self.told = self.known[names]
                self.link.send({"type": "active-window", "terminal": self.told})

    def is_terminal(self, names):
        found = self.match([names], self.open_apps.installed()) if names else []
        if not found:
            return False
        try:
            app = self.open_apps.desktop_app_info().new(f"{found[0]['id']}.desktop")
        except TypeError:
            return False  # Removed since.
        return CATEGORY in (app.get_categories() or "").split(";")
