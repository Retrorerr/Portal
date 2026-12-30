"""Files the user picks for a sandboxed app: org.freedesktop.portal.Documents.

A Flatpak app may only open files outside its own folder through the document
portal. xdg-document-portal shows them in a FUSE mount, which Android refuses;
here tawcroot shows them, from what this writes (documents.h says how).
The session bus starts it when it is needed (portal-bus --session), and it
ends when nobody has asked for anything in a while.
"""

import contextlib
import json
import os
import random
import re
import shutil
import stat
import subprocess

from portal_objects import introspection

# What tawcroot reads, and where it shows the result.
SHOWN = "/run/portal/documents"
FILES = "/run/portal/document-files"
VIEW = "/run/portal/doc"
# Flatpak has this name in every sandbox. Outside it is a link to the view,
# not the mount itself: Portal empties the directory at each login.
MOUNT_POINT = f"/run/user/{os.getuid()}/doc"
STATE = "/run/portal/documents.json"
# "<guest directory>\t<host directory>" lines, from Portal and portal-udisks.
HOST_PATHS = "/run/portal/host-paths"
MOUNTS = "/run/portal/mounts"

BUS_NAME = "org.freedesktop.portal.Documents"
PATH = "/org/freedesktop/portal/documents"
DOCUMENTS, TRANSFER = BUS_NAME, "org.freedesktop.portal.FileTransfer"
ERROR = "org.freedesktop.portal.Error."
METHODS = {
    DOCUMENTS: {
        "GetMountPoint": ("", "ay"), "Add": ("hbb", "s"), "AddNamed": ("haybb", "s"),
        "AddFull": ("ahusas", "asa{sv}"), "AddNamedFull": ("hayusas", "sa{sv}"),
        "GrantPermissions": ("ssas", ""), "RevokePermissions": ("ssas", ""), "Delete": ("s", ""),
        "Lookup": ("ay", "s"), "Info": ("s", "aya{sas}"), "List": ("s", "a{say}"),
        "GetHostPaths": ("as", "a{say}"),
    },
    TRANSFER: {
        "StartTransfer": ("a{sv}", "s"), "AddFiles": ("saha{sv}", ""),
        "RetrieveFiles": ("sa{sv}", "as"), "StopTransfer": ("s", ""),
    },
}
SIGNALS = {TRANSFER: {"TransferClosed": "s"}}
VERSIONS = {DOCUMENTS: ("u", 5), TRANSFER: ("u", 1)}

STORE = "org.freedesktop.impl.portal.PermissionStore"
STORE_PATH = "/org/freedesktop/impl/portal/PermissionStore"
TABLE = "documents"
# The flags in a stored entry, and those of AddFull.
TRANSIENT_ENTRY, DIRECTORY_ENTRY = 1, 2
REUSE, PERSISTENT, AS_NEEDED, DIRECTORY = 1, 2, 4, 8

READ, WRITE, GRANT, DELETE = "read", "write", "grant-permissions", "delete"
PERMISSIONS = {READ, WRITE, GRANT, DELETE}
IDLE_SECONDS = 60


class Refused(Exception):
    """A call that fails with ERROR + `name`."""

    def __init__(self, name, message):
        super().__init__(message)
        self.name = name


def invalid(message):
    return Refused("InvalidArgument", message)


def not_allowed(message="Not enough permissions"):
    return Refused("NotAllowed", message)


def path_bytes(path):
    return list(os.fsencode(path)) + [0]


def bytes_path(value):
    return os.fsdecode(bytes(value).split(b"\0")[0])


def read_lines(path):
    try:
        with open(path, encoding="utf-8", errors="surrogateescape") as lines:
            return [line.rstrip("\n").split("\t") for line in lines]
    except OSError:
        return []


