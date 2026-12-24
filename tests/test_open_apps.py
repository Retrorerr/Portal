import importlib.util
import json
import os
import socket
import tempfile
import threading
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-open-apps.py"
SPEC = importlib.util.spec_from_file_location("portal_open_apps", SOURCE)
open_apps = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(open_apps)

INSTALLED = [
    ("org.kde.konsole", "Konsole", None),
    ("firefox", "Firefox", "firefox"),
    ("code-oss", "Code", "Code - OSS"),
    ("org.gimp.GIMP", "GIMP", None),
]


class MatchTests(unittest.TestCase):
    def names(self, *windows):
        return [app["name"] for app in open_apps.match(windows, INSTALLED)]

    def test_every_app_once_in_order(self):
        self.assertEqual(self.names(["firefox"], ["org.kde.konsole"], ["firefox"]), ["Firefox", "Konsole"])

    def test_other_names_of_a_window(self):
        self.assertEqual(self.names(["", "Code - OSS"], ["gimp"], ["konsole.desktop"]), ["Code", "GIMP", "Konsole"])

    def test_windows_of_no_installed_app(self):
        self.assertEqual(self.names(["", None], ["something-else"]), [])


@unittest.skipUnless(hasattr(socket, "AF_UNIX"), "needs Unix sockets")
class HyprlandTests(unittest.TestCase):
    def test_lists_windows(self):
        with tempfile.TemporaryDirectory() as runtime:
            self.assertIsNone(open_apps.hyprland_windows(runtime))
            os.makedirs(f"{runtime}/hypr/one")
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.addCleanup(server.close)
            server.bind(f"{runtime}/hypr/one/.socket.sock")
            server.listen()

            def answer():
                connection, _ = server.accept()
                with connection:
                    self.assertEqual(connection.recv(100), b"j/clients")
                    connection.sendall(json.dumps([{"class": "a", "initialClass": "b"}]).encode())

            threading.Thread(target=answer, daemon=True).start()
            self.assertEqual(open_apps.hyprland_windows(runtime), [("a", "b")])


if __name__ == "__main__":
    unittest.main()
