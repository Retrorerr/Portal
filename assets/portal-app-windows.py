"""Shows one app as if it were the whole computer, for its icon on Android's
home screen.

Android asks for an app by the id of its .desktop file. Its window is opened,
or found if it is open already, and covers the screen, panels included. It is
told that it is maximized rather than fullscreen, because a browser hides its
tabs in fullscreen. The app stays the ordinary one of this desktop, and its
windows go back to where they were once Android shows the desktop again.

Android gets, about the app it asked for:
    shown      it covers the screen
    empty      it has no window right now
    minimized  its own minimize button was pressed
    closed     its last window closed
    failed     it did not open a window
    asks       it was told to close and stayed, as one with unsaved work does
and `front` with another app's id when that one came forward instead, as a
browser does for a link. With `instead`, the app that was asked for only passed
on to that one what it was to open, and has no window of its own.

A message can get lost on the way or come at a bad moment. While Android still
covers the desktop it therefore asks how things stand, and gets `now` with the
app asked for last and the `last` thing that was told about it.
"""

import json
import os
import socket
import threading
import time


OBJECT = "/app/polarbear/AppWindows"
INTERFACE = "app.polarbear.AppWindows"
SCRIPT = "portal-app-window"
DESKTOP_SCRIPT = "portal-app-window-desktop"
CLOSE_SCRIPT = "portal-app-window-close"
# For a large app's first start on a busy phone.
PATIENCE = 90
# For one that has ended: a program it left the work to may still open a window.
ENDED_PATIENCE = 20
# An app may close one window just before it opens the next, and an updater or
# a sign-in window that comes first takes longer to hand over.
BETWEEN_WINDOWS = 1.5
STARTING = 60
BETWEEN_FIRST_WINDOWS = 12
# A desktop that starts opens its Wayland socket before it takes requests.
DESKTOP_STARTS = 30
# By then an app that was told to close is gone, or asks something.
CLOSING = 4

