#!/usr/bin/python3 -I
"""What a Linux desktop shares with Android beyond its screen: notifications,
media players, copied pictures and what is printed.

Portal's Android side listens on the abstract socket PORTAL_DESKTOP_BRIDGE_SOCKET.
Both directions carry frames: two 4-byte big-endian lengths, then a JSON object
and the bytes of a picture, if one goes with it.

To Android:   notify (id, app, title, body, critical, progress) and its icon
              closed (id)
              player (null, or what plays: title, artist, album, status, ...) and its art
              image, a picture copied in Linux
              apps (apps), those with a window open: see portal-open-apps
              linux-apps (apps, defaults), what is installed: see portal-app-catalog
              linux-app-icon (id, icon) and its picture
              app-window (app, state): see portal-app-windows
              file-lost, one Android sent to be opened could not be kept
              android-app-icons (apps), asks for the pictures of these
              open-android-app (id), uninstall-android-app (id)
              wallpaper (key) and the picture
              print-data (job) and a piece of a PDF, then print (job, title, whole)
From Android: media (command, and position_ms for a seek)
              image, a picture copied in Android, always PNG
              open (address), a web page shared with Portal
              windows, asks for apps
              start (apps, open), the ids of apps to open, and with what
              linux-app-icons (apps), asks for the pictures of these
              open-file (id), a file from Android: its name, then its pieces,
              or broken when no more of them come. Below it is portal-file:id
              app-window (app, open), the app to show alone with what it is to
              open, or null for the desktop
              app-state, asks how things stand with that app
              android-apps (apps), for the menu: see portal-android-apps
              android-app-icon (id, icon) and its picture
              wallpaper (have, width, height), asks for the desktop's, if it is
              not the one with that key: see portal-wallpaper
              close-app (app), closes its windows as their own buttons would

Copied text travels separately: see localdesktop-clipboard-sync.

The desktop's own notification server stays in charge. This only watches the
calls made to it, so every desktop and every app is covered the same way.
"""

import base64
import contextlib
import glob
import hashlib
import html
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import time
import urllib.parse
import zlib


BUS = "org.freedesktop.DBus"
BUS_PATH = "/org/freedesktop/DBus"
PROPERTIES = BUS + ".Properties"
NOTIFICATIONS = "org.freedesktop.Notifications"
MPRIS = "org.mpris.MediaPlayer2"
MPRIS_PATH = "/org/mpris/MediaPlayer2"
PLAYER = MPRIS + ".Player"
# Repeats another player rather than being one.
PROXIES = (MPRIS + ".playerctld",)

EXPIRED = 1
MAX_JSON = 1 << 20
MAX_COPY = 32 << 20
MAX_IMAGE = 2 << 20
MAX_TEXT = 2000
ICON_SIZES = ("128x128", "96x96", "64x64", "256x256", "72x72", "48x48", "512x512")


class Link:
    """The connection to Android. Losing it ends the bridge's work, not the session's."""

    def __init__(self, address):
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.connect(address)
        self.lock = threading.Lock()

    def send(self, message, picture=None):
        data = json.dumps(message, separators=(",", ":")).encode()
        picture = picture or b""
        if len(data) > MAX_JSON or len(picture) > MAX_COPY:
            return
        with self.lock:
            self.socket.sendall(struct.pack(">II", len(data), len(picture)) + data + picture)

    def read(self, length):
        data = bytearray()
        while len(data) < length:
            part = self.socket.recv(min(length - len(data), 1 << 20))
            if not part:
                raise EOFError
            data += part
        return bytes(data)

    def receive(self):
        length, picture = struct.unpack(">II", self.read(8))
        if length > MAX_JSON or picture > MAX_COPY:
            raise EOFError
        return json.loads(self.read(length)), self.read(picture)


