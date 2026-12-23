"""Runs real units through Portal's `systemctl --user` stand-in."""
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "assets" / "portal-systemctl.py"


def eventually(condition, seconds=5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if condition():
            return True
        time.sleep(0.02)
    return bool(condition())


class UnitTestCase(unittest.TestCase):
    """Unit files and state in a temporary folder."""

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.units = self.root / "config/systemd/user"
        self.data = self.root / "data/systemd/user"
        self.state = self.root / "run/portal-systemd"
        for directory in (self.units, self.data, self.root / "run"):
            directory.mkdir(parents=True)
        self.env = {"HOME": str(self.root), "XDG_RUNTIME_DIR": str(self.root / "run"),
                    "XDG_CONFIG_HOME": str(self.root / "config"), "XDG_DATA_HOME": str(self.root / "data"),
                    "PATH": "/usr/bin:/bin"}
        # The units of the machine running the tests are not part of them.
        self.script = self.root / "systemctl"
        self.script.write_text(re.sub(r'Path\("(/(?:etc|usr)/[^"]*systemd/user)"\)',
                                      lambda match: f'Path("{self.root}{match[1]}")', SCRIPT.read_text()))
        self.addCleanup(self.end_supervisors)

    def end_supervisors(self):
        for file in self.state.glob("*.pid"):
            try:
                os.killpg(int(file.read_text()), signal.SIGKILL)
            except (OSError, ValueError):
                pass

    def ctl(self, *args, **env):
        return subprocess.run([sys.executable, "-I", str(self.script), "--user", *args], env={**self.env, **env},
                              capture_output=True, text=True, timeout=30)

    def unit(self, name, text, directory=None):
        path = (directory or self.units) / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text.replace("@ROOT@", str(self.root)))

    def service(self, name, *lines, unit="", install=""):
        self.unit(name, "\n".join(["[Unit]", unit, "[Service]", *lines, "[Install]", install, ""]))

    def oneshot(self, name, *lines, **sections):
        self.service(name, "Type=oneshot", *lines, **sections)

    def active(self, name):
        return self.ctl("is-active", name).stdout.strip()

    def main_pid(self, name):
        self.assertTrue(eventually(lambda: self.active(name) == "active"))
        return int(self.ctl("show", "-p", "MainPID", "--value", name).stdout)

    def text(self, name):
        path = self.root / name
        return path.read_text() if path.exists() else None