# Stays loaded while its app is on screen. SAVED holds how the windows were
# before, by KWin's id for them.
KWIN = """
const APP = %(app)s, RUN = %(run)s, saved = %(saved)s;
const FOCUS_SETTLES = 200;
const own = new Map(), timers = new Set();
let shown = false;

function tell(event, more, answer) {
    const message = JSON.stringify(Object.assign({event: event, run: RUN}, more));
    if (answer) callDBus(%(bus)s, %(object)s, %(interface)s, "Event", message, answer);
    else callDBus(%(bus)s, %(object)s, %(interface)s, "Event", message);
}
function later(delay, then) {
    const timer = new QTimer();
    timers.add(timer);
    timer.singleShot = true;
    timer.timeout.connect(() => {
        timers.delete(timer);
        then();
    });
    timer.start(delay);
}
const idOf = w => w.internalId.toString();
const isMain = w => w.normalWindow && !w.transient && !w.skipTaskbar;
const about = w => ({
    id: idOf(w), pid: w.pid,
    names: [w.desktopFileName, w.resourceClass, w.resourceName].map(name => String(name || "")),
});
const near = (a, b) => Math.abs(a.x - b.x) < 2 && Math.abs(a.y - b.y) < 2
    && Math.abs(a.width - b.width) < 2 && Math.abs(a.height - b.height) < 2;

function keep(w) {
    if (saved[idOf(w)]) return;
    const at = w.frameGeometry;
    saved[idOf(w)] = {
        x: at.x, y: at.y, width: at.width, height: at.height,
        maximize: Number(w.maximizeMode) || 0, noBorder: w.noBorder, keepAbove: w.keepAbove,
    };
    tell("saved", {id: idOf(w), state: saved[idOf(w)]});
}

function wanted(w) {
    const screen = w.output.geometry, at = w.frameGeometry;
    if (w.resizeable && w.maximizable) {
        return {x: screen.x, y: screen.y, width: screen.width, height: screen.height};
    }
    // One of a fixed size, as a calculator can be.
    return {
        x: screen.x + Math.round((screen.width - at.width) / 2),
        y: screen.y + Math.round((screen.height - at.height) / 2),
        width: at.width, height: at.height,
    };
}

// KWin moves a maximized window back into the space the panels leave whenever
// that changes. An app that keeps refusing the size is left alone.
function fit(w) {
    const state = own.get(idOf(w));
    if (!state || w.deleted || w.minimized) return;
    if (w.fullScreen || near(w.frameGeometry, wanted(w))) {
        state.tries = 0;
        if (!shown) {
            shown = true;
            tell("shown", {id: idOf(w)});
        }
        return;
    }
    if (++state.tries > 12) return;
    if (w.resizeable && w.maximizable && Number(w.maximizeMode) !== 3) w.setMaximize(true, true);
    w.frameGeometry = wanted(w);
    state.timer.start(state.tries < 4 ? 60 : 400);
}

function take(w) {
    if (own.has(idOf(w))) return;
    keep(w);
    const state = {tries: 0, timer: new QTimer(), window: w};
    state.timer.singleShot = true;
    state.timer.timeout.connect(() => fit(w));
    own.set(idOf(w), state);
    const again = () => state.timer.start(30);
    w.frameGeometryChanged.connect(again);
    w.fullScreenChanged.connect(again);
    w.maximizedChanged.connect(again);
    w.minimizedChanged.connect(() => {
        if (!w.minimized) return;
        w.minimized = false;
        tell("minimized", {});
    });
    w.minimized = false;
    w.noBorder = true;
    w.keepAbove = true;
    tell("count", {open: own.size});
    fit(w);
}

function forward(w) {
    if (!w.onAllDesktops && w.desktops.length && w.desktops.indexOf(workspace.currentDesktop) < 0) {
        workspace.currentDesktop = w.desktops[0];
    }
    workspace.raiseWindow(w);
    workspace.activeWindow = w;
}

function sort(windows, then) {
    if (!windows.length) return then([]);
    tell("windows", {windows: windows.map(about)}, owners => {
        owners = JSON.parse(owners);
        then(windows.filter((w, i) => !w.deleted && owners[i] === APP),
             windows.filter((w, i) => !w.deleted && owners[i] !== APP));
    });
}

// A window of another app is a card of its own on Android, or stays with this
// one when nobody knows whose it is.
function meet(w, opened) {
    if (!isMain(w)) {
        if (w.splash) w.keepAbove = true;
        return;
    }
    if (own.has(idOf(w))) return;
    sort([w], (mine, others) => {
        if (mine.length) {
            take(w);
            forward(w);
        } else if (others.length && w.active) {
            later(FOCUS_SETTLES, () => {
                // The next window gets the focus when the app's last one closes.
                if (w.deleted || !w.active || !opened && !own.size) return;
                tell("front", about(w), adopt => {
                    if (adopt === "yes" && !w.deleted) {
                        take(w);
                        forward(w);
                    }
                });
            });
        }
    });
}

for (const w of workspace.windowList()) {
    if (saved[idOf(w)] && w.keepAbove && !saved[idOf(w)].keepAbove) w.keepAbove = false;
}
sort(workspace.stackingOrder.filter(isMain), mine => {
    mine.forEach(take);
    if (mine.length) forward(mine[mine.length - 1]);
    tell("ready", {open: mine.length});
    workspace.windowAdded.connect(w => meet(w, true));
    workspace.windowActivated.connect(w => { if (w) meet(w, false); });
    workspace.windowRemoved.connect(w => {
        if (!own.delete(idOf(w))) return;
        if (!own.size) shown = false;
        tell("count", {open: own.size});
    });
    workspace.virtualScreenGeometryChanged.connect(() => own.forEach(state => {
        state.tries = 0;
        state.timer.start(30);
    }));
});
"""

KWIN_DESKTOP = """
const saved = %(saved)s;
for (const w of workspace.windowList()) {
    const was = saved[w.internalId.toString()];
    if (!was) continue;
    w.keepAbove = was.keepAbove;
    w.noBorder = was.noBorder;
    if (w.fullScreen) continue;
    w.setMaximize((was.maximize & 1) !== 0, (was.maximize & 2) !== 0);
    const area = workspace.clientArea(KWin.MaximizeArea, w);
    if (was.maximize === 3) {
        w.frameGeometry = {x: area.x, y: area.y, width: area.width, height: area.height};
        continue;
    }
    // The screen may have been turned since.
    const width = Math.min(was.width, area.width), height = Math.min(was.height, area.height);
    w.frameGeometry = {
        x: Math.max(area.x, Math.min(was.x, area.x + area.width - width)),
        y: Math.max(area.y, Math.min(was.y, area.y + area.height - height)),
        width: width, height: height,
    };
}
callDBus(%(bus)s, %(object)s, %(interface)s, "Event", JSON.stringify({event: "done", script: %(name)s}));
"""

