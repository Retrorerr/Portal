"""Android's apps in the desktop's menu, while Portal is Android's Home app.

Each one gets a .desktop file and a picture of the user's own, which every
desktop's menu, search and dock read. An entry runs portal-open-android-app,
which writes the app's name into a pipe that this listens to. Its menu can
uninstall the app, and so can a launcher that deletes the entry: Android asks
the user first.
"""

import hashlib
import os
import re
import tempfile
import threading


PREFIX = "portal-android."
PIPE = "portal-android-apps"
UNINSTALL = "uninstall "
# Long enough for a tidy-up of many entries to be told from one app's removal.
SETTLE_MS = 300
CATEGORIES = {"AudioVideo", "Game", "Graphics", "Network", "Office", "Utility"}


def file_name(app):
    return PREFIX + re.sub(r"[^A-Za-z0-9._-]", "-", app)


def text(value):
    """One line, as a .desktop file takes it."""
    return " ".join(str(value).split()).replace("\\", "\\\\")


def entry(app, name, category, icon):
    return ("[Desktop Entry]\n"
            f"Name={text(name)}\nType=Application\nGenericName=Android app\nComment=Android app\n"
            f"Exec=/usr/local/bin/portal-open-android-app {app}\nIcon={icon}\n"
            f"Categories={category if category in CATEGORIES else 'Utility'};\nKeywords=Android;\n"
            "Terminal=false\nStartupNotify=false\nActions=uninstall;\n\n"
            f"[Desktop Action uninstall]\nName=Uninstall\nExec=/usr/local/bin/portal-open-android-app uninstall {app}\n")


def write(path, data):
    """Replaces the file at once, and only if it differs."""
    try:
        with open(path, "rb") as file:
            if file.read() == data:
                return
    except OSError:
        pass
    with tempfile.NamedTemporaryFile(dir=os.path.dirname(path), prefix=".portal-", delete=False) as file:
        file.write(data)
    os.chmod(file.name, 0o644)
    os.replace(file.name, path)


class AndroidApps:
    def __init__(self, link, data_home, linux_names):
        self.link, self.linux_names = link, linux_names
        self.entries = os.path.join(data_home, "applications")
        self.icons = os.path.join(data_home, "portal", "android-apps")
        self.apps = {}
        self.listed = set()
        self.lock = threading.Lock()

    def icon(self, app):
        key = hashlib.sha256(f"{app['id']}\n{app['icon']}".encode()).hexdigest()[:32]
        return os.path.join(self.icons, key + ".png")

    def received(self, apps):
        """All of them, or none when Portal is not the Home app."""
        with self.lock:
            # Only what an activity's name can be reaches a command line.
            self.apps = {app["id"]: app for app in apps if re.fullmatch(r"[\w.]+/[\w.$]+", app["id"], re.ASCII)}
            wanted = {file_name(app) + ".desktop" for app in self.apps}
            self.listed &= set(self.apps)
            pictures = {os.path.basename(self.icon(app)) for app in self.apps.values()}
            self.remove_others(self.entries, wanted, PREFIX)
            self.remove_others(self.icons, pictures, "")
            if not self.apps:
                return
            os.makedirs(self.entries, exist_ok=True)
            os.makedirs(self.icons, exist_ok=True)
            taken = {name.casefold() for name in self.linux_names()}
            for app in self.apps.values():
                if app["name"].casefold() in taken:
                    app["name"] += " (Android)"
            missing = []
            for app in self.apps.values():
                if os.path.exists(self.icon(app)):
                    self.show(app)
                else:
                    missing.append(app["id"])
        if missing:
            self.link.send({"type": "android-app-icons", "apps": missing})

    @staticmethod
    def remove_others(directory, keep, prefix):
        try:
            names = os.listdir(directory)
        except OSError:
            return
        for name in names:
            if name.startswith(prefix) and name not in keep:
                os.unlink(os.path.join(directory, name))

    def icon_received(self, message, picture):
        """An app is listed once it has its picture: menus keep one that is missing."""
        with self.lock:
            app = self.apps.get(message.get("id"))
            if app is None or app["icon"] != message.get("icon"):
                return
            write(self.icon(app), picture)
            self.show(app)

    def show(self, app):
        # A $ in a class name is quoted, as the specification has it.
        name = app["id"] if "$" not in app["id"] else '"' + app["id"].replace("$", "\\\\$") + '"'
        write(os.path.join(self.entries, file_name(app["id"]) + ".desktop"),
              entry(name, app["name"], app.get("category"), self.icon(app)).encode())
        self.listed.add(app["id"])

    def watch(self, Gio, GLib):
        """Learns of entries that someone else deletes. The caller keeps the answer."""
        os.makedirs(self.entries, exist_ok=True)
        monitor = Gio.File.new_for_path(self.entries).monitor_directory(Gio.FileMonitorFlags.NONE, None)
        waiting = []

        def settled():
            waiting.clear()
            self.restore()
            return False

        def changed(_monitor, file, _other, event):
            if event == Gio.FileMonitorEvent.DELETED and file.get_basename().startswith(PREFIX) and not waiting:
                waiting.append(GLib.timeout_add(SETTLE_MS, settled))

        monitor.connect("changed", changed)
        return monitor

    def restore(self):
        """Deleting one entry is how a launcher uninstalls. It is back until Android has removed the app."""
        with self.lock:
            gone = [app for app in self.listed
                    if not os.path.exists(os.path.join(self.entries, file_name(app) + ".desktop"))]
            try:
                for app in gone:
                    self.show(self.apps[app])
            except OSError as error:
                print(f"portal-desktop-bridge: an Android app is not in the menu: {error}", flush=True)
        if len(gone) == 1:
            self.link.send({"type": "uninstall-android-app", "id": gone[0]})

    def listen(self, runtime):
        """Runs for good."""
        pipe = os.path.join(runtime, PIPE)
        if os.path.lexists(pipe):
            os.unlink(pipe)
        os.mkfifo(pipe, 0o600)
        # Open for writing too, so that it never ends.
        with os.fdopen(os.open(pipe, os.O_RDWR), "rb", buffering=0) as requests:
            rest = b""
            while True:
                *lines, rest = (rest + requests.read(4096)).split(b"\n")
                for line in lines:
                    app = line.decode(errors="replace")
                    message = "open-android-app"
                    if app.startswith(UNINSTALL):
                        app, message = app[len(UNINSTALL):], "uninstall-android-app"
                    if app in self.apps:
                        self.link.send({"type": message, "id": app})
