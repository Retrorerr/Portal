"""Exercise native Caelestia with an isolated workspace and no desktop processes."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ASSETS = Path(__file__).resolve().parents[1] / "assets"


# Windows' System32 bash.exe launches WSL, even when Git supplies sh.
BASH = shutil.which("bash")
if sys.platform == "win32":
    sh = shutil.which("sh")
    BASH = shutil.which("bash", path=str(Path(sh).parent)) if sh else None


@unittest.skipUnless(BASH, "requires bash")
class CaelestiaSetupTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.home = self.root / "home/tester"
        self.profile = self.home / ".config/portal-hypr/caelestia-hypr/hyprland.lua"
        self.choice = self.root / "state/desktop-shell"
        self.choice.parent.mkdir()
        self.choice.write_text("plasma\n")
        (self.root / "state/desktop-user").write_text("tester\n")
        for tool in ("usr/bin/Hyprland", "usr/bin/quickshell", "opt/caelestia-hypr/bin/caelestia"):
            binary = self.root / tool
            binary.parent.mkdir(parents=True, exist_ok=True)
            binary.write_text("#!/bin/sh\n")
            binary.chmod(0o755)
        self.entry = self.root / "opt/caelestia-hypr/quickshell/caelestia/shell.qml"
        self.entry.parent.mkdir(parents=True)
        self.entry.write_text("// native shell\n")
        script = (ASSETS / "portal-setup-caelestia-hypr.sh").read_text()
        self.script = "chown() { :; }\n" + script.replace(
            "/var/lib/localdesktop", "./state"
        ).replace("/home/$user", "./home/$user").replace(
            "prefix=/opt/", "prefix=./opt/"
        ).replace("test -x /usr/bin/", "test -x ./usr/bin/")

    def run_setup(self, check=True):
        return subprocess.run([BASH, "-s"], input=self.script.encode(), cwd=self.root,
                              capture_output=True, check=check, timeout=10)

    def test_native_config_and_personal_edits_survive_switch(self):
        self.run_setup()
        self.assertEqual(self.choice.read_text(), "caelestia-hypr\n")
        profile = self.profile.read_text()
        self.assertIn("quickshell -n -p /opt/caelestia-hypr/quickshell/caelestia", profile)
        self.assertIn("ipc call drawers toggle launcher", profile)
        self.profile.write_text("-- local bindings\n")
        self.choice.write_text("vanilla\n")
        self.run_setup()
        self.assertEqual(self.profile.read_text(), "-- local bindings\n")
        self.assertEqual(self.choice.read_text(), "caelestia-hypr\n")

    def test_idle_actions_default_off_beside_the_kde_ports_settings(self):
        session = (ASSETS / "portal-hyprland-session.sh").read_text(encoding="utf-8")
        script = session.split("<<'PY' || echo 'Portal could not configure Caelestia", 1)[1]
        script = script.split("\n", 1)[1].split("\nPY\n", 1)[0]
        settings = self.root / "shell.json"

        def configure():
            subprocess.run([sys.executable, "-", str(settings)], input=script.encode(), check=True, timeout=10)
            return json.loads(settings.read_text(encoding="utf-8"))

        off = {"timeouts": [], "lockBeforeSleep": False}
        self.assertEqual(configure(), {"general": {"idle": off}})
        settings.write_text('{"bar": {"x": 1}, "general": {"checkUpdates": false}}')
        self.assertEqual(configure(), {"bar": {"x": 1}, "general": {"checkUpdates": False, "idle": off}})
        chosen = {"general": {"idle": {"timeouts": [{"timeout": 60, "idleAction": "lock"}]}}}
        settings.write_text(json.dumps(chosen))
        self.assertEqual(configure(), chosen)

    def test_missing_native_shell_keeps_previous_desktop(self):
        self.entry.unlink()
        self.assertNotEqual(self.run_setup(check=False).returncode, 0)
        self.assertEqual(self.choice.read_text(), "plasma\n")
        self.assertFalse(self.profile.exists())


if __name__ == "__main__":
    unittest.main()
