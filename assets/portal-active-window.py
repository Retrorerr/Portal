"""Tells Android's keyboard what the window in front is for.

Commands, program text and file names are no prose: nothing in them wants a
capital or a correction. Few text fields say so, and Konsole's looks like any
other. But every app's .desktop file has categories, and the desktop knows
which window is active.

A shell may draw all its panels on one surface as large as the screen. That one
does not end above the keyboard as a window does, so Android also hears when it
is in front and where the pointer was, and keeps the keyboard clear of it.

Such a shell reserves the space for its bar with an unseen strip, and the bar
stays where it is when the keyboard comes. The keyboard's bridge hears how high
that empty space is, to not keep windows above both.
"""

import json
import os
import socket
import threading
import time


OBJECT = "/app/polarbear/ActiveWindow"
INTERFACE = "app.polarbear.ActiveWindow"
SCRIPT = "portal-active-window"
# Development alone says little: chat apps have it too. An editor of program text adds one of these.
KINDS = (({"TerminalEmulator"}, "terminal"), ({"FileManager"}, "code"),
         ({"Development", "IDE"}, "code"), ({"Development", "TextEditor"}, "code"))
HYPRLAND_CHECK = 5
KWIN_STARTS = 20

KWIN = """
const pointer = screen => [(workspace.cursorPos.x - screen.x) / screen.width, (workspace.cursorPos.y - screen.y) / screen.height];
const covers = (w, screen) => w.specialWindow && !w.fullScreen && w.height >= screen.height && w.width >= screen.width;
// The height kept free at the bottom of the screen with nothing to see in it, or null while the
// keyboard's own strip keeps some: that one is at the very bottom only then.
const bare = screen => {
    const area = workspace.clientArea(KWin.MaximizeArea, workspace.activeScreen, workspace.currentDesktop);
    const top = area.y + area.height, bottom = screen.y + screen.height;
    if (top >= bottom)
        return 0;
    const inside = workspace.windowList().filter(w => {
        const at = w.frameGeometry, end = at.y + at.height;
        return at.x < screen.x + screen.width && at.x + at.width > screen.x && end > top + 1 && end <= bottom + 1;
    });
    if (inside.some(w => w.frameGeometry.height <= 1 && String(w.resourceClass).startsWith("python")))
        return null;
    const panel = w => (w.dock || w.specialWindow) && w.frameGeometry.height > 2 && w.frameGeometry.height < screen.height / 2;
    return inside.some(panel) ? 0 : Math.round(bottom - top);
};
const tell = w => callDBus(%(bus)s, %(object)s, %(interface)s, "Active", JSON.stringify({
    names: w ? [w.desktopFileName, w.resourceClass].map(name => String(name || "")) : [],
    panel: w && covers(w, w.output.geometry) ? pointer(w.output.geometry) : null,
    bare: bare(workspace.activeScreen.geometry)}));
workspace.windowActivated.connect(tell);
tell(workspace.activeWindow);
"""


class ActiveWindow:
    def __init__(self, open_apps, match, kwin):
        """`match` is that of portal-open-apps, `kwin` the class of portal-app-windows."""
        self.bus, self.link, self.runtime = open_apps.bus, open_apps.link, open_apps.runtime
        self.Gio, self.GLib = open_apps.Gio, open_apps.GLib
        self.open_apps, self.match = open_apps, match
        self.known = {}  # a window's names -> its kind
        self.told = ""
        self.panel = None
        self.bare = None
        self.lock = threading.Lock()
        self.on_kwin = False
        self.kwin = kwin(self)
        self.keep_bare(0)  # Not what the desktop before this one kept.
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
        window = json.loads(args.unpack()[0])
        self.active(window["names"])
        self.in_front(window["panel"])
        self.keep_bare(window["bare"])

    def follow_hyprland(self):
        while True:
            try:
                with open(f"{self.runtime}/portal-hyprland", encoding="utf-8") as file:
                    path = f"{self.runtime}/hypr/{file.read().strip()}/.socket2.sock"
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                    connection.connect(path)
                    # It only tells of changes, and a window may be in front already.
                    self.ask_hyprland(path.replace(".socket2.", ".socket."))
                    for line in connection.makefile(encoding="utf-8", errors="replace"):
                        name, _, data = line.rstrip("\n").partition(">>")
                        if name == "activewindow":
                            self.active([data.partition(",")[0]])
            except OSError:
                pass  # Another desktop, or it is not up yet.
            if self.on_kwin:
                return
            time.sleep(HYPRLAND_CHECK)

    def ask_hyprland(self, path):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.connect(path)
            connection.sendall(b"j/activewindow")
            answer = connection.makefile(encoding="utf-8", errors="replace").read()
        try:
            self.active([str(json.loads(answer).get("class") or "")])
        except (ValueError, AttributeError):
            pass  # None is.

    def active(self, names):
        """A window with these names is in front."""
        names = tuple(filter(None, names))
        with self.lock:
            if names not in self.known:
                self.known[names] = self.kind(names)
            if self.known[names] != self.told:
                self.told = self.known[names]
                self.link.send({"type": "active-window", "kind": self.told})

    def in_front(self, panel):
        """A shell's surface over the whole screen, by where the pointer was on it, or None."""
        if panel != self.panel:
            self.panel = panel
            self.link.send({"type": "shell-panel", "at": panel})

    def keep_bare(self, height):
        """For portal-ime-bridge, which may start later than this."""
        if height is None or height == self.bare:
            return
        self.bare = height
        path = f"{self.runtime}/portal-bare-bottom"
        with open(f"{path}.new", "w", encoding="utf-8") as file:
            file.write(str(height))
        os.replace(f"{path}.new", path)

    def kind(self, names):
        found = self.match([names], self.open_apps.installed()) if names else []
        if not found:
            return ""
        try:
            app = self.open_apps.desktop_app_info().new(f"{found[0]['id']}.desktop")
        except TypeError:
            return ""  # Removed since.
        categories = set((app.get_categories() or "").split(";"))
        return next((kind for needed, kind in KINDS if needed <= categories), "")
