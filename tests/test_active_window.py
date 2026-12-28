import importlib.util
import json
import threading
import unittest
from pathlib import Path

ASSETS = Path(__file__).resolve().parents[1] / "assets"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ASSETS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


open_apps = load("portal-open-apps")
active_window = load("portal-active-window")

CATEGORIES = {
    "org.kde.konsole": "Qt;KDE;System;TerminalEmulator;",
    "foot": "System;TerminalEmulator;",
    "org.kde.kate": "Qt;KDE;Utility;TextEditor;",
    "bare": None,
}


class App:
    def __init__(self, name):
        self.name = name.removesuffix(".desktop")

    def get_categories(self):
        return CATEGORIES[self.name]


class ActiveWindowTests(unittest.TestCase):
    def setUp(self):
        self.sent, self.lookups = [], 0
        self.window = window = active_window.ActiveWindow.__new__(active_window.ActiveWindow)
        window.link = window.open_apps = self
        window.match = open_apps.match
        window.known, window.told, window.lock = {}, False, threading.Lock()

    def send(self, message):
        self.sent.append(message["terminal"])

    def installed(self):
        self.lookups += 1
        return [(app, app, None) for app in CATEGORIES]

    def desktop_app_info(self):
        return type("Info", (), {"new": staticmethod(App)})

    def test_android_hears_of_each_change_once(self):
        for names in (["org.kde.kate", "kate"], ["org.kde.konsole", "konsole"], ["", "foot"], ["foot"],
                      ["nobody", "knows"], ["bare"], [], ["org.kde.konsole", "konsole"]):
            self.window.active(names)
        self.assertEqual(self.sent, [True, False, True])

    def test_apps_are_looked_up_once(self):
        for _ in range(5):
            self.window.active(["foot"])
            self.window.active([])
        self.assertEqual(self.lookups, 1)

    def test_the_script_takes_its_values(self):
        values = {name: json.dumps(name) for name in ("bus", "object", "interface")}
        self.assertNotIn("%(", active_window.KWIN % values)


if __name__ == "__main__":
    unittest.main()
