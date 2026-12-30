"""Portal's hardware services share a process but not a bus connection."""

import contextlib
import io
import runpy
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-bus.py"


class PortalBusTests(unittest.TestCase):
    def run_scripts(self, *sources):
        connections, loops = [], []

        class Connection:
            started = None

            def set_exit_on_close(self, _value):
                pass

            def connect(self, signal, handler):
                assert signal == "closed"
                self.close = lambda: handler(self, False, None)

        def connect(*_arguments):
            connections.append(Connection())
            return connections[-1]

        gio = types.SimpleNamespace(
            BusType=types.SimpleNamespace(SYSTEM=1),
            DBusConnectionFlags=types.SimpleNamespace(AUTHENTICATION_CLIENT=1, MESSAGE_BUS_CONNECTION=8),
            DBusConnection=types.SimpleNamespace(new_for_address_sync=connect),
            dbus_address_get_for_bus_sync=lambda *_: "unix:path=/run/dbus/system_bus_socket")
        ended = []
        glib = types.SimpleNamespace(MainLoop=lambda: types.SimpleNamespace(
            run=lambda: loops.append(1), quit=lambda: ended.append(len(connections))))
        repository = types.ModuleType("gi.repository")
        repository.Gio, repository.GLib = gio, glib
        with tempfile.TemporaryDirectory() as directory, \
                patch.dict(sys.modules, {"gi": types.ModuleType("gi"), "gi.repository": repository}), \
                contextlib.redirect_stderr(io.StringIO()) as errors:
            paths = []
            for index, source in enumerate(sources):
                paths.append(str(Path(directory) / f"{index}.py"))
                Path(paths[-1]).write_text(source)
            runpy.run_path(str(SOURCE))["main"](paths)
        self.ended = ended
        return connections, loops, errors.getvalue()

    def test_each_service_has_a_connection_and_one_failure_spares_the_rest(self):
        works = "def start(bus, Gio, GLib):\n    bus.started = True\n    return True\n"
        connections, loops, errors = self.run_scripts(works, "raise OSError('broken')", works)
        self.assertEqual([bus.started for bus in connections], [True, None, True])
        self.assertEqual(loops, [1])
        self.assertIn("broken", errors)

    def test_ends_with_the_last_service(self):
        works = "def start(bus, Gio, GLib):\n    return True\n"
        connections, _, _ = self.run_scripts(works, works, "raise OSError('broken')")
        connections[0].close()
        self.assertEqual(self.ended, [])
        connections[1].close()
        self.assertEqual(self.ended, [3])

    def test_ends_when_other_daemons_have_every_name(self):
        _, loops, _ = self.run_scripts("def start(bus, Gio, GLib):\n    return None\n")
        self.assertEqual(loops, [])


if __name__ == "__main__":
    unittest.main()
