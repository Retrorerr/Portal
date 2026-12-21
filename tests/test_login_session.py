"""Exercise the login1 session and power replies without a system bus."""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

if sys.platform != "win32":
    SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-login.py"
    SPEC = importlib.util.spec_from_file_location("portal_login", SOURCE)
    LOGIN = importlib.util.module_from_spec(SPEC)
    SPEC.loader.exec_module(LOGIN)


class Bus:
    def __init__(self):
        self.signals = []

    def emit_signal(self, _destination, path, interface, name, value):
        self.signals.append((path, name, value))


class Glib:
    @staticmethod
    def Variant(kind, value):
        return kind, value


@unittest.skipIf(sys.platform == "win32", "requires pwd and FIFOs")
class LoginSessionTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.fifo = Path(directory.name) / "portal-logout.fifo"
        self.bus = Bus()
        self.passwordless = False
        self.session = LOGIN.Session(self.bus, Glib, lambda: self.passwordless)
        runtime = patch.object(LOGIN, "RUNTIME", directory.name)
        runtime.start()
        self.addCleanup(runtime.stop)

    def test_power_and_logout_requests_end_the_desktop(self):
        os.mkfifo(self.fifo)
        reader = os.open(self.fifo, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, reader)
        for method in ("PowerOff", "RebootWithFlags", "TerminateSession", "Terminate"):
            with self.subTest(method=method):
                self.assertEqual(self.session.call(method, (False,)), ())
                self.assertEqual(os.read(reader, 64), b"logout\n")

    def test_without_a_desktop_the_caller_gets_an_error(self):
        with self.assertRaises(OSError):
            self.session.call("PowerOff", (False,))

    def test_only_actions_that_do_something_are_offered(self):
        self.assertEqual(self.session.call("CanPowerOff", ()), ("(s)", ("yes",)))
        self.assertEqual(self.session.call("CanSuspend", ()), ("(s)", ("na",)))

    def test_lock_requests_reach_the_shells_locker(self):
        self.session.call("LockSession", ("1",))
        self.session.call("UnlockSessions", ())
        self.assertEqual([name for _, name, _ in self.bus.signals], ["Lock", "Unlock"])

    def test_a_user_without_a_password_is_not_locked_out(self):
        self.passwordless = True
        for method in ("Lock", "LockSession", "LockSessions"):
            with self.subTest(method=method), self.assertRaises(LOGIN.NoPassword):
                self.session.call(method, ("1",))
        self.assertEqual(self.bus.signals, [])

    def test_hints_are_announced_once(self):
        for _ in range(2):
            self.session.call("SetLockedHint", (True,))
        self.assertEqual(len(self.bus.signals), 1)
        self.assertEqual(self.session.get_property(None, None, None, None, "LockedHint"), ("b", True))

    def test_the_interface_is_well_formed(self):
        import xml.etree.ElementTree as ET
        methods = {m.get("name") for m in ET.fromstring(LOGIN.INTERFACE).iter("method")}
        self.assertLessEqual({"Inhibit", "CanReboot", "GetSessionByPID", "Lock"}, methods)


if __name__ == "__main__":
    unittest.main()