def plain_text(markup):
    """The specification allows a little HTML in a body; Android gets text."""
    text = re.sub(r"<br\s*/?>|</p>", "\n", markup, flags=re.IGNORECASE)
    text = re.sub(r"</?(?:b|i|u|a|p|img|span|tt|em|strong)\b[^>]*>", "", text, flags=re.IGNORECASE)
    return html.unescape(text).strip()[:MAX_TEXT]


def read_image(path):
    """A picture file's bytes, when it is one Android can show."""
    try:
        with open(path, "rb") as file:
            data = file.read(MAX_IMAGE + 1)
    except (OSError, ValueError):
        return None
    known = (data.startswith((b"\x89PNG", b"\xff\xd8\xff", b"GIF8"))
             or data[:4] == b"RIFF" and data[8:12] == b"WEBP")
    return data if known and len(data) <= MAX_IMAGE else None


def image_from(location):
    """A picture named by a path, a file: address or a data: address."""
    if location.startswith("data:"):
        head, _, data = location.partition(",")
        if not head.endswith(";base64") or len(data) > MAX_IMAGE * 4 // 3:
            return None
        try:
            return base64.b64decode(data)
        except ValueError:
            return None
    if location.startswith("file://"):
        location = urllib.parse.unquote(urllib.parse.urlsplit(location).path)
    return read_image(location) if location.startswith("/") else None


def icon_named(name):
    """An app's icon by theme name. Every app installs one in hicolor."""
    if not name or "/" in name:
        return None
    home = os.path.expanduser("~/.local/share")
    roots = [home, *os.environ.get("XDG_DATA_DIRS", "/usr/local/share:/usr/share").split(":")]
    for root in roots:
        for size in ICON_SIZES:
            data = read_image(f"{root}/icons/hicolor/{size}/apps/{name}.png")
            if data:
                return data
    return read_image(f"/usr/share/pixmaps/{name}.png")


def png(width, height, stride, channels, pixels):
    """A PNG of the raw picture a notification can carry."""
    if (channels not in (3, 4) or not 0 < width <= 1024 or not 0 < height <= 1024
            or stride < width * channels or len(pixels) < stride * (height - 1) + width * channels):
        return None
    rows = b"".join(b"\0" + pixels[y * stride:y * stride + width * channels] for y in range(height))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", width, height, 8, 2 if channels == 3 else 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b""))


def notification(app, icon, title, body, hints, image=None):
    """The message and icon for a Notify call, or None for one not worth it.

    `hints` holds the plain values; `image` is the picture the call carried.
    """
    # Low and transient ones are for someone looking at the desktop: a volume
    # change, the next song.
    if hints.get("urgency") == 0 or hints.get("transient") or not (title or body):
        return None
    if any(name in hints for name in ("synchronous", "x-canonical-private-synchronous")):
        return None
    for source in (hints.get("image-path"), hints.get("image_path"), icon, hints.get("desktop-entry")):
        if image:
            break
        if isinstance(source, str) and source:
            image = image_from(source) or icon_named(source)
    progress = hints.get("value")
    return {
        "type": "notify",
        "app": app[:80],
        "title": title.strip()[:200],
        "body": plain_text(body),
        "critical": hints.get("urgency") == 2,
        "progress": max(0, min(100, progress)) if isinstance(progress, int) else None,
    }, image