def host_path(path):
    """Where Android has a guest path, which is what tawcroot opens."""
    # The root line comes first, and the longest match wins.
    places = [(line[0], line[1]) for line in read_lines(HOST_PATHS) if len(line) == 2]
    places += [(line[0], line[2]) for line in read_lines(MOUNTS) if len(line) == 3]
    best = None
    for guest, host in places:
        inside = guest == "/" or path == guest or path.startswith(guest + "/")
        if inside and (best is None or len(guest) > len(best[0])):
            best = guest, host
    if best is None:
        raise invalid("Portal has not said where this file is.")
    guest, host = best
    return host.rstrip("/") + (path if guest == "/" else path[len(guest):])


class Document:
    def __init__(self, path, directory, persistent, apps=None):
        self.path, self.directory, self.persistent = path, directory, persistent
        self.apps = apps or {}

    def same(self, path, directory, persistent):
        return (self.path, self.directory, self.persistent) == (path, directory, persistent)

    def link(self, permissions):
        """What tawcroot reads: may it be written, what is it, and where."""
        return (("w" if WRITE in permissions else "r") + ("d" if self.directory else "f")
                + ":" + host_path(self.path))


class Tree:
    """The documents as tawcroot reads them. One document has a place in the
    whole tree, for the desktop, and in that of each app that may read it."""

    def places(self, key, document):
        with contextlib.suppress(Refused):
            yield key, document.link({WRITE})
            for app, permissions in document.apps.items():
                if READ in permissions:
                    yield f"by-app/{app}/{key}", document.link(permissions)

    def show(self, key, document):
        for place, link in self.places(key, document):
            files = os.path.join(FILES, place)
            entry = os.path.join(SHOWN, place, os.path.basename(document.path))
            os.makedirs(os.path.dirname(files), exist_ok=True)
            os.makedirs(entry if document.directory else os.path.dirname(entry), exist_ok=True)
            if not document.directory:
                os.close(os.open(entry, os.O_WRONLY | os.O_CREAT | os.O_CLOEXEC, 0o600))
            temporary = files + ".new"
            with contextlib.suppress(FileNotFoundError):
                os.unlink(temporary)
            os.symlink(link, temporary)
            os.replace(temporary, files)

    def hide(self, key, document, app=None):
        """Take the document away from `app`, or altogether."""
        places = [f"by-app/{a}/{key}" for a in ([app] if app else document.apps)] + ([] if app else [key])
        name = os.path.basename(document.path)
        for place in places:
            entry = os.path.join(SHOWN, place, name)
            for remove, path in ((os.unlink, os.path.join(FILES, place)),
                                 (os.rmdir if document.directory else os.unlink, entry),
                                 (os.rmdir, os.path.dirname(entry))):
                with contextlib.suppress(FileNotFoundError):
                    remove(path)

    def clear(self):
        """Forget the last session's. Its apps are gone."""
        for tree in (SHOWN, FILES):
            for entry in os.listdir(tree):
                path = os.path.join(tree, entry)
                if os.path.isdir(path) and not os.path.islink(path):
                    shutil.rmtree(path, ignore_errors=True)
                else:
                    os.unlink(path)

    def prepare(self, apps):
        """Flatpak binds an app's part when the app starts, so it must exist."""
        for app in apps:
            os.makedirs(os.path.join(SHOWN, "by-app", app), exist_ok=True)


def installed_apps(home, system="/var/lib/flatpak", configuration="/etc/flatpak/installations.d"):
    """The ids of every Flatpak app, whichever installation has it."""
    folders = [system, os.path.join(home, ".local/share/flatpak")]
    with contextlib.suppress(OSError):
        for name in os.listdir(configuration):
            folders += [line[0][5:].strip() for line in read_lines(os.path.join(configuration, name))
                        if line[0].startswith("Path=")]
    apps = set()
    for folder in folders:
        with contextlib.suppress(OSError):
            apps.update(os.listdir(os.path.join(folder, "app")))
    return {app for app in apps if valid_app(app)}


def valid_app(app):
    return bool(re.fullmatch(r"[A-Za-z_][\w-]*(\.[\w-]+)+", app, re.ASCII))


