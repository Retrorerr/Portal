"""The desktop's wallpaper, for Android's home screen while Portal is the Home app.

Each shell keeps its choice in a place of its own. One that shows a colour, a
video or something it draws itself has no picture here.
"""

import configparser
import glob
import hashlib
import json
import os
import re
import tomllib
import urllib.parse


# What Android can decode.
PICTURES = (".jpg", ".jpeg", ".png", ".webp", ".bmp", ".heic", ".avif")
MAX_BYTES = 32 << 20
SHELL = "/var/lib/localdesktop/desktop-shell"


def ini(path):
    parser = configparser.ConfigParser(interpolation=None, strict=False, delimiters=("=",), comment_prefixes=("#", ";"))
    parser.optionxform = str
    parser.read(path, encoding="utf-8")
    return parser


def read_json(path):
    with open(path, encoding="utf-8") as file:
        return json.load(file)


def text(path):
    with open(path, encoding="utf-8") as file:
        return file.read().strip()


def local(address):
    address = str(address or "").strip().strip('"')
    if address.startswith("file://"):
        address = urllib.parse.unquote(address[len("file://"):])
    return os.path.expanduser(address)


class Wallpaper:
    def __init__(self, home, output="", root="/"):
        self.home, self.output, self.root = home, output, root

    def shell(self):
        """What was chosen in Portal, or Plasma where there is no choice."""
        if os.path.lexists(self.omarchy()):
            return "omarchy"
        try:
            return text(os.path.join(self.root, SHELL.lstrip("/"))) or "plasma"
        except OSError:
            return "plasma"

    def at(self, *names):
        return os.path.join(self.home, *names)

    def system(self, path):
        return os.path.join(self.root, path)

    def omarchy(self):
        new = self.at(".local/state/omarchy/current/background")
        return new if os.path.lexists(new) else self.at(".config/omarchy/current/background")

    def dark(self):
        """Whether Plasma's colours are dark, which decides between a wallpaper's two pictures."""
        colours = ini(self.at(".config/kdeglobals"))
        window = colours.get("Colors:Window", "BackgroundNormal", fallback="")
        parts = re.findall(r"\d+", window)
        if len(parts) >= 3:
            return sum(map(int, parts[:3])) < 3 * 128
        return "dark" in colours.get("General", "ColorScheme", fallback="").lower()

    def in_package(self, path, width, height):
        """The picture of a Plasma wallpaper folder that suits the screen best."""
        found = []
        for name in ("images_dark", "images") if self.dark() else ("images",):
            found = [file for file in glob.glob(os.path.join(glob.escape(path), "contents", name, "*"))
                     if re.match(r"\d+x\d+\.", os.path.basename(file))]
            if found:
                break
        if not found:
            return None

        def misfit(file):
            wide, high = map(int, os.path.basename(file).split(".")[0].split("x"))
            shape, screen = wide / max(high, 1), width / max(height, 1)
            return max(shape, screen) / max(min(shape, screen), 0.01), -wide

        return min(found, key=misfit)

    def plasma(self):
        layout = ini(self.at(".config/plasma-org.kde.plasma.desktop-appletsrc"))
        desktops = []
        for section in layout.sections():
            if not re.fullmatch(r"Containments\]\[\d+", section):
                continue
            values = layout[section]
            if values.get("plugin") not in ("org.kde.plasma.folder", "org.kde.desktopcontainment"):
                continue
            desktops.append((values.get("lastScreen") != "0", section, values.get("wallpaperplugin", "org.kde.image")))
        if not desktops:
            return self.system("usr/share/wallpapers/Next")
        _, section, plugin = min(desktops, key=lambda desktop: desktop[0])
        if plugin not in ("org.kde.image", "org.kde.slideshow"):
            return None
        chosen = layout.get(f"{section}][Wallpaper][{plugin}][General", "Image", fallback="")
        return chosen or self.system("usr/share/wallpapers/Next")

    def nextkde(self):
        for file in glob.glob(self.at(".local/state/quickshell/by-shell/*/wallpaper.ini")):
            settings = ini(file)
            if settings.get("Wallpaper", "mode", fallback="image") != "image":
                return None
            image = settings.get("Wallpaper", "image", fallback="")
            if image:
                return image
        chosen = self.plasma()
        # Its own plain stand-in, one colour, under what it draws.
        return None if chosen and "KOS-Backdrop-" in chosen else chosen

    def caelestia(self):
        return text(self.at(".local/state/caelestia/wallpaper/path.txt"))

    def noctalia(self):
        for file in (self.at(".local/state/noctalia/settings.toml"), self.at(".config/noctalia/config.toml")):
            try:
                with open(file, "rb") as stream:
                    chosen = tomllib.load(stream).get("wallpaper", {})
            except OSError:
                continue
            for one in (chosen.get("monitors", {}).get(self.output), chosen.get("default"), chosen.get("last")):
                if isinstance(one, dict) and one.get("path"):
                    return one["path"]
        return self.system("usr/share/noctalia/assets/noctalia-wallpaper.png")

    def dms(self):
        for name in ("dms", "DankMaterialShell"):
            try:
                session = read_json(self.at(".local/state", name, "session.json"))
            except OSError:
                continue
            if session.get("perMonitorWallpaper"):
                own = (session.get("monitorWallpapers") or {}).get(self.output)
                if own:
                    return own
            return session.get("wallpaperPath")
        return None

    def illogical(self):
        try:
            chosen = read_json(self.at(".config/illogical-impulse/config.json")).get("background", {})
        except OSError:
            chosen = {}
        # A video has a picture of its first moment.
        path = local(chosen.get("wallpaperPath"))
        if path and not path.lower().endswith(PICTURES):
            path = chosen.get("thumbnailPath")
        return path or self.at(".config/quickshell/ii/assets/images/default_wallpaper.png")

    def ambxst(self):
        chosen = read_json(self.at(".cache/ambxst/wallpapers.json"))
        return (chosen.get("perScreenWallpapers") or {}).get(self.output) or chosen.get("currentWall")

    def path(self, width, height):
        """The picture's file, or None."""
        find = {
            "omarchy": self.omarchy, "plasma": self.plasma, "nextkde": self.nextkde,
            "caelestia": self.caelestia, "caelestia-hypr": self.caelestia,
            "noctalia": self.noctalia, "noctalia-hypr": self.noctalia,
            "dms": self.dms, "illogical-impulse": self.illogical, "ambxst": self.ambxst,
        }.get(self.shell())
        if find is None:
            return None
        try:
            path = local(find())
            if path and os.path.isdir(path):
                path = self.in_package(path, width, height)
        # Files that belong to the shells, in whatever state they are.
        except (OSError, ValueError, AttributeError, TypeError, configparser.Error):
            return None
        return path if path and os.path.isfile(path) else None

    def answer(self, message):
        """The message and the picture, or None when Android has it or there is none."""
        width, height = int(message.get("width") or 0), int(message.get("height") or 0)
        path = self.path(width, height)
        if path is None:
            return None
        path = os.path.realpath(path)
        if not path.lower().endswith(PICTURES):
            return None
        try:
            about = os.stat(path)
            key = hashlib.sha256(f"{path}\n{about.st_mtime_ns}\n{about.st_size}\n{width}x{height}".encode()).hexdigest()[:32]
            if key == message.get("have") or about.st_size > MAX_BYTES:
                return None
            with open(path, "rb") as file:
                return {"type": "wallpaper", "key": key}, file.read(MAX_BYTES)
        except OSError:
            return None
