import importlib.util
import tempfile
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-app-catalog.py"
SPEC = importlib.util.spec_from_file_location("portal_app_catalog", SOURCE)
catalog = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(catalog)


class IconTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def make(self, path):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"icon")
        return path

    def find(self, name):
        found = catalog.find_icon(name, [str(self.root)])
        return found and Path(found)

    def test_the_sharpest_of_the_apps_own(self):
        self.make("icons/hicolor/48x48/apps/a.png")
        large = self.make("icons/hicolor/256x256/apps/a.png")
        self.assertEqual(self.find("a"), large)
        drawing = self.make("icons/hicolor/scalable/apps/a.svg")
        self.assertEqual(self.find("a"), drawing)

    def test_the_desktops_theme_and_older_places(self):
        breeze = self.make("icons/breeze/apps/48/b.svg")
        old = self.make("pixmaps/c.png")
        self.assertEqual(self.find("b"), breeze)
        self.assertEqual(self.find("c"), old)
        self.assertEqual(self.find(str(old)), old)

    def test_none(self):
        for name in (None, "", "missing", str(self.root / "missing.png")):
            self.assertIsNone(self.find(name))

    def test_a_new_picture_has_a_new_signature(self):
        icon = self.make("pixmaps/c.png")
        before = catalog.signature(str(icon))
        icon.write_bytes(b"another icon")
        self.assertNotEqual(catalog.signature(str(icon)), before)
        self.assertEqual(catalog.signature(None), "")


if __name__ == "__main__":
    unittest.main()
