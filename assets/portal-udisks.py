"""USB drives and SD cards as org.freedesktop.UDisks2 on the guest's system bus.

Android mounts a drive itself, and udisksd finds no block devices in Portal.
Portal writes the drives Android has mounted to /run/portal/drives.json
(RemovableDrives.kt); this puts each at /run/media/<user>/<label> like
udisksd, lists it for the mount table (/run/portal/mounts, which tawcroot
reads) and publishes it, so every file manager shows it.
portal-bus runs it.
"""

import contextlib
import json
import os
import pwd
import re
import threading

from portal_objects import MANAGER as OBJECT_MANAGER, Objects, Refused

DRIVES = "/run/portal/drives.json"
MOUNTS = "/run/portal/mounts"
# Android's /storage and /mnt/media_rw are bound here (runtime/guest.rs).
ANDROID = "/run/portal/drives"
MEDIA = "/run/media"
UID = 1000

BUS_NAME = "org.freedesktop.UDisks2"
ROOT = "/org/freedesktop/UDisks2"
MANAGER, DRIVE = BUS_NAME + ".Manager", BUS_NAME + ".Drive"
BLOCK, FILESYSTEM = BUS_NAME + ".Block", BUS_NAME + ".Filesystem"
NONE = "/"
VERSION = "2.10.1"

OPTIONS = "a{sv}"
METHODS = {
    MANAGER: {
        "CanFormat": ("s", "(bs)"), "CanResize": ("s", "(bts)"), "CanCheck": ("s", "(bs)"),
        "CanRepair": ("s", "(bs)"), "LoopSetup": ("h" + OPTIONS, "o"),
        "GetBlockDevices": (OPTIONS, "ao"), "ResolveDevice": (OPTIONS + OPTIONS, "ao"),
    },
    DRIVE: {"Eject": (OPTIONS, ""), "SetConfiguration": (OPTIONS + OPTIONS, ""), "PowerOff": (OPTIONS, "")},
    BLOCK: {"Format": ("s" + OPTIONS, ""), "Rescan": (OPTIONS, "")},
    FILESYSTEM: {
        "Mount": (OPTIONS, "s"), "Unmount": (OPTIONS, ""), "SetLabel": ("s" + OPTIONS, ""),
        "Check": (OPTIONS, "b"), "Repair": (OPTIONS, "b"),
    },
}


def parse(text):
    """The drives Android has mounted, or [] for anything unreadable."""
    try:
        entries = json.loads(text)
    except ValueError:
        return []
    drives = []
    for entry in entries if isinstance(entries, list) else []:
        # A path or id that isn't one name would lead somewhere else.
        path, name = str(entry.get("path", "")), str(entry.get("id", ""))
        if re.fullmatch(r"[\w-]+", name) and re.fullmatch(r"/(storage|mnt/media_rw)/[\w-]+", path):
            drives.append({"id": name, "path": path, "label": str(entry.get("label", "")),
                           "read_only": entry.get("read_only") is True})
    return drives


def folder_names(drives):
    """{id: folder name}: its label, or with its id when two drives share one."""
    names = {}
    for drive in drives:
        label = re.sub(r"[\x00-\x1f\x7f/]+", " ", drive["label"]).strip(" .")[:64] or drive["id"]
        names[drive["id"]] = f"{label} {drive['id']}" if label in names.values() else label
    return names


def unescape(field):
    """A mount table field: the kernel writes blanks as octal."""
    return re.sub(r"\\([0-7]{3})", lambda match: chr(int(match[1], 8)), field)


def mount_table(text):
    """{mount point: (major, minor, type, device)} of /proc/self/mountinfo."""
    mounts = {}
    for line in text.encode("utf-8", "surrogateescape").decode("latin-1").splitlines():
        left, separator, right = line.partition(" - ")
        fields, source = left.split(), right.split()
        if separator and len(fields) >= 5 and len(source) >= 2:
            major, _, minor = fields[2].partition(":")
            # Escapes stand for bytes, so decode only once they are gone.
            point = unescape(fields[4]).encode("latin-1").decode("utf-8", "replace")
            mounts[point] = (int(major), int(minor), source[0], unescape(source[1]))
    return mounts


def c_string(text):
    return list(text.encode("utf-8", "surrogateescape")) + [0]


