import importlib.util
import tempfile
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-android-apps.py"
SPEC = importlib.util.spec_from_file_location("portal_android_apps", SOURCE)
android = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(android)


def app(name="Mail", id="com.example/com.example.Main", icon="1"):
    return {"id": id, "name": name, "icon": icon, "category": "Office"}


class AndroidAppsTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.sent = []
        self.link = type("Link", (), {"send": lambda _, message: self.sent.append(message)})()
        self.apps = android.AndroidApps(self.link, str(self.home), lambda: ["Files"])

    def entries(self):
        return sorted((self.home / "applications").glob("*.desktop"))

    def give(self, sent):
        self.apps.icon_received({"id": sent["id"], "icon": sent["icon"]}, b"picture")

    def test_listed_once_it_has_its_picture(self):
        self.apps.received([app()])
        self.assertEqual(self.entries(), [])
        self.assertEqual(self.sent, [{"type": "android-app-icons", "apps": ["com.example/com.example.Main"]}])
        self.give(app())
        text = self.entries()[0].read_text()
        self.assertIn("Exec=/usr/local/bin/portal-open-android-app com.example/com.example.Main\n", text)
        self.assertIn("Categories=Office;", text)
        self.apps.received([app()])
        self.assertEqual(len(self.sent), 1)

    def test_what_is_gone_leaves_and_the_rest_stays(self):
        own = self.home / "applications/mine.desktop"
        own.parent.mkdir()
        own.touch()
        self.apps.received([app()])
        self.give(app())
        self.apps.received([app(icon="2")])
        self.assertEqual(list(self.apps.apps), ["com.example/com.example.Main"])
        self.assertEqual(list((self.home / "portal/android-apps").iterdir()), [])
        self.apps.received([])
        self.assertEqual(self.entries(), [own])

    def test_a_name_a_linux_app_has(self):
        self.apps.received([app("Files")])
        self.give(app())
        self.assertIn("Name=Files (Android)\n", self.entries()[0].read_text())

    def test_names_cannot_add_lines_or_commands(self):
        self.apps.received([app("A\nExec=evil"), app(id="a/b;evil"), app(id="a/b.C$D")])
        self.assertEqual(sorted(self.apps.apps), ["a/b.C$D", "com.example/com.example.Main"])
        self.give(app())
        self.give(app(id="a/b.C$D"))
        texts = [entry.read_text() for entry in self.entries()]
        self.assertTrue(all(text.count("\nExec=/usr/local/bin/portal-open-android-app ") == text.count("\nExec=") == 2 for text in texts))
        self.assertIn('portal-open-android-app "a/b.C\\\\$D"\n', texts[0])

    def test_a_deleted_entry_is_an_uninstall(self):
        mail, chat = app(), app("Chat", id="com.chat/com.chat.Main")
        self.apps.received([mail, chat])
        self.give(mail)
        self.give(chat)
        self.sent.clear()
        entry = self.home / "applications/portal-android.com.example-com.example.Main.desktop"
        entry.unlink()
        self.apps.restore()
        self.assertTrue(entry.exists())
        self.assertEqual(self.sent, [{"type": "uninstall-android-app", "id": mail["id"]}])
        self.apps.restore()
        self.assertEqual(len(self.sent), 1)
        for path in self.entries():
            path.unlink()
        self.apps.restore()
        self.assertEqual((len(self.entries()), len(self.sent)), (2, 1))
        self.apps.received([chat])
        self.apps.restore()
        self.assertEqual((len(self.entries()), len(self.sent)), (1, 1))


if __name__ == "__main__":
    unittest.main()
