"""Transient timers, unit-file timers and system services without systemd."""
from datetime import datetime, timezone
import importlib.util
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_user_service_units import UnitTestCase, eventually

ASSETS = Path(__file__).resolve().parents[1] / "assets"
SCRIPT = ASSETS / "portal-systemctl.py"
spec = importlib.util.spec_from_file_location("timer_services", SCRIPT)
services = importlib.util.module_from_spec(spec)
with patch.dict(os.environ, XDG_RUNTIME_DIR="/run/user/1000"):
    spec.loader.exec_module(services)


class CalendarTests(unittest.TestCase):
    def test_expressions_find_their_next_moment(self):
        # Wednesday 23 December 2026, 10:20:30.
        now = datetime(2026, 12, 23, 10, 20, 30, tzinfo=timezone.utc).timestamp()
        for text, expected in (
                ("minutely", "2026-12-23 10:21:00"), ("hourly", "2026-12-23 11:00:00"),
                ("daily", "2026-12-24 00:00:00"), ("weekly", "2026-12-28 00:00:00"),
                ("monthly", "2027-01-01 00:00:00"), ("quarterly", "2027-01-01 00:00:00"),
                ("*:0/15", "2026-12-23 10:30:00"), ("*-*-* 10:20:45", "2026-12-23 10:20:45"),
                ("10:20", "2026-12-24 10:20:00"), ("Mon..Fri 09:00", "2026-12-24 09:00:00"),
                ("Sat,Sun 08:30", "2026-12-26 08:30:00"), ("Fri..Mon 12:00", "2026-12-25 12:00:00"),
                ("2027-02-03 04:05:06", "2027-02-03 04:05:06"), ("02-29", "2028-02-29 00:00:00"),
                ("*-*~1 06:00", "2026-12-31 06:00:00"), ("*-02~01", "2027-02-28 00:00:00"),
                ("8..18/2:00", "2026-12-23 12:00:00"), ("Sun *-*-1..7 00:00", "2027-01-03 00:00:00")):
            with self.subTest(text=text):
                found = services.Calendar(text + (" UTC" if text[-1].isdigit() else ""))
                found.zone = timezone.utc
                self.assertEqual(datetime.fromtimestamp(found.after(now), timezone.utc)
                                 .strftime("%Y-%m-%d %H:%M:%S"), expected)

    def test_impossible_expressions(self):
        for text in ("", "soon", "25:00", "10:61", "Mon Tue Wed", "*-13-01", "1/0:00", "12:00 Nowhere/City"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                services.Calendar(text)
        self.assertIsNone(services.Calendar("2001-01-01").after(time.time()))

    def test_spans(self):
        for raw, expected in (("5m", 300), ("1h 30min", 5400), ("2 weeks", 1209600), ("90", 90), ("1M", 2629800)):
            self.assertEqual(services.parse_timespan(raw), expected)
        self.assertEqual(services.span_text(65e6), "1min 5s")
        self.assertEqual(services.span_text(2 * 86400e6 + 3600e6), "2 days 1h")


@unittest.skipUnless(sys.platform == "linux", "needs /proc and process groups")
class TimerTests(UnitTestCase):
    def setUp(self):
        super().setUp()
        self.launcher = self.root / "systemd-run"
        self.launcher.write_text((ASSETS / "portal-systemd-run.sh").read_text()
                                 .replace("/usr/bin/python3", sys.executable)
                                 .replace("/usr/local/lib/portal/portal-systemctl", str(self.script)))

    def launch(self, *args, **env):
        return subprocess.run(["sh", str(self.launcher), "--user", *args], env={**self.env, **env},
                              capture_output=True, text=True, timeout=30)

    def timers(self, *patterns):
        return json.loads(self.ctl("list-timers", "--all", "--output=json", *patterns).stdout)

    def test_reminder_is_listed_runs_once_and_is_forgotten(self):
        """What `omarchy reminder` does: a named timer, its message a separate
        argument, a JSON list and then nothing left behind."""
        words = 'say "hi" 100% $HOME\n$$ twice'
        result = self.launch("--quiet", "--collect", "--on-active=2s", "--unit=omarchy-reminder-1m-7",
                             "bash", "-c", 'printf "%s|" "$1" "$#" > ' + str(self.root / "said"), "bash", words)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))
        listed, = self.timers("omarchy-reminder-*.timer")
        self.assertEqual((listed["unit"], listed["activates"]),
                         ("omarchy-reminder-1m-7.timer", "omarchy-reminder-1m-7.service"))
        self.assertAlmostEqual(listed["next"] / 1e6, time.time() + 2, delta=1.9)
        self.assertEqual(self.timers("other-*"), [])
        self.assertTrue(eventually(lambda: self.text("said")))
        # systemd turns "$$" into "$" and leaves other words with "$" alone.
        self.assertEqual(self.text("said"), words.replace("$$", "$") + "|1|")
        self.assertTrue(eventually(lambda: not self.timers() and not list((self.state / "transient").iterdir())))
        self.assertEqual(self.active("omarchy-reminder-1m-7.timer"), "inactive")

    def test_timers_are_stopped_by_the_names_in_the_plain_list(self):
        for number in (1, 2):
            self.assertEqual(self.launch("--on-active=10m", f"--unit=remind-{number}", "true").returncode, 0)
        plain = self.ctl("list-timers", "--all", "--no-legend", "--no-pager", "remind-*.timer").stdout.splitlines()
        units = [line.split()[-2:] for line in plain]
        self.assertEqual(units, [[f"remind-{n}.timer", f"remind-{n}.service"] for n in (1, 2)])
        self.assertIn("2 timers listed.", self.ctl("list-timers").stdout)
        self.assertIn("Trigger: ", self.ctl("status", "remind-1.timer").stdout)
        self.assertEqual(self.ctl("stop", *units[0], *units[1]).returncode, 0)
        self.assertEqual(self.timers(), [])
        self.assertEqual(list((self.state / "transient").iterdir()), [])
        self.assertEqual(list(self.state.glob("*.pid")), [])

    def test_refusals_say_why_and_leave_nothing(self):
        self.assertEqual(self.launch("--on-active=10m", "--unit=taken", "true").returncode, 0)
        for args, reason in ((["--on-active=soon", "true"], "parse"), (["--on-calendar=25:00", "true"], "parse"),
                             (["--on-active=1m", "/does/not/exist"], "executable"), (["--on-active=1m"], "Command"),
                             (["--on-active=1m", "--wait", "true"], "--wait"),
                             (["--on-active=1m", "-p", "User=root", "true"], "User=root"),
                             (["--on-active=1m", "--unit=taken", "true"], "already"),
                             (["--on-active=1m", "--unit=../up", "true"], "not valid"),
                             (["--on-full-moon", "true"], "on-full-moon")):
            with self.subTest(args=args):
                result = self.launch(*args)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(reason, result.stderr)
        self.assertEqual(len(self.timers()), 1)

    def test_calendar_and_repeating_timers(self):
        moment = datetime.fromtimestamp(int(time.time()) + 3)
        result = self.launch(f"--on-calendar={moment:%Y-%m-%d %H:%M:%S}", "--setenv=WORD=one two", "-pNice=3",
                             "--working-directory", str(self.root), "--unit", "cal.timer",
                             "sh", "-c", 'echo "$WORD $PWD $(nice)" > out')
        self.assertIn("Running timer as unit: cal.timer", result.stderr)
        self.assertEqual(self.timers()[0]["next"], int(moment.timestamp()) * 1000000)
        self.assertTrue(eventually(lambda: self.text("out"), 6))
        self.assertEqual(self.text("out"), f"one two {self.root} 3\n")
        self.assertGreaterEqual(time.time(), moment.timestamp())
        self.launch("--on-active=0.2", "--on-unit-active=0.3", "--unit=often",
                    "sh", "-c", f"echo x >> {self.root}/ticks")
        self.assertTrue(eventually(lambda: (self.text("ticks") or "").count("x") >= 3))
        self.assertGreater(self.timers("often")[0]["last"], 0)
        self.ctl("stop", "often.timer")
        self.assertEqual(self.timers("often"), [])

    def test_unit_file_timers(self):
        self.oneshot("job.service", "ExecStart=/bin/sh -c 'echo ran >> @ROOT@/ran'")
        self.unit("job.timer", "[Timer]\nOnActiveSec=100ms\n[Install]\nWantedBy=timers.target\n")
        self.unit("never.timer", "[Timer]\nOnClockChange=no\n[Install]\nWantedBy=timers.target\n")
        self.ctl("enable", "job.timer", "never.timer")
        # As at the start of a session.
        self.assertEqual(self.ctl("start", "default.target").returncode, 0)
        self.assertTrue(eventually(lambda: self.text("ran")))
        self.assertTrue(eventually(lambda: self.ctl("show", "-P", "SubState", "job.timer").stdout == "elapsed\n"))
        self.assertEqual(self.active("never.timer"), "inactive")
        self.assertNotEqual(self.ctl("start", "never.timer").returncode, 0)

    def test_clock_and_time_zone_changes(self):
        zone, offset = self.root / "etc/localtime", self.root / "offset"
        zone.parent.mkdir()
        zone.symlink_to("/usr/share/zoneinfo/Europe/London")
        offset.write_text("0")
        # A test can't set the clock, so one it can set takes its place.
        script = self.script.read_text()
        for real, stand_in in (('Path("/etc/localtime")', f'Path("{zone}")'),
                               ("return time.time() - time.monotonic()", f'return float(Path("{offset}").read_text())'),
                               ("min(60, max(60 if", "min(0.1, max(60 if"),
                               ("if len(descriptors) == len(wakers) else", "if not changes.clock else")):
            self.assertEqual(script.count(real), 1, real)
            script = script.replace(real, stand_in)
        self.script.write_text(script)
        self.oneshot("told.service", "ExecStart=/bin/sh -c 'echo x >> @ROOT@/told'")
        for setting, change in (
                ("OnClockChange", lambda turn: offset.write_text(str(turn * 100))),
                ("OnTimezoneChange", lambda turn: (zone.unlink(), zone.symlink_to(f"/usr/share/zoneinfo/Etc/GMT+{turn}")))):
            with self.subTest(setting=setting):
                (self.root / "told").unlink(missing_ok=True)
                self.unit("told.timer", f"[Timer]\n{setting}=yes\n")
                started = time.monotonic()
                self.assertEqual(self.ctl("start", "told.timer").returncode, 0)
                self.assertLess(time.monotonic() - started, 4)
                self.assertEqual(self.ctl("show", "-P", "SubState", "told.timer").stdout, "waiting\n")
                self.assertIsNone(self.timers("told.timer")[0]["next"])
                (zone.parent / "hosts").write_text("unrelated")
                time.sleep(0.5)
                self.assertIsNone(self.text("told"))
                for turn in (1, 2):
                    change(turn)
                    self.assertTrue(eventually(lambda turn=turn: self.text("told") == "x\n" * turn), turn)
                time.sleep(0.3)
                self.assertEqual(self.text("told"), "x\n" * 2)
                self.assertEqual(self.active("told.timer"), "active")
                self.ctl("stop", "told.timer")
                self.assertEqual(self.active("told.timer"), "inactive")

    @unittest.skipUnless(hasattr(os, "timerfd_settime"), "needs Python 3.13, which the systems have")
    def test_clock_alarm_survives_a_change_nobody_looked_at(self):
        alarm = services.Alarm(time.CLOCK_REALTIME)
        for code, expected in ((services.errno.ECANCELED, False), (services.errno.EINVAL, None)):
            with patch.object(os, "timerfd_settime", side_effect=OSError(code, "x")):
                if expected is None:
                    self.assertRaises(OSError, alarm.set, time.time() + 60)
                else:
                    self.assertIs(alarm.set(time.time() + 60), expected)
        self.assertTrue(alarm.set(time.time() + 60))
        os.close(alarm.fd)

    def test_transient_clock_timer(self):
        self.assertEqual(self.launch("--on-clock-change", "--on-timezone-change", "--unit=both", "true").returncode, 0)
        self.assertEqual(self.active("both.timer"), "active")
        self.ctl("stop", "both.timer")
        self.assertEqual(list((self.state / "transient").iterdir()), [])

    def test_persistent_timer_catches_up(self):
        self.oneshot("daily.service", "ExecStart=/bin/sh -c 'echo ran >> @ROOT@/caught'")
        self.unit("daily.timer", "[Timer]\nOnCalendar=daily\nPersistent=true\n")
        self.ctl("start", "daily.timer")
        self.assertTrue(eventually(self.timers))
        self.assertIsNone(self.text("caught"))
        self.ctl("stop", "daily.timer")
        stamp = self.root / "data/systemd/timers/stamp-daily.timer"
        os.utime(stamp, (time.time() - 200000,) * 2)
        self.ctl("start", "daily.timer")
        self.assertTrue(eventually(lambda: self.text("caught") == "ran\n"))
        self.assertTrue(eventually(lambda: self.timers() and self.timers()[0]["next"]))

    def test_plasma_session(self):
        """A new session forgets the last one and starts the user's units, but
        none that Plasma runs itself."""
        plasma = {"XDG_CURRENT_DESKTOP": "KDE"}

        def hook(name):
            return subprocess.run([sys.executable, "-I", str(self.script), name], env={**self.env, **plasma}, timeout=30)

        for name, target in (("mine", "default.target"), ("graphical", "graphical-session.target"),
                             ("plasma", "plasma-workspace.target")):
            self.service(f"{name}.service", "ExecStart=/bin/sleep 60", install=f"WantedBy={target}")
            self.ctl("enable", name)
        self.service("plasma-kwin_wayland.service", "ExecStart=/bin/sh -c 'echo ran > @ROOT@/second'")
        self.assertEqual(self.launch("--on-active=10m", "--unit=old", "true").returncode, 0)
        self.ctl("start", "mine")
        before = self.main_pid("mine")
        hook("--portal-reset")
        self.assertFalse(self.state.exists())
        self.assertTrue(eventually(lambda: not Path(f"/proc/{before}").exists()
                                   or "Z" in Path(f"/proc/{before}/stat").read_text()))
        self.state.mkdir()
        (self.state / "shell").touch()
        hook("--portal-start")
        for name in ("mine", "graphical", "plasma", "graphical-session.target"):
            self.assertEqual(self.ctl("is-active", name, **plasma).stdout, "active\n", name)
        self.assertEqual(self.timers(), [])
        self.assertEqual(self.ctl("restart", "plasma-kwin_wayland", **plasma).returncode, 0)
        self.assertEqual(self.ctl("is-active", "plasma-kwin_wayland", **plasma).stdout, "active\n")
        self.assertEqual(self.active("plasma-kwin_wayland"), "inactive")
        self.assertIsNone(self.text("second"))

    def test_shell_units_control_the_running_shell(self):
        supervisor = self.root / "supervisor"
        shell = self.root / "plasmashell"
        shell.write_text(f'#!/bin/sh\necho "$$" >> {self.root}/shells\nexec sleep 60\n')
        text = (ASSETS / "localdesktop-plasmashell-supervisor.sh").read_text()
        supervisor.write_text(text.replace("/var/lib/localdesktop/session", str(self.root))
                              .replace("/usr/local/bin/localdesktop-plasmashell-supervisor", str(supervisor))
                              .replace("/usr/bin/plasmashell", str(shell)).replace("pgrep -o -x", "false"))
        for program in (supervisor, shell):
            program.chmod(0o755)
        self.service("plasma-plasmashell.service", "ExecStart=/bin/false", "BusName=org.kde.plasmashell")
        display = socket.socket(socket.AF_UNIX)
        self.addCleanup(display.close)
        display.bind(str(self.root / "run/wayland-1"))
        first = subprocess.Popen([str(supervisor)], env=self.env, start_new_session=True)
        self.addCleanup(first.wait)
        self.addCleanup(lambda: first.poll() is None and os.killpg(first.pid, signal.SIGKILL))

        def shells():
            return (self.text("shells") or "").split()

        self.assertTrue(eventually(lambda: len(shells()) == 1))
        self.assertEqual(self.active("plasma-plasmashell"), "active")
        self.assertEqual(self.ctl("restart", "plasma-plasmashell").returncode, 0)
        self.assertIsNotNone(first.poll())
        self.assertTrue(eventually(lambda: len(shells()) == 2))
        self.assertFalse(services.alive(int(shells()[0])))
        self.assertEqual(self.active("plasma-plasmashell"), "active")
        self.ctl("stop", "plasma-plasmashell")
        self.assertEqual(self.active("plasma-plasmashell"), "inactive")
        self.assertTrue(eventually(lambda: not services.alive(int(shells()[1]))))

    def test_run_time_limit_ends_a_service(self):
        self.service("long.service", "ExecStart=/bin/sleep 60", "RuntimeMaxSec=300ms")
        self.ctl("start", "long")
        self.assertTrue(eventually(lambda: self.active("long") == "failed"))