def objects(drives, hidden, folder, mounts, size_of):
    """Every exported object. `hidden` are the ids the user has unmounted."""
    result = {
        ROOT: {OBJECT_MANAGER: {}},
        ROOT + "/Manager": {MANAGER: {
            "Version": ("s", VERSION), "SupportedFilesystems": ("as", []),
            "SupportedEncryptionTypes": ("as", []), "DefaultEncryptionType": ("s", "luks2"),
        }},
    }
    names = folder_names(drives)
    for drive in drives:
        key = re.sub(r"\W", "_", drive["id"])
        point = f"{folder}/{names[drive['id']]}"
        mounted = drive["id"] not in hidden
        major, minor, kind, device = mounts.get(point, (0, 0, "", ""))
        # Unmounted here, the drive has left the table; it is the same one.
        device = device or f"/dev/block/{key}"
        # Android hides a USB drive from apps without file access, not a card.
        usb = drive["path"].startswith("/mnt/")
        size = size_of(ANDROID + drive["path"])
        drive_path = f"{ROOT}/drives/{key}"
        result[drive_path] = {DRIVE: {
            "Vendor": ("s", ""), "Model": ("s", drive["label"]), "Revision": ("s", ""), "Serial": ("s", drive["id"]),
            "WWN": ("s", ""), "Id": ("s", drive["id"]), "Configuration": ("a{sv}", {}),
            "Media": ("s", "thumb" if usb else "flash_sd"),
            "MediaCompatibility": ("as", ["thumb" if usb else "flash_sd"]),
            "MediaRemovable": ("b", True), "MediaAvailable": ("b", True), "MediaChangeDetected": ("b", True),
            "Size": ("t", size), "TimeDetected": ("t", 0), "TimeMediaDetected": ("t", 0),
            "Optical": ("b", False), "OpticalBlank": ("b", False), "OpticalNumTracks": ("u", 0),
            "OpticalNumAudioTracks": ("u", 0), "OpticalNumDataTracks": ("u", 0), "OpticalNumSessions": ("u", 0),
            "RotationRate": ("i", 0), "ConnectionBus": ("s", "usb" if usb else "sdio"), "Seat": ("s", "seat0"),
            "Removable": ("b", True), "Ejectable": ("b", False), "SortKey": ("s", f"01hotplug/{key}"),
            "CanPowerOff": ("b", False), "SiblingId": ("s", ""),
        }}
        result[f"{ROOT}/block_devices/{key}"] = {
            BLOCK: {
                "Device": ("ay", c_string(device)), "PreferredDevice": ("ay", c_string(device)),
                "Symlinks": ("aay", []), "DeviceNumber": ("t", os.makedev(major, minor)), "Id": ("s", ""),
                "Size": ("t", size), "ReadOnly": ("b", drive["read_only"]), "Drive": ("o", drive_path),
                "MDRaid": ("o", NONE), "MDRaidMember": ("o", NONE), "IdUsage": ("s", "filesystem"),
                "IdType": ("s", kind), "IdVersion": ("s", ""), "IdLabel": ("s", names[drive["id"]]),
                "IdUUID": ("s", drive["id"]), "Configuration": ("a(sa{sv})", []),
                "CryptoBackingDevice": ("o", NONE), "HintPartitionable": ("b", False), "HintSystem": ("b", False),
                "HintIgnore": ("b", False), "HintAuto": ("b", True), "HintName": ("s", ""),
                "HintIconName": ("s", ""), "HintSymbolicIconName": ("s", ""),
                "UserspaceMountOptions": ("as", []),
            },
            FILESYSTEM: {"MountPoints": ("aay", [c_string(point)] if mounted else []), "Size": ("t", size)},
        }
    return result


def total_size(path):
    try:
        status = os.statvfs(path)
    except OSError:
        return 0
    return status.f_blocks * status.f_frsize


def write_mounts(lines):
    temporary = MOUNTS + ".new"
    with open(temporary, "w", encoding="utf-8") as mounts:
        mounts.writelines(lines)
    os.chmod(temporary, 0o644)
    os.replace(temporary, MOUNTS)


