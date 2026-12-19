"""Exercise the guest setup with an isolated home and stub binaries."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ASSETS = Path(__file__).resolve().parents[1] / "assets"


@unittest.skipUnless(shutil.which("sh"), "requires a POSIX shell")
class VanillaSetupTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.config = self.root / "home/tester/.config/portal-hypr/vanilla"
        self.state = self.root / "state"
        self.state.mkdir()
        (self.state / "desktop-user").write_text("tester\n")
        self.choice = self.state / "desktop-shell"
        self.choice.write_text("plasma\n")
        for tool in ("Hyprland", "waybar", "nwg-drawer", "mako"):
            path = self.root / tool
            path.write_text("#!/bin/sh\n")
            path.chmod(0o755)
        script = (ASSETS / "portal-setup-vanilla.sh").read_text()
        self.script = ("chown() { :; }\n" + script.replace(
            "/var/lib/localdesktop", "./state"
        ).replace("/home/$user", "./home/$user").replace("/usr/bin/$tool", "./$tool"))

    def run_setup(self, check=True):
        return subprocess.run(["sh", "-s"], input=self.script, cwd=self.root,
                              text=True, capture_output=True, check=check, timeout=10)

    def test_switch_and_repair_preserve_user_configs(self):
        self.run_setup()
        self.assertEqual(self.choice.read_text(), "vanilla\n")
        bar = json.loads((self.config / "waybar.json").read_text())
        self.assertIn("custom/apps", bar["modules-left"])
        self.assertIn("launcher", bar["custom/apps"]["on-click"])
        self.assertIn("nwg-drawer", (self.config / "launcher").read_text())
        (self.config / "hyprland.lua").write_text("-- customized\n")
        (self.config / "style.css").unlink()
        self.run_setup()
        self.assertTrue((self.config / "style.css").is_file())
        self.assertEqual((self.config / "hyprland.lua").read_text(), "-- customized\n")

    def test_missing_launcher_keeps_previous_desktop(self):
        (self.root / "nwg-drawer").unlink()
        self.assertNotEqual(self.run_setup(check=False).returncode, 0)
        self.assertEqual(self.choice.read_text(), "plasma\n")


if __name__ == "__main__":
    unittest.main()
