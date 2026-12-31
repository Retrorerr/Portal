"""The apps installed in this workspace, with their icons, for Android.

Portal lists them on its own screen, puts any of them on the home screen, and
offers the ones that open links and files as Android's default apps. It keeps
the list, so that all of this works while Linux is not running.
"""

import glob
import os
import subprocess
import tempfile
import threading
import time


# Android draws a home screen icon at up to 192 pixels, and crops a margin.
ICON = 256
SIZES = ("scalable", "512x512", "256x256", "192x192", "128x128", "96x96", "72x72", "64x64", "48", "48x48", "64")
# Android's own apps, from portal-android-apps.
ANDROID = "portal-android."
SCHEMES = ("http", "https", "mailto")
# A package manager changes many files at once.
SETTLE = 2


def data_directories(environment=os.environ):
    home = environment.get("XDG_DATA_HOME") or os.path.expanduser("~/.local/share")
    return [home, *(environment.get("XDG_DATA_DIRS") or "/usr/local/share:/usr/share").split(":")]


def find_icon(name, roots):
    """The best file for an icon named in a .desktop file.

    Every app installs one in hicolor, except those that rely on the desktop's
    own theme, as KDE's do on Breeze.
    """
    if not name:
        return None
    if os.path.isabs(name):
        return name if os.path.isfile(name) else None
    name = os.path.basename(name)
    for theme in ("hicolor", "breeze", "Papirus", "Adwaita", "*"):
        for root in roots:
            for size in SIZES:
                for pattern in (f"{size}/apps", f"apps/{size}"):
                    folder = f"{root}/icons/{theme}/{pattern}"
                    for kind in ("svg", "png", "svgz"):
                        path = f"{folder}/{glob.escape(name)}.{kind}"
                        found = glob.glob(path) if theme == "*" else [path] if os.path.isfile(path) else []
                        if found:
                            return found[0]
    # Filed under something else, such as the settings' own.
    for theme in ("hicolor", "breeze"):
        for root in roots:
            found = [path for pattern in ("*/*", "*/*/*") for kind in ("svg", "png")
                     for path in glob.glob(f"{root}/icons/{theme}/{pattern}/{glob.escape(name)}.{kind}")]
            if found:
                return max(found, key=os.path.getsize)
    for root in roots:
        for kind in ("png", "svg", "xpm"):
            if os.path.isfile(path := f"{root}/pixmaps/{name}.{kind}"):
                return path
    return None


def signature(path):
    """Changes with the picture, so Android knows whether it has this one."""
    try:
        status = os.stat(path)
    except (OSError, TypeError):
        return ""
    return f"{path}:{status.st_size}:{int(status.st_mtime)}"


def render(path):
    """A PNG of an icon file, or None."""
    try:
        if path.endswith(".png"):
            with open(path, "rb") as file:
                return file.read()
        if path.endswith((".svg", ".svgz")):
            done = subprocess.run(
                ["rsvg-convert", "--width", str(ICON), "--height", str(ICON), "--keep-aspect-ratio", path],
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=20)
            if done.stdout.startswith(b"\x89PNG"):
                return done.stdout
    except (OSError, subprocess.SubprocessError):
        pass
    return render_with_gdk(path)


def render_with_gdk(path):
    try:
        import gi
        gi.require_version("GdkPixbuf", "2.0")
        from gi.repository import GdkPixbuf, GLib
    except (ImportError, ValueError):
        return None
    try:
        picture = GdkPixbuf.Pixbuf.new_from_file_at_scale(path, ICON, ICON, True)
        with tempfile.NamedTemporaryFile(suffix=".png") as file:
            picture.savev(file.name, "png", [], [])
            return file.read()
    except GLib.Error:
        return None


class Catalog:
    def __init__(self, open_apps):
        self.link, self.Gio, self.GLib = open_apps.link, open_apps.Gio, open_apps.GLib
        self.kind = open_apps.desktop_app_info()
        self.icons = {}  # app -> file
        self.lock = threading.Lock()
        self.pending = 0
        self.monitor = self.Gio.AppInfoMonitor.get()
        self.monitor.connect("changed", lambda _: self.changed())

    def changed(self):
        if self.pending:
            self.GLib.source_remove(self.pending)
        self.pending = self.GLib.timeout_add_seconds(SETTLE, self.settled)

    def settled(self):
        self.pending = 0
        threading.Thread(target=self.send, daemon=True).start()
        return False

    def apps(self):
        """What a menu shows, each with the types of file and address it opens."""
        roots = data_directories()
        found = []
        for app in self.Gio.AppInfo.get_all():
            if not isinstance(app, self.kind) or not app.should_show():
                continue
            name = app.get_id().removesuffix(".desktop")
            if name.startswith(ANDROID):
                continue
            path = find_icon(self.kind.get_string(app, "Icon"), roots)
            self.icons[name] = path
            found.append({
                "id": name, "name": app.get_name(), "about": app.get_description() or "",
                "icon": signature(path), "types": sorted(app.get_supported_types() or ()),
            })
        return sorted(found, key=lambda app: app["name"].lower())

    def defaults(self, apps):
        """Type -> the app this desktop opens it with."""
        shown = {app["id"] for app in apps}
        types = {f"x-scheme-handler/{scheme}" for scheme in SCHEMES}
        types.update(kind for app in apps for kind in app["types"] if not kind.startswith("x-scheme-handler/"))
        found = {}
        for kind in sorted(types):
            app = self.Gio.AppInfo.get_default_for_type(kind, False)
            name = app.get_id().removesuffix(".desktop") if app is not None and app.get_id() else None
            if name in shown:
                found[kind] = name
        return found

    def send(self):
        with self.lock:
            apps = self.apps()
            self.link.send({"type": "linux-apps", "apps": apps, "defaults": self.defaults(apps)})

    def send_icons(self, wanted):
        """Android has asked for the pictures it does not have."""
        for app in wanted:
            path = self.icons.get(app)
            picture = render(path) if path else None
            if picture:
                self.link.send({"type": "linux-app-icon", "id": app, "icon": signature(path)}, picture)
            time.sleep(0.01)  # The desktop is starting at the same time.
