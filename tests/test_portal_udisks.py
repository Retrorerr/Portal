"""USB drives and SD cards as file managers see them, without a system bus."""
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ElementTree

ASSETS = Path(__file__).resolve().parents[1] / "assets"
sys.path.insert(0, str(ASSETS))
import portal_objects  # noqa: E402

udisks = runpy.run_path(str(ASSETS / "portal-udisks.py"))
BLOCK, DRIVE, FILESYSTEM = udisks["BLOCK"], udisks["DRIVE"], udisks["FILESYSTEM"]
FOLDER = "/run/media/user"
USB = {"id": "E5F9-0B1C", "path": "/mnt/media_rw/E5F9-0B1C", "label": "SanDisk USB drive", "read_only": False}
CARD = {"id": "1234-5678", "path": "/storage/1234-5678", "label": "SD card", "read_only": True}
TABLE = ("21 1 254:55 / / rw,relatime - f2fs /dev/block/dm-55 rw\n"
         "30 21 8:1 / /run/media/user/SanDisk\\040USB\\040drive rw,nosuid - vfat /dev/block/vold/public:8,1 rw\n")


def exported(drives, hidden=()):
    return udisks["objects"](drives, set(hidden), FOLDER, udisks["mount_table"](TABLE), lambda _: 1000)


def text(value):
    return bytes(value[:-1]).decode()


class DrivesTest(unittest.TestCase):
    def test_only_drives_android_mounts_are_accepted(self):
        good = json.dumps([USB, CARD])
        self.assertEqual(udisks["parse"](good), [USB, CARD])
        for path in ("/storage/../data", "/storage/emulated/0", "/data/x", "/storage/a\nb", ""):
            self.assertEqual(udisks["parse"](json.dumps([dict(USB, path=path)])), [], path)
        for broken in ("", "{", "{}", "7", '[{"id": "../x", "path": "/storage/x"}]'):
            self.assertEqual(udisks["parse"](broken), [], broken)

    def test_folders_are_named_like_the_drive(self):
        same = dict(CARD, label=USB["label"])
        odd = {"id": "AAAA-0000", "path": "/storage/AAAA-0000", "label": "../a/b\n", "read_only": False}
        blank = {"id": "BBBB-0000", "path": "/storage/BBBB-0000", "label": " ", "read_only": False}
        names = udisks["folder_names"]([USB, same, odd, blank])
        self.assertEqual(list(names.values()),
                         ["SanDisk USB drive", "SanDisk USB drive 1234-5678", "a b", "BBBB-0000"])

    def test_a_drive_matches_its_line_in_the_mount_table(self):
        objects = exported([USB, CARD])
        block = objects["/org/freedesktop/UDisks2/block_devices/E5F9_0B1C"]
        self.assertEqual(text(block[BLOCK]["Device"][1]), "/dev/block/vold/public:8,1")
        self.assertEqual(block[BLOCK]["DeviceNumber"][1], os.makedev(8, 1))
        self.assertEqual(block[BLOCK]["IdType"][1], "vfat")
        self.assertEqual([text(p) for p in block[FILESYSTEM]["MountPoints"][1]], [FOLDER + "/SanDisk USB drive"])
        self.assertEqual(objects[block[BLOCK]["Drive"][1]][DRIVE]["ConnectionBus"][1], "usb")
        card = objects["/org/freedesktop/UDisks2/block_devices/1234_5678"]
        self.assertTrue(card[BLOCK]["ReadOnly"][1])

    def test_an_unmounted_drive_can_be_mounted_again(self):
        objects = exported([USB], hidden=[USB["id"]])
        self.assertEqual(objects["/org/freedesktop/UDisks2/block_devices/E5F9_0B1C"][FILESYSTEM]["MountPoints"][1], [])

    def test_every_object_describes_itself(self):
        for interfaces in exported([USB, CARD]).values():
            for name, properties in interfaces.items():
                ElementTree.fromstring(portal_objects.introspection(
                    name, properties, udisks["METHODS"].get(name, {}), {}))

    def test_mount_points_with_other_letters(self):
        table = udisks["mount_table"]("30 21 8:1 / /run/media/user/Müll\\040β rw - vfat /dev/block/x rw\n")
        self.assertEqual(table["/run/media/user/Müll β"], (8, 1, "vfat", "/dev/block/x"))

    def test_links_follow_the_drives(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = os.path.join(directory, "user")
            link = udisks["link_folders"]
            link(folder, {"One": "/run/portal/drives/storage/1", "Two": "/run/portal/drives/storage/2"})
            os.mkdir(os.path.join(folder, "mine"))
            link(folder, {"One": "/run/portal/drives/storage/9"})
            self.assertEqual(sorted(os.listdir(folder)), ["One", "mine"])
            self.assertEqual(os.readlink(os.path.join(folder, "One")), "/run/portal/drives/storage/9")


if __name__ == "__main__":
    unittest.main()