def app_of(pid):
    """The Flatpak id of a process, or "" for one outside any sandbox."""
    try:
        with open(f"/proc/{pid}/root/.flatpak-info", encoding="utf-8") as info:
            lines = info.read(65536).splitlines()
    except FileNotFoundError:
        return ""
    except OSError as error:
        raise not_allowed("The app asking could not be identified.") from error
    group = ""
    for line in lines:
        if line.startswith("["):
            group = line
        elif group == "[Application]" and line.startswith("name="):
            return line[5:]
    raise not_allowed("The app asking could not be identified.")


def file_access(app, path):
    """What the app's own permissions allow: "read-write", "read-only" or "hidden"."""
    try:
        done = subprocess.run(["flatpak", "info", f"--file-access={path}", app], capture_output=True,
                              text=True, timeout=10, check=True)
    except (OSError, subprocess.SubprocessError):
        return "hidden"
    return done.stdout.strip()


class Documents:
    """The documents and who may use them, without the bus."""

    def __init__(self, tree, save, forget, access=file_access):
        self.documents = {}
        self.tree, self.save, self.forget, self.access = tree, save, forget, access

    def load(self, documents):
        for key, document in documents.items():
            self.documents[key] = document
            self.tree.show(key, document)

    def find(self, path, directory, persistent):
        return next((key for key, document in self.documents.items()
                     if document.same(path, directory, persistent)), None)

    def get(self, key):
        if key not in self.documents:
            raise invalid("Invalid ID passed")
        return self.documents[key]

    def allowed(self, app, path, write):
        """Whether an app can already reach a path without a new document."""
        wanted = {"read-write"} if write else {"read-write", "read-only"}
        return self.access(app, path) in wanted

    def check_caller(self, app, path, write):
        """An app may pass on only what it can reach itself, or a request
        would turn a file it was shown read-only into one it can write."""
        if not app or any(document.path == path and READ in document.apps.get(app, ())
                          and (not write or WRITE in document.apps[app]) for document in self.documents.values()):
            return
        if not path.startswith(os.path.expanduser(f"~/.var/app/{app}/")) and not self.allowed(app, path, write):
            raise invalid("Invalid fd passed")

    def add(self, path, flags, caller="", app="", permissions=()):
        """The id of a document for `path`, or "" when the app needs none."""
        write = WRITE in permissions
        self.check_caller(caller, path, write)
        if app and not valid_app(app):
            raise invalid("Invalid app ID passed")
        if flags & AS_NEEDED and app and self.allowed(app, path, write):
            return ""
        directory, persistent = bool(flags & DIRECTORY), bool(flags & PERSISTENT)
        key = self.find(path, directory, persistent) if flags & REUSE else None
        if key is None:
            key = self.new_id()
            self.documents[key] = Document(path, directory, persistent)
        document = self.documents[key]
        if caller and caller != app:
            self.set_apps(document, caller, {READ, GRANT, WRITE} | (set() if flags & REUSE else {DELETE}))
        if app and permissions:
            self.set_apps(document, app, set(permissions))
        self.tree.show(key, document)
        self.save(key, document)
        return key

    def new_id(self):
        while (key := f"{random.SystemRandom().getrandbits(32):x}") in self.documents:
            pass
        return key

    @staticmethod
    def set_apps(document, app, permissions):
        document.apps[app] = sorted(permissions)

    def require(self, key, caller, permissions):
        document = self.get(key)
        if caller and not permissions <= set(document.apps.get(caller, ())):
            raise not_allowed()
        return document

    def grant(self, key, caller, app, permissions):
        document = self.require(key, caller, {GRANT} | permissions)
        if not valid_app(app):
            raise invalid("Invalid app ID passed")
        self.set_apps(document, app, permissions | set(document.apps.get(app, ())))
        self.tree.show(key, document)
        self.save(key, document)

    def revoke(self, key, caller, app, permissions):
        # An app may always give up its own.
        document = self.require(key, caller, set() if app == caller else {GRANT})
        left = set(document.apps.get(app, ())) - permissions
        if READ not in left:
            self.tree.hide(key, document, app)
        self.set_apps(document, app, left)
        self.tree.show(key, document)
        self.save(key, document)

    def delete(self, key, caller):
        document = self.require(key, caller, {DELETE})
        del self.documents[key]
        self.tree.hide(key, document)
        self.forget(key, document)