KWIN_CLOSE = """
const ids = %(ids)s;
const open = () => workspace.windowList().filter(w => ids.indexOf(w.internalId.toString()) >= 0);
open().forEach(w => w.closeWindow());
const timer = new QTimer();
timer.singleShot = true;
timer.timeout.connect(() => {
    if (open().length) callDBus(%(bus)s, %(object)s, %(interface)s, "Event", JSON.stringify({event: "asks", app: %(app)s}));
    callDBus(%(bus)s, %(object)s, %(interface)s, "Event", JSON.stringify({event: "done", script: %(name)s}));
});
timer.start(%(patience)s);
"""


def last_part(name):
    return name.rpartition(".")[2]


def plain(name):
    return str(name or "").lower().removesuffix(".desktop")


def launched_by(pid):
    """The .desktop id GLib started a process, or one of its parents, from."""
    try:
        with open(f"/proc/{int(pid)}/environ", "rb") as file:
            entries = file.read().split(b"\0")
    except (OSError, ValueError, TypeError):
        return ""
    for entry in entries:
        if entry.startswith(b"GIO_LAUNCHED_DESKTOP_FILE="):
            return os.path.basename(entry.partition(b"=")[2].decode(errors="replace")).removesuffix(".desktop")
    return ""


def processes(app):
    return {pid for pid in os.listdir("/proc") if pid.isdigit() and launched_by(pid) == app}


def running(app):
    return bool(processes(app))


def parent(pid):
    try:
        with open(f"/proc/{pid}/stat", encoding="utf-8", errors="replace") as file:
            return file.read().rpartition(")")[2].split()[1]
    except (OSError, IndexError):
        return ""


def came_later(now, before):
    """Those of `now` that neither were there `before` nor were started by one that was."""
    later = set()
    for pid in now:
        while pid in now and pid not in before:
            above = parent(pid)
            if above not in now:
                later.add(pid)
            pid = above
    return later


def owner(names, pid, app, apps, match, waiting, launched=launched_by, launcher=False):
    """The id of the app a window belongs to, or "".

    `names` are what the desktop calls it, best first. `app` is the one on
    screen, and `waiting` tells that it has not opened its first window yet.
    `apps` and `match` are those of portal-open-apps. A `launcher` only starts
    the default browser, so the windows are the browser's.
    """
    ours = next((entry for entry in apps if entry[0] == app), (app, "", None))
    known = {plain(ours[0]), plain(ours[2]), plain(last_part(ours[0]))} - {""}
    if known & {plain(name) for name in names}:
        return app
    started = launched(pid)
    if waiting and started == app and not launcher:
        return app  # A terminal opened for a command-line program, say.
    found = match([names], apps)
    if found:
        return found[0]["id"]
    if any(entry[0] == started for entry in apps):
        return started
    return app if waiting else ""


class KWin:
    def __init__(self, windows):
        self.windows = windows
        self.saved = {}
        self.ids = {}  # window -> app
        self.closed = 0

    def call(self, method, *args):
        windows = self.windows
        return windows.bus.call_sync(
            "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", method,
            windows.GLib.Variant(f"({'s' * len(args)})", args), None, windows.Gio.DBusCallFlags.NO_AUTO_START, 5000,
            None).unpack()

    def run(self, name, text, *others, **values):
        """Replace the named script. False on another desktop."""
        bus = {"bus": self.windows.bus.get_unique_name(), "object": OBJECT, "interface": INTERFACE, "name": name}
        directory = f"{self.windows.runtime}/portal-app-windows"
        path = f"{directory}/{name}.js"
        try:
            os.makedirs(directory, exist_ok=True)
            # KWin reads it later.
            with open(f"{path}.new", "w", encoding="utf-8") as script:
                script.write(text % {key: json.dumps(value) for key, value in {**bus, **values}.items()})
            os.replace(f"{path}.new", path)
            for old in (name, *others):
                self.call("unloadScript", old)
            self.call("loadScript", path, name)
            # Not the script's own `run`: KWin gives a new script the number,
            # and so the address, of another one once any was unloaded.
            self.call("start")
        except (OSError, self.windows.GLib.Error) as error:
            print(f"portal-app-windows: KWin: {error}", flush=True)
            return False
        return True

    def done(self, name):
        """A script that did all it had to."""
        self.windows.bus.call("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "unloadScript",
                              self.windows.GLib.Variant("(s)", (name,)), None,
                              self.windows.Gio.DBusCallFlags.NO_AUTO_START, 5000, None, None)
        if name == DESKTOP_SCRIPT:
            self.windows.desktop_shows()

    def show(self, app, run):
        self.ids.clear()  # The script starts with all windows there are.
        return self.run(SCRIPT, KWIN, app=app, run=run, saved=self.saved)

    def desktop(self):
        if self.run(DESKTOP_SCRIPT, KWIN_DESKTOP, SCRIPT, saved=self.saved):
            self.saved = {}

    def close(self, app):
        # One each, so that closing the next app does not stop it.
        self.closed = (self.closed + 1) % 16
        self.run(f"{CLOSE_SCRIPT}-{self.closed}", KWIN_CLOSE, app=app, patience=CLOSING * 1000,
                 ids=[window for window, of in list(self.ids.items()) if of == app])


