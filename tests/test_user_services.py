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
                patch.object(services, "read_pid", return_value=123):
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
        for args in (["restart", "demo"], ["--host=remote", "daemon-reload"],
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