class NotificationWatch:
    """Follows the calls to the desktop's notification server.

    A monitor connection sees every message its rules match and can send none.
    """

    def __init__(self, connection, link, Gio, GLib):
        self.link = link
        self.call = Gio.DBusMessageType.METHOD_CALL
        self.reply = Gio.DBusMessageType.METHOD_RETURN
        self.waiting = {}  # (caller, serial) -> message and icon for Android
        connection.add_filter(self.message)
        rules = [
            f"type='method_call',interface='{NOTIFICATIONS}',member='Notify'",
            f"type='method_return',sender='{NOTIFICATIONS}'",
            f"type='signal',interface='{NOTIFICATIONS}',member='NotificationClosed'",
        ]
        connection.call_sync(BUS, BUS_PATH, BUS + ".Monitoring", "BecomeMonitor",
                             GLib.Variant("(asu)", (rules, 0)), None, Gio.DBusCallFlags.NONE, 5000, None)

    def message(self, connection, message, incoming):
        if not incoming:
            return message
        body = message.get_body()
        try:
            if message.get_message_type() == self.call:
                if message.get_member() == "Notify" and body.get_type_string() == "(susssasa{sv}i)":
                    self.notify((message.get_sender(), message.get_serial()), body)
            elif message.get_message_type() == self.reply:
                sent = self.waiting.pop((message.get_destination(), message.get_reply_serial()), None)
                if sent is not None and body is not None and body.get_type_string() == "(u)":
                    self.link.send({**sent[0], "id": body.unpack()[0]}, sent[1])
                elif sent is None:
                    return message
            elif message.get_member() == "NotificationClosed":
                number, reason = body.unpack()
                # Expired only means its popup went away. Nobody has read it.
                if reason != EXPIRED:
                    self.link.send({"type": "closed", "id": number})
        except OSError:
            os._exit(0)
        # Answering another app's call, as Gio would, ends a monitor connection.
        return None

    def notify(self, key, body):
        hints, image = {}, None
        values = body.get_child_value(6)
        for index in range(values.n_children()):
            entry = values.get_child_value(index)
            name = entry.get_child_value(0).get_string()
            value = entry.get_child_value(1).get_variant()
            kind = value.get_type_string()
            if kind == "(iiibiiay)" and name in ("image-data", "image_data", "icon_data"):
                width, height, stride, _, bits, channels = (
                    value.get_child_value(part).unpack() for part in range(6))
                if bits == 8:
                    image = png(width, height, stride, channels,
                                value.get_child_value(6).get_data_as_bytes().get_data())
            elif kind in ("s", "b", "y", "i", "u"):
                hints[name] = value.unpack()
        app, _, icon, title, text = (body.get_child_value(part).unpack() for part in range(5))
        if len(self.waiting) > 64:  # No server answered.
            self.waiting.clear()
        sent = notification(app, icon, title, text, hints, image)
        if sent is not None:
            self.waiting[key] = sent


