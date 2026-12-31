import importlib.util
import json
import socket
import tempfile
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
    "org.gnome.Nautilus": "GNOME;GTK;Utility;Core;FileManager;",
    "code": "TextEditor;Development;IDE;",
    "org.kde.kate": "Qt;KDE;Development;TextEditor;",
    "org.kde.kwrite": "Qt;KDE;Utility;TextEditor;",
    "chat": "Utility;Development;",
    "ide": "Development;IDE;",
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
        window.known, window.told, window.lock = {}, "", threading.Lock()
        window.panel, window.bare, self.panels = None, None, []

    def send(self, message):
        if message["type"] == "shell-panel":
            self.panels.append(message["at"])
        else:
            self.sent.append(message["kind"])

    def installed(self):
        self.lookups += 1
        return [(app, app, None) for app in CATEGORIES]

    def desktop_app_info(self):
        return type("Info", (), {"new": staticmethod(App)})

    def test_android_hears_of_each_change_once(self):
        for names in (["org.kde.kwrite", "kwrite"], ["org.kde.konsole", "konsole"], ["", "foot"], ["foot"],
                      ["nobody", "knows"], ["bare"], [], ["org.kde.konsole", "konsole"]):
            self.window.active(names)
        self.assertEqual(self.sent, ["terminal", "", "terminal"])

    def test_code_and_file_names_are_no_prose(self):
        for names in (["code"], ["org.gnome.Nautilus"], ["org.kde.kate"], ["org.kde.kwrite"]):
            self.window.active(names)
        self.assertEqual(self.sent, ["code", ""])

    def test_a_chat_for_developers_is_prose(self):
        for names in (["ide"], ["chat"]):
            self.window.active(names)
        self.assertEqual(self.sent, ["code", ""])

    def test_the_window_already_in_front_counts(self):
        with tempfile.TemporaryDirectory() as folder, socket.socket(socket.AF_UNIX) as server:
            server.bind(f"{folder}/socket")
            server.listen()

            def answer():
                for reply in (b'{"class": "foot"}', b"{}", b"Invalid"):
                    connection, _ = server.accept()
                    with connection:
                        connection.recv(64)
                        connection.sendall(reply)
            threading.Thread(target=answer, daemon=True).start()
            for _ in range(3):
                self.window.ask_hyprland(f"{folder}/socket")
        self.assertEqual(self.sent, ["terminal", ""])

    def test_apps_are_looked_up_once(self):
        for _ in range(5):
            self.window.active(["foot"])
            self.window.active([])
        self.assertEqual(self.lookups, 1)

    def test_android_hears_where_a_shell_opened_its_panel(self):
        def tell(names, panel):
            args = type("Args", (), {"unpack": lambda _: (json.dumps({"names": names, "panel": panel, "bare": None}),)})()
            answer = type("Invocation", (), {"return_value": lambda *_: None})()
            self.window.called(None, None, None, None, None, args, answer)
        for names, panel in ((["foot"], None), (["shell"], [0.1, 0.9]), (["shell"], [0.1, 0.9]), (["foot"], None), ([], None)):
            tell(names, panel)
        self.assertEqual(self.panels, [[0.1, 0.9], None])
        self.assertEqual(self.sent, ["terminal", "", "terminal", ""])

    def test_the_keyboard_learns_the_space_kept_for_nothing(self):
        with tempfile.TemporaryDirectory() as folder:
            self.window.runtime = folder
            kept = Path(folder) / "portal-bare-bottom"
            for height, left in ((None, None), (60, "60"), (None, "60"), (0, "0")):
                self.window.keep_bare(height)
                self.assertEqual(kept.read_text() if kept.exists() else None, left)

    def test_the_script_takes_its_values(self):
        values = {name: json.dumps(name) for name in ("bus", "object", "interface")}
        self.assertNotIn("%(", active_window.KWIN % values)


if __name__ == "__main__":
    unittest.main()