class Grown:
    """The apps that were alone on the screen once, by window class. Kept in a file."""

    def __init__(self, path):
        self.path = path
        try:
            with open(path, encoding="utf-8") as file:
                self.names = {str(name) for name in json.load(file)}
        except (OSError, ValueError, TypeError):
            self.names = set()

    def __contains__(self, name):
        return name in self.names

    def add(self, name):
        if name and name not in self.names:
            self.names.add(name)
            self.write()

    def write(self):
        try:
            os.makedirs(os.path.dirname(self.path), exist_ok=True)
            with open(f"{self.path}.new", "w", encoding="utf-8") as file:
                json.dump(sorted(self.names), file)
            os.replace(f"{self.path}.new", self.path)
        except OSError as error:
            print(f"portal-app-windows: {error}", flush=True)


def smaller(size, monitor):
    """Where to put a window that covers Hyprland's whole monitor, or None for one that does not."""
    scale = monitor.get("scale") or 1
    width, height = monitor["width"] / scale, monitor["height"] / scale
    if monitor.get("transform", 0) % 2:
        width, height = height, width
    if size[0] < width - 2 or size[1] < height - 2:
        return None
    left, top, right, bottom = monitor.get("reserved") or (0, 0, 0, 0)
    free_width, free_height = width - left - right, height - top - bottom
    wide, high = round(free_width * 0.8), round(free_height * 0.75)
    return (round(monitor.get("x", 0) + left + (free_width - wide) / 2),
            round(monitor.get("y", 0) + top + (free_height - high) / 2), wide, high)