@unittest.skipUnless(sys.platform == "linux" and os.geteuid() == 0, "needs Linux and root")
class SystemServiceTests(UnitTestCase):
    """The same runner for /etc/systemd/system, with its folders moved."""

    def setUp(self):
        super().setUp()
        client = self.root / "client"
        client.write_text(f'#!/bin/sh\necho "$SYSTEMD_OFFLINE $@" >> {self.root}/client.log\n'
                          f'[ "$1" != enable ] || ln -s "{self.units}/$2" "{self.units}/multi-user.target.wants/$2"\n')
        client.chmod(0o755)
        (self.units / "multi-user.target.wants").mkdir()
        text = SCRIPT.read_text()
        for old, new in (('"/etc/systemd/system"', self.units), ('Path("/run")', self.root / "run"),
                         ('"/usr/bin/systemctl"', client),
                         ('"/var/lib/localdesktop/enabled-services"', self.root / "enabled"),
                         ('"S": xdg("XDG_STATE_HOME", ".local/state")', f'"S": "{self.root}/lib"')):
            self.assertIn(old, text)
            text = text.replace(old, f'Path("{new}")' if old.startswith("Path") else
                                f'"S": "{self.root}/lib"' if old.startswith('"S"') else f'"{new}"')
        self.script = self.root / "systemctl"
        self.script.write_text(text)

    def ctl(self, *args, **env):
        return subprocess.run([sys.executable, "-I", str(self.script), *args], env={**self.env, **env},
                              capture_output=True, text=True, timeout=60)

    def test_daemons_run_as_their_user_and_stop(self):
        self.service("demo.service", "ExecStartPre=+/bin/sh -c 'id -un > @ROOT@/pre'", "User=nobody",
                     "StateDirectory=demo", "ExecStart=/bin/sh -c 'echo $HOME $(id -un) $STATE_DIRECTORY; env; exec sleep 60'",
                     unit="Description=Demo daemon")
        (self.root).chmod(0o755)
        result = self.ctl("start", "demo", SECRET="1")
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(self.text("pre"), "root\n")
        self.assertIn(f"nobody {self.root}/lib/demo", self.text("run/portal-systemd/demo.service.log"))
        self.assertNotEqual((self.root / "lib/demo").stat().st_uid, 0)
        pid = self.main_pid("demo")
        self.assertNotIn("SECRET", self.text("run/portal-systemd/demo.service.log"))
        status = self.ctl("status", "demo")
        self.assertEqual(status.returncode, 0)
        self.assertRegex(status.stdout, r"(?s)demo.service - Demo daemon.*Active: active \(running\).*Main PID: \d+")
        self.ctl("stop", "demo")
        self.assertEqual(self.active("demo"), "inactive")
        self.assertFalse(Path(f"/proc/{pid}").exists())

    def test_failures_and_android_services_are_explained(self):
        self.service("broken.service", "ExecStart=/bin/sh -c 'echo cannot bind to port 22; exit 1'")
        result = self.ctl("start", "broken")
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot bind to port 22", result.stderr)
        self.service("NetworkManager.service", "ExecStart=/bin/sh -c 'echo ran > @ROOT@/network'")
        self.service("user.service", "ExecStart=/bin/sleep 60", unit="Wants=NetworkManager.service")
        result = self.ctl("restart", "NetworkManager")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Android manages the network", result.stderr)
        self.assertEqual(self.ctl("start", "user").stderr, "")
        self.assertIsNone(self.text("network"))
        self.assertIn("Portal runs this service itself", self.ctl("restart", "dbus").stderr)
        self.assertEqual(self.active("dbus"), "active")

    def test_forking_daemons_are_followed(self):
        """As nginx or Apache: the command returns and its daemon, in a session
        of its own, is the service."""
        self.unit("daemon.py", "import os, sys, time\nif os.fork(): sys.exit()\nos.setsid()\nif os.fork(): sys.exit()\n"
                  "open('@ROOT@/daemon.pid', 'w').write(str(os.getpid()))\ntime.sleep(60)\n")
        for name, pid_file in (("known", f"PIDFile={self.root}/daemon.pid"), ("found", "")):
            with self.subTest(name=name):
                self.service(f"{name}.service", "Type=forking", pid_file,
                             f"ExecStart={sys.executable} {self.units}/daemon.py")
                self.assertEqual(self.ctl("start", name).returncode, 0)
                pid = self.main_pid(name)
                self.assertEqual(self.text("daemon.pid"), str(pid))
                self.ctl("stop", name)
                self.assertFalse(Path(f"/proc/{pid}").exists())
                self.assertEqual(self.active(name), "inactive")

    def test_enabled_services_start_with_the_desktop(self):
        self.service("chosen.service", "ExecStart=/bin/sleep 60", install="WantedBy=multi-user.target")
        self.service("packaged.service", "ExecStart=/bin/sleep 60", install="WantedBy=multi-user.target")
        (self.units / "multi-user.target.wants/packaged.service").symlink_to(self.units / "packaged.service")
        self.assertEqual(self.ctl("enable", "--now", "chosen").returncode, 0)
        self.assertEqual(self.text("client.log"), "1 enable chosen.service\n")
        first = self.main_pid("chosen")
        self.ctl("--system", "--portal-stop")
        self.assertFalse(Path(f"/proc/{first}").exists())
        self.ctl("--system", "--portal-start")
        self.assertNotEqual(self.main_pid("chosen"), first)
        self.assertEqual(self.active("packaged"), "inactive")
        self.ctl("disable", "--now", "chosen")
        self.assertEqual(self.active("chosen"), "inactive")
        self.assertEqual(self.text("enabled"), "")

    def test_aliases_name_the_same_service(self):
        self.service("ssh.service", "ExecStart=/bin/sleep 60")
        (self.units / "sshd.service").symlink_to(self.units / "ssh.service")
        self.ctl("start", "sshd")
        self.assertEqual(self.active("ssh"), "active")
        self.assertEqual(self.ctl("is-active", "sshd").stdout, "active\n")


if __name__ == "__main__":
    unittest.main()