def link_folders(folder, wanted):
    """Make `folder` hold exactly the links in {name: target}. Replaces them
    all: tawcroot shows each as the directory it leads to, so there is no
    telling where an old one goes. Real directories stay; unlink refuses them."""
    os.makedirs(folder, mode=0o755, exist_ok=True)
    for entry in os.listdir(folder):
        with contextlib.suppress(OSError):
            os.unlink(os.path.join(folder, entry))
    for name, target in wanted.items():
        with contextlib.suppress(FileExistsError):
            os.symlink(target, os.path.join(folder, name))


class Service(Objects):
    METHODS = METHODS
    ROOT, MANAGED = ROOT, ROOT + "/"
    REFUSED = BUS_NAME + ".Error.NotSupported"

    def __init__(self, bus, Gio, GLib):
        super().__init__(bus, Gio, GLib)
        self.drives = []
        self.hidden = set()
        self.devices = {}
        self.links = None
        self.folder = f"{MEDIA}/{pwd.getpwuid(UID).pw_name}"

    def reload(self):
        try:
            with open(DRIVES, encoding="utf-8") as drives:
                self.drives = parse(drives.read(65536))
        except (OSError, UnicodeDecodeError):
            self.drives = []
        self.hidden &= {drive["id"] for drive in self.drives}
        self.publish()

    def publish(self):
        names = folder_names(self.drives)
        shown = [drive for drive in self.drives if drive["id"] not in self.hidden]
        # File managers read the table as soon as the signal reaches them.
        links = {names[d["id"]]: ANDROID + d["path"] for d in shown}
        if links != self.links:
            link_folders(self.folder, links)
            self.links = links
        write_mounts(f"{self.folder}/{names[d['id']]}\t/mnt/media_rw/{d['id']}\t{d['path']}\n" for d in shown)
        with open("/proc/self/mountinfo", encoding="utf-8", errors="surrogateescape") as table:
            mounts = mount_table(table.read())
        # Kept for a drive that is unmounted here and so not in the table.
        points = {f"{self.folder}/{name}" for name in names.values()}
        self.devices = {point: mounts.get(point) or self.devices[point]
                        for point in points if point in mounts or point in self.devices}
        self.replace(objects(self.drives, self.hidden, self.folder, self.devices, total_size))

    def drive_at(self, path):
        key = path.rsplit("/", 1)[-1]
        return next(d["id"] for d in self.drives if re.sub(r"\W", "_", d["id"]) == key)

    def answer(self, path, interface, method, arguments):
        if method in ("GetBlockDevices", "ResolveDevice"):
            wanted = arguments[0] if method == "ResolveDevice" else {}
            return ([p for p, o in self.table.items() if BLOCK in o and self.matches(o[BLOCK], wanted)],)
        if method.startswith("Can"):
            return ((False, 0, "") if method == "CanResize" else (False, ""),)
        if method == "Rescan":
            return ()
        if method == "Mount":
            drive = self.drive_at(path)
            if drive not in self.hidden:
                raise Refused("The drive is already mounted.")
            self.hidden.discard(drive)
            self.publish()
            return (bytes(self.table[path][FILESYSTEM]["MountPoints"][1][0][:-1]).decode(),)
        raise Refused("Android manages this drive. Format or rename it in Android's storage settings.")

    @staticmethod
    def matches(block, wanted):
        properties = {"label": "IdLabel", "uuid": "IdUUID"}
        if "path" in wanted:
            return bytes(block["Device"][1][:-1]).decode() == wanted["path"]
        return all(block[properties[k]][1] == v for k, v in wanted.items() if k in properties)

    def method_call(self, connection, sender, path, interface, method, arguments, invocation):
        if method != "Unmount":
            super().method_call(connection, sender, path, interface, method, arguments, invocation)
            return

        # Android keeps the drive mounted, so what makes it safe to pull out is
        # that everything is written. That can take a while on a slow drive.
        def finish():
            if path in self.table:
                self.hidden.add(self.drive_at(path))
                self.publish()
            invocation.return_value(None)

        def write_out():
            os.sync()
            self.GLib.idle_add(finish)

        threading.Thread(target=write_out, daemon=True).start()


def start(bus, Gio, GLib):
    """Publish the drives. Returns what must stay referenced, or None when
    udisksd itself has the name."""
    service = Service(bus, Gio, GLib)
    if not service.own(BUS_NAME):
        return None
    service.reload()
    return service, service.follow(DRIVES, service.reload)