class Hyprland:
    """Hyprland reports its windows on one socket and takes commands on another."""

    def __init__(self, windows, directory):
        self.windows, self.directory = windows, directory
        self.filled = set()
        self.ids = {}
        self.app = self.run = None
        self.lock = threading.RLock()
        self.grown = Grown(os.path.join(windows.GLib.get_user_state_dir(), "portal-app-windows.json"))
        threading.Thread(target=self.listen, daemon=True).start()

    def ask(self, request):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.settimeout(5)
            connection.connect(f"{self.directory}/.socket.sock")
            connection.sendall(request.encode())
            return b"".join(iter(lambda: connection.recv(65536), b"")).decode(errors="replace")

    def dispatch(self, *calls):
        answer = self.ask("eval " + " ".join(f"hl.dispatch(hl.dsp.{call})" for call in calls))
        if answer != "ok":
            print(f"portal-app-windows: Hyprland: {answer[:200]}", flush=True)

    def list(self):
        return [window for window in json.loads(self.ask("j/clients")) if window.get("mapped", True)]

    @staticmethod
    def names(window):
        return [window.get("class"), window.get("initialClass")]

    def sort(self, windows):
        for window in windows:
            self.ids[window["address"]] = self.windows.owner(self.names(window), window.get("pid"))
        return [window for window in windows if self.ids[window["address"]] == self.app]

    def count(self):
        self.windows.event({"event": "count", "run": self.run,
                            "open": sum(of == self.app for of in self.ids.values())})

    def show(self, app, run):
        with self.lock:
            self.app, self.run = app, run
            self.ids.clear()
            # 0 is the one used last.
            mine = self.sort(sorted(self.list(), key=lambda window: -window.get("focusHistoryID", 0)))
            if mine:
                self.take(mine[-1])
            self.windows.event({"event": "ready", "run": run, "open": len(mine)})
            if mine:
                self.windows.event({"event": "shown", "run": run})
        return True

    def take(self, window):
        address = window["address"]
        self.grown.add(window.get("initialClass"))
        self.filled.add(address)
        window = f'window = "address:{address}"'
        # 2 covers the bars. 1 tells the app that it is maximized.
        self.dispatch(f"focus({{ {window} }})", f"window.fullscreen_state({{ internal = 2, client = 1, {window} }})")

    def desktop(self):
        with self.lock:
            self.app = None
            open_now = {window["address"] for window in self.list()}
            calls = [f'window.fullscreen_state({{ internal = 0, client = 0, window = "address:{address}" }})'
                     for address in sorted(self.filled & open_now)]
            filled = sorted(self.filled & open_now)
            self.filled.clear()
            if calls:
                self.dispatch(*calls)
            for address in filled:
                self.make_fit(address)
        self.windows.desktop_shows()

    def make_fit(self, address):
        """Make a loose window smaller that covers the screen, bars included.

        An app, or a desktop that reopens windows where they were, remembers how
        large it was when it was alone. True when there was such a window.
        """
        window = next((window for window in self.list() if window["address"] == address), None)
        if window is None or not window.get("floating") or window.get("fullscreen"):
            return False
        monitor = next((monitor for monitor in json.loads(self.ask("j/monitors"))
                        if monitor["id"] == window.get("monitor")), None)
        place = monitor and smaller(window["size"], monitor)
        if not place:
            return False
        x, y, width, height = place
        of = f'relative = false, window = "address:{address}"'
        self.dispatch(f"window.resize({{ x = {width}, y = {height}, {of} }})",
                      f"window.move({{ x = {x}, y = {y}, {of} }})")
        return True

    def opened_among_others(self, address):
        """An app that was alone before opened a window in the whole desktop."""
        try:
            window = next((window for window in self.list() if window["address"] == address), None)
            name = window and window.get("initialClass")
            if name not in self.grown:
                return
            # The desktop's own rules may still make it float.
            for _ in range(8):
                with self.lock:
                    if self.app is not None or self.make_fit(address):
                        return
                time.sleep(0.1)
        except (OSError, ValueError, KeyError) as error:
            print(f"portal-app-windows: Hyprland: {error!r}", flush=True)

    def close(self, app):
        with self.lock:
            closing = [window["address"] for window in self.list() if self.ids.get(window["address"]) == app]
            if closing:
                self.dispatch(*(f'window.close({{ window = "address:{address}" }})' for address in closing))
        timer = threading.Timer(CLOSING, self.check_closed, (app, closing))
        timer.daemon = True
        timer.start()

    def check_closed(self, app, closing):
        try:
            if any(window["address"] in closing for window in self.list()):
                self.windows.event({"event": "asks", "app": app})
        except (OSError, ValueError):
            pass  # Hyprland ended.

    def listen(self):
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
                connection.connect(f"{self.directory}/.socket2.sock")
                for line in connection.makefile(encoding="utf-8", errors="replace"):
                    name, _, data = line.rstrip("\n").partition(">>")
                    if name in ("openwindow", "activewindowv2", "closewindow"):
                        try:
                            self.changed(name, "0x" + data.partition(",")[0])
                        except (OSError, ValueError, KeyError) as error:
                            print(f"portal-app-windows: Hyprland: {error}", flush=True)
        except OSError:
            pass  # Hyprland ended.

    def changed(self, name, address):
        if name == "activewindowv2":
            time.sleep(0.2)
        with self.lock:
            if self.app is None:
                if name == "openwindow":
                    threading.Thread(target=self.opened_among_others, args=(address,), daemon=True).start()
                return
            if name == "closewindow":
                self.filled.discard(address)
                if self.ids.pop(address, None) == self.app:
                    self.count()
                return
            window = next((window for window in self.list() if window["address"] == address), None)
            # Dialogs float above the window they belong to, and some desktops
            # let every window float.
            has_window = self.app in self.ids.values()
            if window is None or window.get("floating") and name == "openwindow" and has_window:
                return
            if address in self.filled and window.get("fullscreen"):
                return
            if name == "activewindowv2" and not has_window:
                return  # The next window gets the focus when the app's last one closes.
            if self.sort([window]) or self.windows.event({
                    "event": "front", "run": self.run, "pid": window.get("pid"),
                    "names": self.names(window)}) == "yes":
                self.ids[address] = self.app
                self.count()
                self.take(window)
                self.windows.event({"event": "shown", "run": self.run})