def check_permissions(names):
    if not set(names) <= PERMISSIONS:
        raise invalid("No such permission")
    return set(names)


class Service:
    def __init__(self, bus, Gio, GLib):
        self.bus, self.Gio, self.GLib = bus, Gio, GLib
        self.documents = Documents(Tree(), self.save, self.forget)
        self.transfers = {}
        self.idle = 0
        self.touch()

    # What is remembered: Linux's permission store has the persistent documents
    # (flatpak documents and Flatseal read it), the state file all of this
    # session's.

    def store(self, method, signature, *values):
        try:
            return self.bus.call_sync(STORE, STORE_PATH, STORE, method, self.GLib.Variant(f"({signature})", values),
                                      None, self.Gio.DBusCallFlags.NONE, 5000, None).unpack()
        except self.GLib.Error as error:
            print(f"portal-documents: {method}: {error.message}", flush=True)
            return None

    def save(self, key, document):
        self.write_state()
        if not document.persistent:
            return
        parent = document.path if document.directory else os.path.dirname(document.path)
        try:
            place = os.stat(parent)
        except OSError:
            return
        data = self.GLib.Variant("(ayttu)", (path_bytes(document.path), place.st_dev, place.st_ino,
                                             DIRECTORY_ENTRY if document.directory else 0))
        self.store("Set", "sbsa{sas}v", TABLE, True, key, document.apps, data)

    def forget(self, key, document):
        self.write_state()
        if document.persistent:
            self.store("Delete", "ss", TABLE, key)

    def write_state(self):
        with open(STATE + ".new", "w", encoding="utf-8") as state:
            json.dump({"session": self.bus.get_guid(),
                       "documents": {key: [d.path, d.directory, d.persistent, d.apps]
                                     for key, d in self.documents.documents.items()}}, state)
        os.replace(STATE + ".new", STATE)

    def load(self):
        with contextlib.suppress(OSError, ValueError, TypeError, KeyError):
            with open(STATE, encoding="utf-8") as file:
                state = json.load(file)
            if state["session"] == self.bus.get_guid():
                self.documents.load({key: Document(*fields) for key, fields in state["documents"].items()})
                return
        self.documents.tree.clear()
        found = {}
        for key in (self.store("List", "s", TABLE) or ([],))[0]:
            entry = self.store("Lookup", "ss", TABLE, key)
            with contextlib.suppress(TypeError, ValueError):
                apps, (path, _, _, flags) = entry
                if re.fullmatch(r"[0-9a-f]+", key):
                    found[key] = Document(bytes_path(path), bool(flags & DIRECTORY_ENTRY), True,
                                          {app: names for app, names in apps.items() if valid_app(app)})
        self.documents.load(found)
        self.write_state()

    # Files arrive as open descriptors.

    @staticmethod
    def opened(descriptors, index, wanted=None):
        """The path and kind of a passed file. `wanted` is the kind to insist on."""
        try:
            fd = descriptors[index]
            kind, path = os.fstat(fd), os.readlink(f"/proc/self/fd/{fd}")
            directory = stat.S_ISDIR(kind.st_mode)
            # Still the same file under that name?
            named = os.stat(path, follow_symlinks=False)
            if not (directory or stat.S_ISREG(kind.st_mode)) or not os.path.samestat(kind, named) or \
                    (wanted is not None and wanted != directory):
                raise invalid("Invalid fd passed")
        except (OSError, IndexError) as error:
            raise invalid("Invalid fd passed") from error
        return path, directory

    def named(self, descriptors, index, filename):
        name = bytes_path(filename)
        if not name or "/" in name or name in (".", ".."):
            raise invalid("Invalid filename passed")
        return os.path.join(self.opened(descriptors, index, True)[0], name)

    def mount_point(self):
        with contextlib.suppress(OSError):
            os.rmdir(MOUNT_POINT)  # xdg-document-portal's
        with contextlib.suppress(FileExistsError):
            os.symlink(VIEW, MOUNT_POINT)
        self.documents.tree.prepare(installed_apps(os.path.expanduser("~")))
        return path_bytes(MOUNT_POINT)

    def extra(self):
        return {"mountpoint": self.GLib.Variant("ay", path_bytes(MOUNT_POINT))}

    # The methods, each with the caller's app id first.

    def host_only(self, caller):
        if caller:
            raise not_allowed("Not allowed in sandbox")

    def GetMountPoint(self, caller, files):
        return (self.mount_point(),)

    def Add(self, caller, files, index, reuse, persistent):
        path, _ = self.opened(files, index, False)
        return (self.documents.add(path, REUSE * reuse | PERSISTENT * persistent, caller),)

    def AddNamed(self, caller, files, index, filename, reuse, persistent):
        self.host_only(caller)
        return (self.documents.add(self.named(files, index, filename), REUSE * reuse | PERSISTENT * persistent),)

    def AddFull(self, caller, files, indexes, flags, app, permissions):
        if flags & ~15:
            raise invalid("Invalid flags")
        wanted = check_permissions(permissions)
        paths = [self.opened(files, index, bool(flags & DIRECTORY))[0] for index in indexes]
        return [self.documents.add(path, flags, caller, app, wanted) for path in paths], self.extra()

    def AddNamedFull(self, caller, files, index, filename, flags, app, permissions):
        self.host_only(caller)
        if flags & ~7:
            raise invalid("Invalid flags")
        path = self.named(files, index, filename)
        return self.documents.add(path, flags, "", app, check_permissions(permissions)), self.extra()

    def GrantPermissions(self, caller, files, key, app, permissions):
        self.documents.grant(key, caller, app, check_permissions(permissions))

    def RevokePermissions(self, caller, files, key, app, permissions):
        self.documents.revoke(key, caller, app, check_permissions(permissions))

    def Delete(self, caller, files, key):
        self.documents.delete(key, caller)

    def Lookup(self, caller, files, filename):
        self.host_only(caller)
        path = os.path.realpath(bytes_path(filename))
        if not os.path.exists(path):
            raise Refused("NotFound", "No such file or directory")
        shown = re.match(re.escape(VIEW) + r"/(?:by-app/[^/]+/)?([^/]+)", path)
        if shown:
            return (shown[1] if shown[1] in self.documents.documents else "",)
        directory = os.path.isdir(path)
        return (self.documents.find(path, directory, True) or self.documents.find(path, directory, False) or "",)

    def Info(self, caller, files, key):
        self.host_only(caller)
        document = self.documents.get(key)
        return path_bytes(document.path), document.apps

    def List(self, caller, files, app):
        self.host_only(caller)
        return ({key: path_bytes(d.path) for key, d in self.documents.documents.items() if not app or app in d.apps},)

    def GetHostPaths(self, caller, files, keys):
        known = self.documents.documents
        return ({key: path_bytes(known[key].path) for key in keys
                 if key in known and (not caller or READ in known[key].apps.get(caller, ()))},)

    # Files dragged or copied from one app to another.

    def StartTransfer(self, caller, files, options, sender):
        key = str(random.SystemRandom().getrandbits(64))
        watch = self.Gio.bus_watch_name_on_connection(
            self.bus, sender, self.Gio.BusNameWatcherFlags.NONE, None, lambda *_: self.close_transfer(key))
        self.transfers[key] = {"app": caller, "sender": sender, "writable": options.get("writable", False),
                               "autostop": options.get("autostop", True), "files": [], "watch": watch}
        return (key,)

    def transfer(self, key, sender=None):
        found = self.transfers.get(key)
        if found is None or (sender and found["sender"] != sender):
            raise not_allowed("Invalid transfer")
        return found

    def AddFiles(self, caller, files, key, indexes, options, sender):
        transfer = self.transfer(key, sender)
        for index in indexes:
            path, directory = self.opened(files, index)
            self.documents.check_caller(caller, path, transfer["writable"])
            transfer["files"].append((path, directory))

    def RetrieveFiles(self, caller, files, key, options):
        transfer = self.transfer(key)
        paths = []
        for path, directory in transfer["files"]:
            document = caller and self.documents.add(
                path, REUSE | AS_NEEDED | (DIRECTORY if directory else 0), "", caller,
                {READ, WRITE} if transfer["writable"] else {READ})
            paths.append(f"{MOUNT_POINT}/{document}/{os.path.basename(path)}" if document else path)
        if transfer["autostop"]:
            self.close_transfer(key)
        return (paths,)

    def StopTransfer(self, caller, files, key):
        self.transfer(key)
        self.close_transfer(key)

    def close_transfer(self, key):
        transfer = self.transfers.pop(key, None)
        if transfer is None:
            return
        self.Gio.bus_unwatch_name(transfer["watch"])
        self.bus.emit_signal(transfer["sender"], PATH, TRANSFER, "TransferClosed", self.GLib.Variant("(s)", (key,)))

    # The bus.

    def call(self, connection, sender, path, interface, method, arguments, invocation):
        self.touch()
        descriptors = []
        try:
            passed = invocation.get_message().get_unix_fd_list()
            descriptors = passed.steal_fds() if passed else []
            pid = self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                                     "GetConnectionUnixProcessID", self.GLib.Variant("(s)", (sender,)), None,
                                     self.Gio.DBusCallFlags.NONE, -1, None).unpack()[0]
            more = {"sender": sender} if method in ("StartTransfer", "AddFiles") else {}
            result = getattr(self, method)(app_of(pid), descriptors, *arguments.unpack(), **more)
            signature = METHODS[interface][method][1]
            invocation.return_value(self.GLib.Variant(f"({signature})", tuple(result)) if signature else None)
        except Refused as error:
            invocation.return_dbus_error(ERROR + error.name, str(error))
        except Exception as error:  # the caller waits for an answer
            print(f"portal-documents: {method}: {error!r}", flush=True)
            invocation.return_dbus_error(ERROR + "Failed", str(error))
        finally:
            for descriptor in descriptors:
                os.close(descriptor)

    def publish(self):
        for interface, methods in METHODS.items():
            described = self.Gio.DBusNodeInfo.new_for_xml(
                introspection(interface, {"version": VERSIONS[interface]}, methods, SIGNALS.get(interface, {})))
            self.bus.register_object(PATH, described.interfaces[0], self.call,
                                     lambda c, s, p, interface, name: self.GLib.Variant(*VERSIONS[interface]), None)

    def touch(self):
        """Start the wait for another call afresh."""
        if self.idle:
            self.GLib.source_remove(self.idle)
        self.idle = self.GLib.timeout_add_seconds(IDLE_SECONDS, self.leave)

    def leave(self):
        if self.transfers:
            return True
        # Without the name the bus starts a new one for the next call; those
        # already here are answered first.
        self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ReleaseName",
                           self.GLib.Variant("(s)", (BUS_NAME,)), None, self.Gio.DBusCallFlags.NONE, -1, None)
        self.idle = self.GLib.timeout_add(500, self.close)
        return False

    def close(self):
        self.bus.close_sync(None)  # ends portal-bus
        return False


def start(bus, Gio, GLib):
    service = Service(bus, Gio, GLib)
    # Everything is in place before the name is, which callers wait for.
    service.load()
    service.publish()
    reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                          GLib.Variant("(su)", (BUS_NAME, 4)), None, Gio.DBusCallFlags.NONE, -1, None)
    return service if reply.unpack()[0] == 1 else None
