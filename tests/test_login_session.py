"""Exercise the login1 session and power replies without a system bus."""
import importlib.util
import os
from pathlib import Path
import subprocess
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
                self.assertEqual(os.path.exists(os.path.join(LOGIN.RUNTIME, "portal-restart-requested")),
                                 method.startswith("Reboot"))

    def test_brightness_reaches_only_a_backlight_that_exists(self):
        backlight = Path(LOGIN.RUNTIME) / "backlight"
        (backlight / "portal").mkdir(parents=True)
        with patch.object(LOGIN, "BACKLIGHT", str(backlight)):
            self.assertEqual(self.session.call("SetBrightness", ("backlight", "portal", 40)), ())
            self.assertEqual((backlight / "portal/brightness").read_text(), "40\n")
            for subsystem, name in (("leds", "portal"), ("backlight", "../portal"), ("backlight", "..")):
                with self.subTest(subsystem=subsystem, name=name), self.assertRaises(OSError):
                    self.session.call("SetBrightness", (subsystem, name, 1))

    def test_without_a_desktop_the_caller_gets_an_error(self):
        with self.assertRaises(OSError):
            self.session.call("PowerOff", (False,))

    def test_only_actions_that_do_something_are_offered(self):
        self.assertEqual(self.session.call("CanPowerOff", ()), ("(s)", ("yes",)))
        self.assertEqual(self.session.call("CanSuspend", ()), ("(s)", ("na",)))

    def test_inhibitor_locks_login1_accepts_are_granted(self):
        for what, mode, effect in (
                ("idle", "block", "display"), ("sleep:idle:handle-lid-switch", "block", "display"),
                ("handle-power-key", "block", "none"), ("shutdown", "block", "none"),
                ("sleep", "delay", "delay"), ("shutdown:sleep", "delay", "delay"), ("shutdown", "delay", "none"),
                ("idle", "delay", None), ("", "block", None), ("coffee", "block", None), ("idle", "maybe", None)):
            self.assertEqual(LOGIN.lock_effect(what, mode), effect, (what, mode))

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


@unittest.skipIf(sys.platform == "win32" or Path("/run/systemd/system").is_dir(), "requires no systemd")
class PlasmaSystemctlTests(unittest.TestCase):
    SCRIPT = Path(__file__).resolve().parents[1] / "assets/portal-systemctl.py"

    def bus_call(self, *arguments, script=SCRIPT):
        with tempfile.TemporaryDirectory() as directory:
            busctl = Path(directory) / "busctl"
            busctl.write_text('#!/bin/sh\necho "$@"\n')
            busctl.chmod(0o755)
            environment = {"PATH": f"{directory}:/usr/bin:/bin", "XDG_RUNTIME_DIR": directory,
                           "HOME": directory, "XDG_CURRENT_DESKTOP": "KDE"}
            if script.suffix == ".py":
                # Its power verbs name busctl by its full path.
                code = script.read_text().replace('"/usr/bin/busctl"', repr(str(busctl)))
                script = Path(directory) / "systemctl"
                script.write_text(code)
            return subprocess.run([sys.executable if script.name == "systemctl" else "sh", str(script), *arguments],
                                  text=True, capture_output=True, env=environment).stdout

    def test_power_menus_end_the_desktop(self):
        self.assertIn("Manager PowerOff b false", self.bus_call("poweroff"))
        self.assertIn("Manager Reboot b false", self.bus_call("reboot"))
        for target in ("graphical-session.target", "plasma-workspace.target"):
            self.assertIn("Manager TerminateSession", self.bus_call("--user", "--no-block", "stop", target))

    def test_uwsm_ends_the_desktop(self):
        uwsm = self.SCRIPT.with_name("portal-uwsm.sh")
        self.assertIn("Manager TerminateSession", self.bus_call("stop", script=uwsm))
        for arguments in (("app", "foot"), ("check", "is-active"), ("stop", "--help")):
            with self.subTest(arguments=arguments):
                self.assertNotIn("login1", self.bus_call(*arguments, script=uwsm))

    def test_other_units_do_not_end_the_desktop(self):
        for arguments in (("--user", "restart", "plasma-plasmashell"), ("--user", "poweroff"),
                          ("--root=/mnt", "poweroff"), ("stop", "graphical-session.target")):
            with self.subTest(arguments=arguments):
                self.assertNotIn("login1", self.bus_call(*arguments))


if __name__ == "__main__":
    unittest.main()
