"""Files picked for sandboxed apps, without a session bus."""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest

ASSETS = Path(__file__).resolve().parents[1] / "assets"
sys.path.insert(0, str(ASSETS))
APP, OTHER = "org.example.Editor", "org.example.Viewer"


def load():
    spec = importlib.util.spec_from_file_location("portal_documents", ASSETS / "portal-documents.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@unittest.skipUnless(hasattr(os, "getuid") and sys.platform == "linux", "guest code")
class DocumentsTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = temporary.name
        self.module = load()
        for name in ("SHOWN", "FILES", "HOST_PATHS", "MOUNTS"):
            setattr(self.module, name, os.path.join(self.root, name))
        os.mkdir(self.module.SHOWN)
        os.mkdir(self.module.FILES)
        Path(self.module.HOST_PATHS).write_text("/\t/data/runtime\n/android\t/storage/emulated/0\n")
        Path(self.module.MOUNTS).write_text("/run/media/user/USB\t/mnt/media_rw/1\t/mnt/media_rw/1\n")
        self.access = "hidden"
        self.saved, self.forgotten = [], []
        self.documents = self.module.Documents(
            self.module.Tree(), lambda key, _: self.saved.append(key), lambda key, _: self.forgotten.append(key),
            lambda app, path: self.access)

    def link(self, *place):
        return os.readlink(os.path.join(self.module.FILES, *place))

    def test_android_paths(self):
        for guest, host in (("/home/user/a", "/data/runtime/home/user/a"), ("/", "/data/runtime/"),
                            ("/android/Download/a", "/storage/emulated/0/Download/a"),
                            ("/androids", "/data/runtime/androids"), ("/android", "/storage/emulated/0"),
                            ("/run/media/user/USB/a b", "/mnt/media_rw/1/a b")):
            self.assertEqual(self.module.host_path(guest), host)
        os.unlink(self.module.HOST_PATHS)
        self.assertRaises(self.module.Refused, self.module.host_path, "/home")

    def test_app_sees_only_what_it_was_given(self):
        flags = self.module.REUSE | self.module.PERSISTENT
        key = self.documents.add("/home/user/a.txt", flags, app=APP, permissions={"read"})
        self.assertEqual(self.link("by-app", APP, key), "rf:/data/runtime/home/user/a.txt")
        self.assertEqual(self.link(key), "wf:/data/runtime/home/user/a.txt")
        self.assertEqual(os.listdir(os.path.join(self.module.SHOWN, "by-app", APP, key)), ["a.txt"])
        self.assertEqual(self.documents.add("/home/user/a.txt", flags, app=OTHER, permissions={"read", "write"}), key)
        self.assertEqual(self.link("by-app", OTHER, key), "wf:/data/runtime/home/user/a.txt")
        self.assertEqual(self.link("by-app", APP, key)[0], "r")
        self.documents.delete(key, "")
        self.assertEqual(os.listdir(self.module.SHOWN), ["by-app"])
        self.assertEqual(os.listdir(os.path.join(self.module.SHOWN, "by-app", APP)), [])
        self.assertEqual(self.forgotten, [key])

    def test_folder(self):
        key = self.documents.add("/home/user/pics", self.module.DIRECTORY, app=APP, permissions={"read", "write"})
        self.assertEqual(self.link("by-app", APP, key), "wd:/data/runtime/home/user/pics")
        self.assertTrue(os.path.isdir(os.path.join(self.module.SHOWN, key, "pics")))

    def test_no_document_for_what_the_app_can_open_anyway(self):
        flags = self.module.AS_NEEDED
        self.access = "read-only"
        self.assertEqual(self.documents.add("/home/user/a", flags, app=APP, permissions={"read"}), "")
        self.assertNotEqual(self.documents.add("/home/user/a", flags, app=APP, permissions={"read", "write"}), "")
        self.access = "read-write"
        self.assertEqual(self.documents.add("/home/user/a", flags, app=APP, permissions={"read", "write"}), "")

    def test_app_cannot_widen_its_access(self):
        refused = self.module.Refused
        key = self.documents.add("/home/user/a", self.module.REUSE, app=APP, permissions={"read", "grant-permissions"})
        with self.assertRaises(refused):
            self.documents.add("/home/user/a", self.module.REUSE, APP, OTHER, {"read", "write"})
        with self.assertRaises(refused):
            self.documents.add("/home/user/secret", 0, APP)
        with self.assertRaises(refused):
            self.documents.grant(key, APP, OTHER, {"write"})
        with self.assertRaises(refused):
            self.documents.delete(key, APP)
        with self.assertRaises(refused):
            self.documents.grant(key, OTHER, OTHER, {"read"})
        self.documents.grant(key, APP, OTHER, {"read"})
        self.assertEqual(self.link("by-app", OTHER, key)[0], "r")
        for app in ("../../escape", "a/b.c", "plain", ""):
            with self.assertRaises(refused):
                self.documents.grant(key, "", app, {"read"})

    def test_giving_up_access(self):
        key = self.documents.add("/home/user/a", 0, app=APP, permissions={"read", "write"})
        self.documents.revoke(key, APP, APP, {"write"})
        self.assertEqual(self.link("by-app", APP, key)[0], "r")
        with self.assertRaises(self.module.Refused):
            self.documents.revoke(key, OTHER, APP, {"read"})
        self.documents.revoke(key, "", APP, {"read"})
        self.assertFalse(os.path.lexists(os.path.join(self.module.FILES, "by-app", APP, key)))

    def test_new_session_starts_empty(self):
        self.documents.add("/home/user/a", 0, app=APP, permissions={"read"})
        self.documents.add("/home/user/pics", self.module.DIRECTORY, app=APP, permissions={"read"})
        self.documents.tree.clear()
        self.assertEqual(os.listdir(self.module.SHOWN) + os.listdir(self.module.FILES), [])

    def test_apps_of_every_installation(self):
        folders = {}
        for name, app in (("system", APP), ("home/.local/share/flatpak", OTHER), ("sd", "org.example.Third")):
            folders[name] = os.path.join(self.root, name)
            os.makedirs(os.path.join(folders[name], "app", app))
        os.mkdir(os.path.join(self.root, "conf"))
        Path(self.root, "conf", "sd.conf").write_text(f'[Installation "sd"]\nPath={folders["sd"]}\n')
        found = self.module.installed_apps(os.path.join(self.root, "home"), folders["system"],
                                           os.path.join(self.root, "conf"))
        self.assertEqual(found, {APP, OTHER, "org.example.Third"})

    def test_every_method_exists(self):
        for methods in self.module.METHODS.values():
            for method in methods:
                self.assertTrue(callable(getattr(self.module.Service, method, None)), method)


if __name__ == "__main__":
    unittest.main()
