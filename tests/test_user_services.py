import importlib.util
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