def track(properties, position_us):
    """What Android shows for a player with these MPRIS properties."""
    metadata = properties.get("Metadata") or {}

    def text(name):
        value = metadata.get(name)
        if isinstance(value, (list, tuple)):
            value = ", ".join(str(item) for item in value)
        return str(value)[:200] if value else ""

    length = metadata.get("mpris:length")
    return {
        "title": text("xesam:title"),
        "artist": text("xesam:artist"),
        "album": text("xesam:album"),
        "status": properties.get("PlaybackStatus", "Stopped"),
        "position_ms": max(0, position_us // 1000),
        "duration_ms": length // 1000 if isinstance(length, int) and length > 0 else 0,
        "rate": properties.get("Rate") or 1.0,
        "can_pause": bool(properties.get("CanPause", True)),
        "can_next": bool(properties.get("CanGoNext")),
        "can_previous": bool(properties.get("CanGoPrevious")),
        "can_seek": bool(properties.get("CanSeek")),
    }


class Players:
    """The media players on the bus, and the one Android's controls act on."""

    def __init__(self, bus, link, Gio, GLib):
        self.bus, self.link, self.Gio, self.GLib = bus, link, Gio, GLib
        self.players = {}  # unique name -> [bus name, properties]
        self.current = None
        self.art = (None, None)
        self.sent = None, None
        self.pending = 0
        bus.signal_subscribe(BUS, BUS, "NameOwnerChanged", BUS_PATH, MPRIS,
                             Gio.DBusSignalFlags.MATCH_ARG0_NAMESPACE, self.owner_changed)
        bus.signal_subscribe(None, PROPERTIES, "PropertiesChanged", MPRIS_PATH, PLAYER,
                             Gio.DBusSignalFlags.NONE, self.changed)
        bus.signal_subscribe(None, PLAYER, "Seeked", MPRIS_PATH, None,
                             Gio.DBusSignalFlags.NONE, lambda *_: self.update_soon())
        for name in self.call(BUS, BUS_PATH, BUS, "ListNames", None)[0]:
            if name.startswith(MPRIS + "."):
                self.added(name, self.call(BUS, BUS_PATH, BUS, "GetNameOwner",
                                           GLib.Variant("(s)", (name,)))[0])

    def call(self, name, path, interface, method, args, timeout=2000):
        return self.bus.call_sync(name, path, interface, method, args, None,
                                  self.Gio.DBusCallFlags.NO_AUTO_START, timeout, None).unpack()

    def added(self, name, owner):
        if name in PROXIES:
            return
        try:
            properties, = self.call(owner, MPRIS_PATH, PROPERTIES, "GetAll",
                                    self.GLib.Variant("(s)", (PLAYER,)))
        except self.GLib.Error:
            properties = {}
        self.players[owner] = [name, properties]
        self.choose(owner)

    def owner_changed(self, connection, sender, path, interface, signal, args):
        name, old, new = args.unpack()
        if old and self.players.get(old, (None,))[0] == name:
            del self.players[old]
            self.choose(None)
        if new:
            self.added(name, new)

    def changed(self, connection, sender, path, interface, signal, args):
        player = self.players.get(sender)
        if player is None:
            return
        _, values, dropped = args.unpack()
        player[1].update(values)
        for name in dropped:
            try:
                player[1][name], = self.call(sender, MPRIS_PATH, PROPERTIES, "Get",
                                             self.GLib.Variant("(ss)", (PLAYER, name)))
            except self.GLib.Error:
                player[1].pop(name, None)
        self.choose(sender)

    def playing(self, owner):
        return self.players[owner][1].get("PlaybackStatus") == "Playing"

    def choose(self, owner):
        """Controls stay with what plays. `owner` is the player that just changed."""
        if owner is not None and self.playing(owner) or self.current not in self.players:
            candidates = [owner] if owner is not None else list(self.players)
            self.current = next((name for name in candidates if self.playing(name)),
                                candidates[-1] if candidates else None)
        elif not self.playing(self.current):
            self.current = next((name for name in self.players if self.playing(name)), self.current)
        self.update_soon()

    def update_soon(self):
        # A new track arrives as several changes at once.
        if not self.pending:
            self.pending = self.GLib.timeout_add(150, self.update)

    def update(self):
        self.pending = 0
        message = None
        player = self.players.get(self.current)
        if player is not None and player[1].get("PlaybackStatus") in ("Playing", "Paused"):
            try:
                position, = self.call(self.current, MPRIS_PATH, PROPERTIES, "Get",
                                      self.GLib.Variant("(ss)", (PLAYER, "Position")))
            except self.GLib.Error:
                position = 0
            message = track(player[1], position if isinstance(position, int) else 0)
            address = (player[1].get("Metadata") or {}).get("mpris:artUrl")
            if address != self.art[0]:
                self.art = address, image_from(address) if isinstance(address, str) else None
        art = self.art[1] if message else None
        if (message, art) != self.sent:
            self.sent = message, art
            try:
                self.link.send({"type": "player", "player": message}, art)
            except OSError:
                os._exit(0)
        return False

    def command(self, message):
        """A press on Android's controls, a headset button or a watch."""
        owner = self.current
        if owner not in self.players:
            return
        method = {"play": "Play", "pause": "Pause", "next": "Next",
                  "previous": "Previous", "stop": "Stop"}.get(message.get("command"))
        args = None
        if message.get("command") == "seek":
            metadata = self.players[owner][1].get("Metadata") or {}
            method = "SetPosition"
            args = self.GLib.Variant("(ox)", (str(metadata.get("mpris:trackid") or "/"),
                                              int(message.get("position_ms", 0)) * 1000))
        if method:
            self.bus.call(owner, MPRIS_PATH, PLAYER, method, args, None,
                          self.Gio.DBusCallFlags.NO_AUTO_START, 2000, None, None)


def desktop_environment(runtime):
    """For a program that opens a window. The desktop's sockets appear after this process starts."""
    display = next((os.path.basename(path) for path in sorted(glob.glob(f"{runtime}/wayland-[0-9]*"))
                    if not path.endswith(".lock")), None)
    if display is None:
        return None
    environment = {**os.environ, "WAYLAND_DISPLAY": display}
    for path in sorted(glob.glob("/tmp/.X11-unix/X[0-9]*")):
        environment.setdefault("DISPLAY", ":" + os.path.basename(path)[1:])
    return environment


def when_desktop_is_up(runtime, work):
    for _ in range(120):
        environment = desktop_environment(runtime)
        if environment is not None:
            work(environment)
            return
        time.sleep(1)


def open_page(address, environment):
    """In the desktop's own browser."""
    if re.match(r"https?://", address):
        subprocess.run(["xdg-open", address], env=environment, stdin=subprocess.DEVNULL, check=False)


class Pictures:
    """Copied pictures, both ways.

    wl-paste reports every new selection to a command: this one keeps a picture
    and names its file. A selection that also offers text, as a spreadsheet's
    does, is left to the text clipboard.
    """

    WATCH = """
        file=$(mktemp "$0/copy.XXXXXX") || exit
        head -c "$1" > "$file"
        cat > /dev/null
        if [ "$CLIPBOARD_STATE" != data ] || { [ -s "$file" ] && wl-paste --list-types | grep -q "^text/plain"; }; then
            : > "$file"
        fi
        echo "$file"
    """

    def __init__(self, link, runtime):
        self.link = link
        self.runtime = runtime
        self.directory = tempfile.mkdtemp(prefix="portal-pictures.", dir=runtime)
        self.from_android = None
        self.owners = []
        self.desktop = None  # Its environment, once its clipboard works.
        self.waiting = None  # A picture copied in Android before then.
        self.lock = threading.Lock()

    def watch(self):
        while True:
            environment = desktop_environment(self.runtime)
            if environment is not None:
                watcher = subprocess.Popen(
                    ["wl-paste", "--type", "image/png", "--watch", "sh", "-c", self.WATCH,
                     self.directory, str(MAX_COPY + 1)],
                    env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL, text=True)
                # The first report is the selection it found, which nobody just copied.
                for number, line in enumerate(watcher.stdout):
                    self.copied(line.rstrip("\n"), number > 0)
                    if number == 0:
                        self.give(environment, None)
                watcher.wait()
                with self.lock:
                    self.desktop = None
            time.sleep(2)

    def copied(self, path, new):
        try:
            with open(path, "rb") as file:
                data = file.read()
            os.unlink(path)
        except OSError:
            return
        if not new or not data.startswith(b"\x89PNG") or len(data) > MAX_COPY:
            return
        if hashlib.sha256(data).digest() != self.from_android:
            self.link.send({"type": "image"}, data)

    def offer(self, data):
        """Make Android's picture the desktop's selection, for as long as it stays that."""
        if data.startswith(b"\x89PNG"):
            self.give(None, data)

    def give(self, desktop, data):
        with self.lock:
            self.desktop = desktop or self.desktop
            self.waiting = data or self.waiting
            if self.desktop is None or self.waiting is None:
                return
            environment, data, self.waiting = self.desktop, self.waiting, None
        self.owners = [owner for owner in self.owners if owner.poll() is None]
        self.from_android = hashlib.sha256(data).digest()
        with tempfile.TemporaryFile(dir=self.directory) as file:
            file.write(data)
            file.seek(0)
            self.owners.append(subprocess.Popen(
                ["wl-copy", "--foreground", "--type", "image/png"], env=environment,
                stdin=file, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))


def remove(path):
    with contextlib.suppress(OSError):
        os.unlink(path)


class IncomingFiles:
    """Files another Android app opens with Portal, kept in Downloads.

    Android sends a name, then the file in pieces, then its number as the
    address of what an app is to open. Only a whole file gets to Downloads.
    """

    def __init__(self, directory, parts):
        self.directory = directory
        self.parts = parts
        self.names = {}
        # Of a desktop that ended while one arrived.
        shutil.rmtree(parts, ignore_errors=True)

    def part(self, number):
        return os.path.join(self.parts, str(number))

    def receive(self, message, data):
        number = int(message["id"])
        if message.get("broken"):
            self.drop(number)
        elif "name" in message:
            os.makedirs(self.parts, exist_ok=True)
            open(self.part(number), "wb").close()
            self.names[number] = os.path.basename(str(message["name"])).lstrip(".").replace("\0", "")[:200] or "File"
        elif number in self.names:
            try:
                with open(self.part(number), "ab") as file:
                    file.write(data)
            except OSError:
                self.drop(number)
                raise

    def drop(self, number):
        if self.names.pop(number, None) is not None:
            remove(self.part(number))

    def address(self, address):
        """What an app is to open, or None for a file that did not arrive."""
        kind, _, number = address.partition(":")
        if kind != "portal-file":
            return address
        name = self.names.get(int(number))
        if name is None:
            return None
        path = None
        try:
            path = self.free_name(name)
            # Downloads can be a link to Android's storage, which has no Linux permissions.
            shutil.move(self.part(number), path, copy_function=shutil.copyfile)
        except OSError as error:
            print(f"portal-desktop-bridge: a file was not kept: {error}", flush=True)
            if path:
                remove(path)
            path = None
        self.drop(int(number))
        return path and "file://" + urllib.parse.quote(path)

    def free_name(self, name):
        stem, dot, kind = name.rpartition(".")
        os.makedirs(self.directory, exist_ok=True)
        for copy in range(1, 1000):
            again = name if copy == 1 else f"{stem or kind} ({copy}){dot if stem else ''}{kind if stem else ''}"
            path = os.path.join(self.directory, again)
            try:
                os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644))
                return path
            except FileExistsError:
                continue
        raise FileExistsError(name)