@unittest.skipUnless(sys.platform == "linux", "needs /proc and process groups")
class RealUnits(UnitTestCase):
    def test_stop_ends_every_process_at_once(self):
        self.service("tree.service", "ExecStart=/bin/sh -c 'sleep 60 & echo $! > @ROOT@/child; wait'")
        self.ctl("start", "tree")
        main = self.main_pid("tree")
        self.assertTrue(eventually(lambda: self.text("child")))
        started = time.monotonic()
        self.ctl("stop", "tree")
        self.assertLess(time.monotonic() - started, 3)
        for pid in (main, int(self.text("child"))):
            self.assertTrue(eventually(lambda pid=pid: not Path(f"/proc/{pid}/cwd").exists(), 2))
        self.assertEqual(self.active("tree"), "inactive")

    def test_stop_during_start_pre_starts_nothing(self):
        self.service("pre.service", "ExecStartPre=/bin/sh -c 'touch @ROOT@/pre; exec sleep 60'",
                     "ExecStart=/bin/touch @ROOT@/main")
        self.ctl("start", "pre")
        self.assertTrue(eventually(lambda: self.text("pre") is not None))
        self.ctl("stop", "pre")
        self.assertIsNone(self.text("main"))
        self.assertEqual(self.active("pre"), "inactive")

    def test_missing_programs_and_files_only_fail_their_unit(self):
        wanted = "WantedBy=all.target"
        self.oneshot("a.service", "ExecStart=/no/such", install=wanted)
        self.service("b.service", "EnvironmentFile=/no/such", "ExecStart=/bin/touch @ROOT@/b", install=wanted)
        self.oneshot("c.service", "ExecStart=/bin/touch @ROOT@/c", install="RequiredBy=all.target")
        self.unit("all.target", "[Unit]\n")
        self.ctl("enable", "a", "b", "c")
        self.assertEqual(self.ctl("is-enabled", "c").stdout, "enabled\n")
        self.ctl("start", "all.target")
        self.assertIsNotNone(self.text("c"))
        self.assertTrue(eventually(lambda: self.active("b") == "failed"))
        self.assertIsNone(self.text("b"))
        self.assertEqual(self.ctl("is-failed", "c").returncode, 1)

    def test_oneshot_settings(self):
        (self.root / "env").write_text('A=file\nB="two words"\n')
        self.oneshot("env.service", "EnvironmentFile=@ROOT@/env", "Environment=A=unit", "WorkingDirectory=/usr",
                     "ExecStart=/bin/sh -c 'echo $$A,$$B,$$PWD,$$0 > @ROOT@/env.out' ${A}")
        self.ctl("start", "env")
        self.assertEqual(self.text("env.out"), "file,two words,/usr,file\n")
        self.oneshot("skip.service", "ExecCondition=/bin/false", "ExecStart=/bin/touch @ROOT@/skip")
        self.ctl("start", "skip")
        self.assertIsNone(self.text("skip"))
        self.oneshot("keep.service", "RemainAfterExit=yes", "ExecStart=/bin/sh -c 'echo x >> @ROOT@/keep'",
                     "ExecStop=/bin/touch @ROOT@/undone")
        self.ctl("start", "keep")
        self.ctl("start", "keep")
        self.assertEqual((self.text("keep"), self.active("keep")), ("x\n", "active"))
        self.ctl("stop", "keep")
        self.assertIsNotNone(self.text("undone"))

    def test_reload_and_kill_leave_the_service_running(self):
        self.service("live.service", "ExecStart=/bin/sh -c "
                     "'trap \"echo hit >> @ROOT@/usr1\" USR1; touch @ROOT@/up; while :; do sleep 0.05; done'",
                     "ExecReload=/bin/sh -c 'echo $$1 > @ROOT@/reloaded' sh ${MAINPID}")
        self.ctl("start", "live")
        pid = self.main_pid("live")
        self.assertTrue(eventually(lambda: self.text("up") is not None))
        self.assertEqual(self.ctl("reload", "live").returncode, 0)
        self.assertEqual(self.text("reloaded"), f"{pid}\n")
        self.ctl("kill", "--signal=SIGUSR1", "--kill-whom=main", "live")
        self.assertTrue(eventually(lambda: self.text("usr1") == "hit\n"))
        self.assertEqual(self.main_pid("live"), pid)
        self.ctl("stop", "live")

    def test_restart_policies(self):
        run = "ExecStart=/bin/sh -c 'echo x >> @ROOT@/{0}; exit {1}'"
        self.service("again.service", "Restart=on-success", "RestartSec=50ms", run.format("again", 0))
        self.service("never.service", "Restart=on-failure", "RestartSec=50ms", "RestartPreventExitStatus=7",
                     run.format("never", 7), "ExecStopPost=/bin/touch @ROOT@/after")
        self.service("fine.service", "SuccessExitStatus=5", run.format("fine", 5))
        self.ctl("start", "again", "never", "fine")
        self.assertTrue(eventually(lambda: (self.text("again") or "").count("x") > 1))
        self.assertTrue(eventually(lambda: self.text("after") is not None))
        self.assertTrue(eventually(lambda: self.text("fine") and self.active("fine") == "inactive"))
        time.sleep(0.3)
        self.assertEqual(self.text("never"), "x\n")
        self.assertEqual(self.active("never"), "failed")

    def test_unit_names_paths_and_drop_ins(self):
        self.oneshot("app@.service", "ExecStart=/bin/sh -c 'echo %i > @ROOT@/instance'")
        self.ctl("start", "app@org.example.App.service")
        self.assertEqual(self.text("instance"), "org.example.App\n")
        self.unit("org.example.App.service", "[Service]\nType=oneshot\nExecStart=/bin/sh -c 'echo base > @ROOT@/app'"
                  " \\\n# a comment\n  end\n", self.data)
        self.ctl("start", "org.example.App")
        self.assertEqual(self.text("app"), "base\n")
        override = "[Service]\nExecStart=\nExecStart=/bin/sh -c 'echo {} > @ROOT@/app'\n"
        self.unit("org.example.App.service.d/20.conf", override.format("user"))
        self.unit("org.example.App.service.d/30.conf", override.format("last"), self.data)
        self.ctl("start", "org.example.App")
        self.assertEqual(self.text("app"), "last\n")
        self.unit("org.example.App.service.d/30.conf", override.format("mine"))
        self.ctl("start", "org.example.App")
        self.assertEqual(self.text("app"), "mine\n")
        listed = [line.split()[0] for line in self.ctl("list-unit-files").stdout.splitlines()]
        self.assertEqual(listed, ["app@.service", "org.example.App.service"])
        self.assertEqual(self.ctl("list-unit-files", "--type=target").stdout, "")

    def test_conditions_and_conflicts(self):
        either = "ConditionPathExists=|/no/such\nConditionPathExists=|/usr"
        self.oneshot("either.service", "ExecStart=/bin/touch @ROOT@/either", unit=either)
        self.oneshot("dir.service", "ExecStart=/bin/touch @ROOT@/dir", unit="ConditionPathIsDirectory=/no/such")
        self.ctl("start", "either", "dir")
        self.assertIsNotNone(self.text("either"))
        self.assertIsNone(self.text("dir"))
        self.service("one.service", "ExecStart=/bin/sleep 60")
        self.service("two.service", "ExecStart=/bin/sleep 60", unit="Conflicts=one.service")
        self.ctl("start", "one")
        self.main_pid("one")
        self.ctl("start", "two")
        self.assertEqual(self.active("one"), "inactive")
        self.main_pid("two")
        self.ctl("stop", "two")

    def test_sound_server_is_portals_and_never_started_here(self):
        # Portal's own sound server is already running outside the guest.
        for name in ("pipewire", "pipewire-pulse", "wireplumber"):
            self.service(f"{name}.service", f"ExecStart=/bin/sh -c 'touch @ROOT@/{name}; sleep 60'",
                         install="WantedBy=default.target")
        names = ["wireplumber.service", "pipewire.service", "pipewire-pulse.service"]
        self.ctl("enable", *names)
        for command in ("start", "restart", "try-restart", "stop", "kill"):
            self.assertEqual(self.ctl(command, *names).returncode, 0, command)
        self.ctl("start", "default.target")
        self.assertEqual(self.ctl("is-active", *names).stdout.split(), ["active"] * 3)
        self.assertEqual(self.ctl("show", "-p", "MainPID,SubState", "wireplumber").stdout,
                         "MainPID=0\nSubState=running\n")
        self.assertIn("wireplumber.service loaded active", self.ctl("list-units").stdout)
        self.assertEqual([p for p in ("pipewire", "pipewire-pulse", "wireplumber") if self.text(p) is not None], [])
        self.assertEqual(list(self.state.glob("*.pid")), [])

    def test_services_the_bus_started_are_known_and_restarted(self):
        # Stands in for the bus: the name belongs to the process in "owner".
        bus = self.root / "bin/dbus-send"
        bus.parent.mkdir()
        bus.write_text(f"""#!/bin/sh
case "$*" in *string:org.example.Demo) ;; *) exit 1 ;; esac
pid=$(cat {self.root}/owner) && kill -0 "$pid" 2>/dev/null && echo "   uint32 $pid"
""")
        bus.chmod(0o755)
        self.env["PATH"] = f"{bus.parent}:/usr/bin:/bin"
        self.service("demo.service", "Type=dbus", "BusName=org.example.Demo",
                     "ExecStart=/bin/sh -c 'echo $$$$ > @ROOT@/owner; exec sleep 60'")
        self.assertEqual(self.active("demo"), "inactive")
        first = subprocess.Popen(["sleep", "60"])
        self.addCleanup(first.kill)
        (self.root / "owner").write_text(str(first.pid))
        self.assertEqual(self.main_pid("demo"), first.pid)
        self.ctl("start", "demo")
        self.assertEqual(list(self.state.glob("*.pid")), [], "no second copy")
        # Reaped as the bus would, or the ended process still seems to be there.
        threading.Thread(target=first.wait, daemon=True).start()
        self.ctl("try-restart", "demo")
        self.assertTrue(eventually(lambda: first.poll() is not None))
        self.assertTrue(eventually(lambda: self.text("owner").strip() not in ("", str(first.pid))))
        self.assertEqual(self.active("demo"), "active")
        self.ctl("stop", "dem*")
        self.assertEqual(self.active("demo"), "inactive")

    def test_closed_pipes_end_no_service_unless_asked(self):
        # /proc shows ignored signals as a mask, SIGPIPE being bit 12.
        ignored = "ExecStart=/bin/sh -c 'grep SigIgn /proc/self/status > @ROOT@/%N'"
        for name, setting in (("quiet", ""), ("loud", "IgnoreSIGPIPE=no")):
            self.oneshot(f"{name}.service", ignored, setting)
            self.service(f"{name}-running.service", ignored, setting)
            self.ctl("start", name, f"{name}-running")
            for file in (name, f"{name}-running"):
                self.assertTrue(eventually(lambda: self.text(file)), file)
                mask = int(self.text(file).split()[1], 16)
                self.assertEqual(bool(mask & 1 << 12), name == "quiet", file)
                self.assertFalse(mask & 1 << 24, "SIGXFSZ is not ignored")

    def test_options_take_their_values(self):
        self.assertEqual(self.ctl("-o", "json", "is-active", "none").stdout, "inactive\n")
        self.assertNotIn("10.service", self.ctl("status", "-n", "10", "none").stdout)
        self.ctl("import-environment", SHELL_FUNCTION="() {\nPATH=/wrong\n}", KEPT="1")
        shown = self.ctl("show-environment").stdout.splitlines()
        self.assertIn("KEPT=1", shown)
        self.assertNotIn("PATH=/wrong", shown)


if __name__ == "__main__":
    unittest.main()
