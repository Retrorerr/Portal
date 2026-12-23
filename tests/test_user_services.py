import importlib.util
import io
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


script = Path(__file__).resolve().parents[1] / "assets" / "portal-systemctl.py"
spec = importlib.util.spec_from_file_location("user_services", script)
services = importlib.util.module_from_spec(spec)
with patch.dict(os.environ, XDG_RUNTIME_DIR="/run/user/1000"):
    spec.loader.exec_module(services)


class UserServices(unittest.TestCase):
    def test_show_consumes_separate_property_arguments(self):
        with patch.object(services, "status_of", return_value="active"), \
                patch.object(services, "parse_unit", return_value=None), \
                patch.object(services, "is_enabled", return_value=None), \
                patch.object(services, "main_pid", return_value=123):
            for flags in (["-p", "ActiveState", "--value"], ["--property=ActiveState", "--value"],
                          ["-pActiveState", "--value"], ["-P", "ActiveState"], ["-PActiveState"]):
                with patch("sys.stdout", new_callable=io.StringIO) as out:
                    self.assertEqual(services.user_main(["show", *flags, "demo.service"]), 0)
                    self.assertEqual(out.getvalue(), "active\n")
            with patch("sys.stdout", new_callable=io.StringIO) as out:
                services.user_main(["show", "demo", "-p", "Id,MainPID", "--property", "ActiveState"])
                self.assertEqual(out.getvalue(), "Id=demo.service\nMainPID=123\nActiveState=active\n")

    def test_failed_list_filters_user_units(self):
        with tempfile.TemporaryDirectory() as work, patch.object(services, "STATE", Path(work)):
            services.set_status("a.service", "failed")
            services.set_status("b.service", "inactive")
            for flags in (["--failed"], ["list-units", "--state", "failed"], ["--state=failed"]):
                with patch("sys.stdout", new_callable=io.StringIO) as out:
                    self.assertEqual(services.user_main(flags), 0)
                    self.assertEqual(out.getvalue(), "a.service loaded failed\n")

    @patch.object(services.os, "execv")
    @patch.object(services.os, "geteuid", create=True, return_value=0)
    @patch.object(Path, "is_socket", return_value=True)
    @patch.object(Path, "is_dir", return_value=False)
    def test_only_local_offline_manager_reload_uses_the_system_bus(self, booted, bus, uid, execute):
        services.system_main(["--system", "-q", "daemon-reload"])
        self.assertEqual(execute.call_args.args[0], "/usr/bin/busctl")
        self.assertEqual(execute.call_args.args[1][-1], "ReloadConfig")
        for args in (["list-jobs"], ["--host=remote", "daemon-reload"],
                     ["--root=/tmp/image", "daemon-reload"], ["daemon-reload", "extra"]):
            services.system_main(args)
            execute.assert_called_with(services.REAL, [services.REAL, *args])
        for booted.return_value, bus.return_value, uid.return_value in (
                (True, True, 0), (False, False, 0), (False, True, 1000)):
            services.system_main(["daemon-reload"])
            execute.assert_called_with(services.REAL, [services.REAL, "daemon-reload"])

    def test_manager_is_the_process_that_launches_the_service(self):
        env = services.service_env({}, "example.service", {"MANAGERPID": "1"})
        self.assertEqual(env["MANAGERPID"], str(os.getpid()))

    @patch.object(services.shutil, "which", return_value="/bin/demo")
    def test_autostart_filters_and_arguments(self, which):
        env = {"XDG_CURRENT_DESKTOP": "Example:Other", "PATH": "/bin"}
        entry = {"Exec": 'demo "two words" %% %U', "OnlyShowIn": "Other;"}
        self.assertEqual(services.autostart_argv(entry, env), ["demo", "two words", "%"])
        which.assert_called_once_with("demo", path="/bin")
        for key, value in [("OnlyShowIn", "Else;"), ("NotShowIn", "Example;"),
                           ("Hidden", "true"), ("X-systemd-skip", "true"),
                           ("X-GNOME-Autostart-enabled", "false"), ("Exec", '"')]:
            self.assertIsNone(services.autostart_argv(dict(entry, **{key: value}), env))
        which.return_value = None
        self.assertIsNone(services.autostart_argv(dict(entry, TryExec="missing"), env))
        self.assertEqual(which.call_args.args[0], "missing")

    @patch.object(services.subprocess, "Popen")
    @patch.object(services.shutil, "which", return_value="/bin/demo")
    def test_user_entries_shadow_system_entries_and_start_once(self, which, launch):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            user, system = root / "user", root / "system"
            for directory in (user, system):
                (directory / "autostart").mkdir(parents=True)
            (user / "autostart/a.desktop").write_text("[Desktop Entry]\nHidden=true\n")
            for name in ("a", "b"):
                (system / f"autostart/{name}.desktop").write_text(f"[Desktop Entry]\nExec=demo {name}\n")
            env = {"XDG_CONFIG_HOME": str(user), "XDG_CONFIG_DIRS": str(system)}
            with patch.object(services, "STATE", root / "state"), patch.object(services, "manager_env", return_value=env):
                services.run_autostart()
                services.run_autostart()
            launch.assert_called_once()
            self.assertEqual(launch.call_args.args[0], ["demo", "b"])

    def test_timespan_and_memory_condition_parsing(self):
        self.assertAlmostEqual(services.parse_timespan("500ms"), 0.5)
        self.assertAlmostEqual(services.parse_timespan("250usec"), 0.00025)
        self.assertAlmostEqual(services.parse_timespan("2s"), 2.0)
        self.assertAlmostEqual(services.parse_timespan("1min 30s"), 90.0)
        self.assertAlmostEqual(services.parse_timespan("1.5h"), 5400.0)
        self.assertAlmostEqual(services.parse_timespan("bad", default=0.25), 0.25)

        gib = 1024 ** 3
        self.assertTrue(services.memory_condition_holds(">=5G", total=8 * gib))
        self.assertFalse(services.memory_condition_holds(">=5G", total=4 * gib))
        self.assertTrue(services.memory_condition_holds("<4G", total=3 * gib))
        self.assertTrue(services.memory_condition_holds("=2048M", total=2 * gib))

    def test_masked_units_shadow_system_units_and_refuse_start(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            user_dir = root / "user"
            sys_dir = root / "sys"
            state_dir = root / "state"
            sys_dir.mkdir()
            (sys_dir / "demo.service").write_text(
                "[Unit]\nDescription=Demo\n[Service]\nType=oneshot\nExecStart=/bin/true\n[Install]\nWantedBy=graphical-session.target\n"
            )
            with patch.object(services, "CONFIG", user_dir), \
                    patch.object(services, "SEARCH", [user_dir, sys_dir]), \
                    patch.object(services, "STATE", state_dir):
                self.assertEqual(services.user_main(["mask", "demo.service"]), 0)
                self.assertTrue(services.is_masked("demo.service"))
                self.assertIsNone(services.parse_unit("demo.service"))
                self.assertEqual(services.user_main(["start", "demo.service"]), 1)
                self.assertEqual(services.user_main(["enable", "demo.service"]), 1)
                with patch("sys.stdout", new_callable=io.StringIO) as out:
                    self.assertEqual(services.user_main(["is-enabled", "demo.service"]), 1)
                    self.assertEqual(out.getvalue().strip(), "masked")
                with patch("sys.stdout", new_callable=io.StringIO) as out:
                    self.assertEqual(services.user_main(["show", "-p", "LoadState,UnitFileState", "demo.service"]), 0)
                    self.assertEqual(out.getvalue(), "LoadState=masked\nUnitFileState=masked\n")
                self.assertEqual(services.user_main(["unmask", "demo.service"]), 0)
                self.assertFalse(services.is_masked("demo.service"))
                self.assertIsNotNone(services.parse_unit("demo.service"))

    def test_stale_pid_reports_failed_and_list_units_matches_substate(self):
        with tempfile.TemporaryDirectory() as work, patch.object(services, "STATE", Path(work)), \
                patch.object(services, "SEARCH", [Path(work)]):
            # Dead supervisor PID with stale active state -> failed.
            services.set_status("crashed.service", "active")
            services.state_path("crashed.service", "pid").write_text("999999999\n")
            self.assertEqual(services.status_of("crashed.service"), "failed")

            # Active running service (current process PID) matches --state=running.
            services.set_status("live.service", "active")
            services.state_path("live.service", "pid").write_text(f"{os.getpid()}\n")
            # Active target (no PID) has SubState=active, not running.
            services.set_status("graphical-session.target", "active")
            self.assertEqual(services.status_of("graphical-session.target"), "active")

            with patch("sys.stdout", new_callable=io.StringIO) as out:
                self.assertEqual(services.user_main(["list-units", "--state=running"]), 0)
                self.assertEqual(out.getvalue(), "live.service loaded active\n")

            with patch("sys.stdout", new_callable=io.StringIO) as out:
                self.assertEqual(services.user_main(["--failed"]), 0)
                self.assertEqual(out.getvalue(), "crashed.service loaded failed\n")

    def test_supervise_runs_exec_start_post_while_child_runs(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            unit_dir = root / "units"
            state_dir = root / "state"
            unit_dir.mkdir()
            marker = root / "post-saw-live"
            # Main process stays alive until ExecStartPost creates the marker.
            (unit_dir / "post.service").write_text(
                f"[Service]\nType=simple\n"
                f"ExecStart=/bin/sh -c 'i=0; while [ ! -e {marker} ] && [ $i -lt 50 ]; do sleep 0.05; i=$((i+1)); done; [ -e {marker} ]'\n"
                f"ExecStartPost=/bin/sh -c 'touch {marker}'\n"
                f"StandardOutput=null\nStandardError=null\n"
            )
            with patch.object(services, "SEARCH", [unit_dir]), \
                    patch.object(services, "STATE", state_dir), \
                    patch.object(services, "HOME", root):
                rc = services.supervise("post.service")
                self.assertEqual(rc, 0)
                self.assertTrue(marker.exists())
                self.assertEqual(services.status_of("post.service"), "inactive")