class AppWindows:
    def __init__(self, open_apps, match):
        self.bus, self.link, self.runtime = open_apps.bus, open_apps.link, open_apps.runtime
        self.Gio, self.GLib = open_apps.Gio, open_apps.GLib
        self.open_apps, self.match = open_apps, match
        self.lock = threading.RLock()
        self.turn = threading.Lock()  # The desktop does one thing after another.
        self.desktop = None  # KWin or Hyprland, once one is asked for something.
        self.app = None
        self.run = 0
        self.waiting = False  # Its first window has not opened yet.
        self.last = None  # What Android was told about the app, if that decides what it shows.
        self.open = 0  # Its windows, without dialogs.
        self.launched = {}  # app -> when
        self.addresses, self.environment = [], {}  # Files or web pages it has yet to open.
        self.installed = []
        self.browser = None  # The one behind the app, if that is a launcher.
        node = self.Gio.DBusNodeInfo.new_for_xml(
            f'<node><interface name="{INTERFACE}"><method name="Event">'
            '<arg type="s" direction="in"/><arg type="s" direction="out"/></method></interface></node>')
        self.bus.register_object(OBJECT, node.interfaces[0], self.called, None, None)

    def called(self, connection, sender, path, interface, method, args, invocation):
        # In order, on the main loop: nothing here waits for the desktop.
        try:
            reply = self.event(json.loads(args.unpack()[0]))
        except (ValueError, KeyError, TypeError) as error:
            print(f"portal-app-windows: {error!r}", flush=True)
            reply = ""
        invocation.return_value(self.GLib.Variant("(s)", (reply or "",)))

    def compositor(self):
        """KWin or Hyprland, or None while neither is there."""
        if self.desktop is None:
            self.desktop = self.find_hyprland() or (KWin(self) if self.kwin_runs() else None)
        return self.desktop

    def kwin_runs(self):
        return self.bus.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner",
            self.GLib.Variant("(s)", ("org.kde.KWin",)), None, self.Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]

    def put_on_screen(self, app, run):
        """False when no desktop took it. A newer request ends the wait."""
        until = time.monotonic() + DESKTOP_STARTS
        while True:
            desktop = self.compositor()
            if desktop is not None and desktop.show(app, run) or run != self.run:
                return True
            if time.monotonic() > until:
                return False
            time.sleep(0.3)

    def find_hyprland(self):
        try:
            with open(f"{self.runtime}/portal-hyprland", encoding="utf-8") as file:
                directory = f"{self.runtime}/hypr/{file.read().strip()}"
        except OSError:
            return None
        return Hyprland(self, directory) if os.path.exists(f"{directory}/.socket.sock") else None

    def tell(self, state, app=None, **more):
        message = {"type": "app-window", "app": app or self.app, "state": state, **more}
        if state in ("shown", "empty", "closed", "failed", "missing") and message["app"] == self.app \
                or more.get("instead"):
            self.last = message
        self.link.send(message)

    def now(self):
        """Android asks how things stand."""
        with self.lock:
            self.link.send({"type": "app-window", "app": self.app, "state": "now", "last": self.last})

    def want(self, app, addresses=()):
        """An app, or None for the desktop, is to be on screen next.

        Called in the order Android asks. Returns the number for `show` or
        `show_desktop`, which take their time and leave it to a newer one.
        """
        with self.lock:
            if app != self.app:
                self.addresses = []
            self.run += 1
            self.app, self.last = app, None
            self.addresses = [*self.addresses, *addresses]
            self.waiting = True
            return self.run

    def show(self, run, environment):
        """Put the app on screen, and have it open its addresses."""
        with self.turn:
            with self.lock:
                if run != self.run:
                    return
                app, self.environment = self.app, environment
                self.installed = self.open_apps.installed()
                self.browser = self.open_apps.browser_behind(app)
            if not any(entry[0] == app for entry in self.installed):
                self.addresses = []
                self.tell("missing", app)
            elif not self.try_to(self.put_on_screen, app, run) and run == self.run:
                self.tell("failed", app)

    def show_desktop(self, run):
        with self.turn:
            if run != self.run:
                return
            # No app was on it yet, or it does not answer.
            if self.desktop is None or not self.try_to(self.desktop.desktop):
                self.desktop_shows()

    def try_to(self, work, *arguments):
        """False also when the desktop did not answer: Android waits to hear of it."""
        try:
            return work(*arguments) is not False
        except (OSError, ValueError, KeyError, self.GLib.Error) as error:
            print(f"portal-app-windows: {error!r}", flush=True)
            return False

    def desktop_shows(self):
        if self.app is None:
            self.link.send({"type": "app-window", "app": None, "state": "desktop"})

    def close(self, app):
        if self.desktop is not None:
            self.desktop.close(app)

    def owner(self, names, pid):
        return owner(names, pid, self.app, self.installed, self.match, self.waiting,
                     launcher=self.browser is not None)

    def event(self, message):
        """Something happened to a window. The answer is for the desktop."""
        kind = message["event"]
        if kind == "saved":
            self.compositor().saved[message["id"]] = message["state"]
            return ""
        if kind == "done":
            self.compositor().done(message["script"])
            return ""
        if kind == "asks":
            if message["app"] != self.app:  # It may be back on screen.
                self.tell("asks", message["app"])
            return ""
        with self.lock:
            if message["run"] != self.run:
                return "[]" if kind == "windows" else ""
            app, run = self.app, self.run
            if kind == "windows":
                owners = [self.owner(window["names"], window["pid"]) for window in message["windows"]]
                for window, of in zip(message["windows"], owners):
                    self.compositor().ids[window["id"]] = of
                return json.dumps(owners)
        if kind == "ready":
            self.open = message["open"]
            self.waiting = not self.open
            if self.waiting or self.addresses:
                threading.Thread(target=self.launch, args=(app, run), daemon=True).start()
        elif kind == "shown":
            self.waiting = False
            self.tell("shown", app)
        elif kind == "minimized":
            self.tell("minimized", app)
        elif kind == "count":
            self.open = message["open"]
            if self.open == 0:
                self.tell("empty", app)
                threading.Thread(target=self.emptied, args=(app, run), daemon=True).start()
        elif kind == "front":
            other = self.owner(message["names"], message.get("pid"))
            if not other or other == app:
                return "yes"
            # A launcher has ended by the time the program it started has a window.
            self.tell("front", other, instead=self.waiting and (other == self.browser or not running(app)))
        return ""

    def passed_on(self, app, addresses):
        """The open app that got the addresses instead, or None.

        Some desktops have a launcher for their default browser. When that
        browser is open already it only gets another tab, so no window tells.
        """
        # The last one is the one used last.
        for other in reversed(list(self.compositor().ids.values())):
            if self.browser not in (None, other):
                continue
            if other and other != app and all(self.open_apps.takes(other, address) for address in addresses):
                return other
        return None

    def emptied(self, app, run):
        """Its last window closed. Another may follow."""
        began = time.monotonic()
        launched = self.launched.get(app)
        starting = launched is not None and began - launched < STARTING
        limit = BETWEEN_FIRST_WINDOWS if starting else BETWEEN_WINDOWS
        while time.monotonic() - began < limit:
            time.sleep(0.4)
            if run != self.run or self.open:
                return
            if launched is not None and not running(app):
                break
        self.tell("closed", app)

    def launch(self, app, run):
        with self.lock:
            addresses, self.addresses = self.addresses, []
        self.waiting = not self.open
        self.launched[app] = time.monotonic()
        # A browser that a launcher started earlier looks like the launcher, and
        # so does the process it starts for a new tab.
        before = processes(app) if self.browser else set()
        self.open_apps.launch(app, addresses, self.environment)
        # The session bus starts some apps, and those can't be seen to end.
        seen_to_end = not self.open_apps.started_by_bus(app)
        may_pass_on = bool(addresses)
        began, left, ended = time.monotonic(), None, None
        while time.monotonic() - began < PATIENCE:
            time.sleep(0.5)
            if run != self.run or not self.waiting:
                return
            if not seen_to_end:
                continue
            now, there = time.monotonic(), processes(app)
            left = None if came_later(there, before) else left or now
            ended = None if there else ended or now
            if ended and now - ended >= ENDED_PATIENCE:
                break
            if may_pass_on and left and now - left >= BETWEEN_WINDOWS:
                other = self.passed_on(app, addresses)
                if other:
                    self.tell("front", other, instead=True)
                may_pass_on = False
        self.tell("failed", app)