def main():
    address = os.environ.get("PORTAL_DESKTOP_BRIDGE_SOCKET")
    if not address:
        return
    from gi.repository import Gio, GLib

    try:
        link = Link("\0" + address)
    except OSError:
        return  # Portal was closed since.
    session = Gio.dbus_address_get_for_bus_sync(Gio.BusType.SESSION, None)
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(session, flags, None, None)
    bus.set_exit_on_close(True)
    players = Players(bus, link, Gio, GLib)
    monitor = Gio.DBusConnection.new_for_address_sync(session, flags, None, None)
    try:
        watch = NotificationWatch(monitor, link, Gio, GLib)
    except GLib.Error as error:
        print(f"portal-desktop-bridge: notifications are not watched: {error.message}", flush=True)

    # A process of its own would load the same 12 MB of libraries again.
    try:
        from portal_screen_inhibit import start
        awake = Gio.DBusConnection.new_for_address_sync(session, flags, None, None)
        awake.set_exit_on_close(True)
        start(awake, Gio, GLib)
    except (GLib.Error, KeyError) as error:
        print(f"portal-desktop-bridge: the bus answers for the display itself: {error}", flush=True)

    runtime = os.environ["XDG_RUNTIME_DIR"]
    pictures = Pictures(link, runtime)
    from portal_android_apps import AndroidApps
    from portal_app_catalog import Catalog
    from portal_active_window import ActiveWindow
    from portal_app_windows import AppWindows, KWin
    from portal_open_apps import OpenApps, match
    open_apps = OpenApps(bus, link, runtime, Gio, GLib)
    app_windows = AppWindows(open_apps, match)
    ActiveWindow(open_apps, match, KWin)
    incoming = IncomingFiles(GLib.get_user_special_dir(GLib.UserDirectory.DIRECTORY_DOWNLOAD)
                             or os.path.expanduser("~/Downloads"),
                             os.path.join(GLib.get_user_cache_dir(), "portal-incoming-files"))
    catalog = Catalog(open_apps)
    android_apps = AndroidApps(link, GLib.get_user_data_dir(), lambda: [name for _, name, _ in open_apps.installed()])

    def send_wallpaper(message):
        from portal_wallpaper import Wallpaper

        answer = Wallpaper(os.path.expanduser("~"), os.environ.get("PORTAL_OUTPUT_NAME", "")).answer(message)
        if answer:
            link.send(*answer)

    def in_background(work, *arguments):
        threading.Thread(target=work, args=arguments, daemon=True).start()

    def until_closed(work):
        try:
            work()
        except (OSError, EOFError, ValueError):
            os._exit(0)

    def to_open(message):
        addresses = [incoming.address(str(address)) for address in message.get("open", ())]
        if None in addresses:
            link.send({"type": "file-lost"})
        return [address for address in addresses if address]

    def listen():
        while True:
            message, picture = link.receive()
            if message.get("type") == "media":
                GLib.idle_add(lambda message=message: players.command(message))
            elif message.get("type") == "image":
                pictures.offer(picture)
            elif message.get("type") == "open":
                address = str(message.get("address"))
                in_background(when_desktop_is_up, runtime, lambda desktop, address=address: open_page(address, desktop))
            elif message.get("type") == "windows":
                in_background(open_apps.report)
            elif message.get("type") == "start":
                apps, addresses = [str(app) for app in message.get("apps", ())], to_open(message)
                # One that was asked to open something, and could not get it, stays closed.
                if addresses or not message.get("open"):
                    in_background(when_desktop_is_up, runtime, lambda desktop, apps=apps, addresses=addresses:
                                  open_apps.open(apps, desktop, addresses))
            elif message.get("type") == "linux-app-icons":
                in_background(catalog.send_icons, [str(app) for app in message.get("apps", ())])
            elif message.get("type") == "open-file":
                try:
                    incoming.receive(message, picture)
                except OSError as error:
                    print(f"portal-desktop-bridge: a file was not kept: {error}", flush=True)
            elif message.get("type") == "app-window":
                if message.get("app"):
                    run = app_windows.want(str(message["app"]), to_open(message))
                    in_background(when_desktop_is_up, runtime, lambda desktop, run=run: app_windows.show(run, desktop))
                else:
                    in_background(app_windows.show_desktop, app_windows.want(None))
            elif message.get("type") in ("android-apps", "android-app-icon"):
                try:
                    if message["type"] == "android-apps":
                        android_apps.received(message["apps"])
                    else:
                        android_apps.icon_received(message, picture)
                except OSError as error:
                    print(f"portal-desktop-bridge: an Android app is not in the menu: {error}", flush=True)
            elif message.get("type") == "wallpaper":
                in_background(send_wallpaper, message)
            elif message.get("type") == "app-state":
                in_background(app_windows.now)
            elif message.get("type") == "close-app":
                in_background(app_windows.close, str(message.get("app")))

    def print_with_android():
        from portal_printer import serve

        try:
            serve(link.send)
        except OSError as error:
            print(f"portal-desktop-bridge: no printer: {error}", flush=True)

    in_background(print_with_android)
    in_background(android_apps.listen, runtime)
    try:
        android_entries = android_apps.watch(Gio, GLib)  # noqa: F841, ends when it is let go
    except (GLib.Error, OSError) as error:
        print(f"portal-desktop-bridge: Android apps are only uninstalled from their menu: {error}", flush=True)
    in_background(when_desktop_is_up, runtime, lambda _: catalog.send())
    for work in (listen, pictures.watch):
        in_background(until_closed, work)
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
