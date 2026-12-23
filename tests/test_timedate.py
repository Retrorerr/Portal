"""The clock and time zone service, and the timedatectl command it answers to."""
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / "assets" / "portal-timedate.py"
spec = importlib.util.spec_from_file_location("timedate", SCRIPT)
timedate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(timedate)


class ZoneTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def test_zones_come_from_either_layout_of_tzdata(self):
        (self.root / "zone1970.tab").write_text("# comment\nFR,MC\t+4852+00220\tEurope/Paris\nJP\t+353916+1394441\tAsia/Tokyo\n")
        self.assertEqual(timedate.zone_names(self.root), ["Asia/Tokyo", "Europe/Paris", "UTC"])
        (self.root / "tzdata.zi").write_text("# version 2026b\nR A 1916 o - Jun 14 23s 1 S\nZ Africa/Algiers 0:12 - LMT\n"
                                             "L Europe/London GB\n")
        self.assertEqual(timedate.zone_names(self.root), ["Africa/Algiers", "GB", "UTC"])

    def test_only_installed_zones_are_accepted(self):
        (self.root / "Europe").mkdir()
        (self.root / "Europe/Paris").write_text("TZif")
        self.assertTrue(timedate.is_zone("Europe/Paris", self.root))
        for name in ("", "Europe", "Europe/Nowhere", "/Europe/Paris", "Europe/../Europe/Paris", "Europe//Paris"):
            with self.subTest(name=name):
                self.assertFalse(timedate.is_zone(name, self.root))

    @unittest.skipUnless(sys.platform == "linux", "needs symbolic links")
    def test_a_chosen_zone_is_kept_for_the_next_start(self):
        (self.root / "etc").mkdir()
        self.assertEqual(timedate.current_zone(self.root), "UTC")
        for name in ("Europe/Paris", "Asia/Tokyo"):
            timedate.set_zone(name, self.root)
            self.assertEqual(timedate.current_zone(self.root), name)
            self.assertEqual(os.readlink(self.root / "etc/localtime"), f"/usr/share/zoneinfo/{name}")
            self.assertEqual((self.root / "etc/timezone").read_text(), name + "\n")
            # The app reads this one before it applies Android's zone.
            self.assertEqual((self.root / "var/lib/localdesktop/timezone").read_text(), name + "\n")
        self.assertEqual(sorted(os.listdir(self.root / "etc")), ["localtime", "timezone"])


class ClientTests(unittest.TestCase):
    def run_client(self, *args):
        out, err = io.StringIO(), io.StringIO()
        # With systemd running, the script hands over to the real command.
        with (patch.object(timedate, "current_zone", return_value="Europe/Paris"),
              patch.object(timedate.os.path, "isdir", return_value=False),
              redirect_stdout(out), redirect_stderr(err)):
            code = timedate.client(args)
        return code, out.getvalue(), err.getvalue()

    def test_status_and_show(self):
        code, out, _ = self.run_client()
        self.assertEqual(code, 0)
        self.assertIn("Time zone: Europe/Paris (", out)
        self.assertIn("Android sets the clock", out)
        self.assertIn("Timezone=Europe/Paris\n", self.run_client("show")[1])
        for args in (("show", "-P", "Timezone"), ("show", "-pTimezone", "--value"),
                     ("--property=Timezone", "--value", "show")):
            with self.subTest(args=args):
                self.assertEqual(self.run_client(*args), (0, "Europe/Paris\n", ""))
        self.assertEqual(self.run_client("show", "-p", "NTP,CanNTP")[1], "NTP=no\nCanNTP=no\n")

    def test_the_clock_is_left_to_android(self):
        for args in (("set-ntp", "true"), ("set-time", "12:00"), ("set-local-rtc", "1")):
            with self.subTest(args=args):
                code, out, err = self.run_client(*args)
                self.assertEqual((code, out), (1, ""))
                self.assertIn("Android's Date & time settings", err)
        self.assertEqual(self.run_client("timesync-status")[0], 1)

    def test_a_zone_is_set_over_the_bus(self):
        with patch.object(timedate.subprocess, "call", return_value=0) as call:
            self.assertEqual(self.run_client("set-timezone", "Asia/Tokyo")[0], 0)
        self.assertEqual(call.call_args.args[0][-4:], ["SetTimezone", "sb", "Asia/Tokyo", "true"])


if __name__ == "__main__":
    unittest.main()
