import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "assets" / "portal-setup-caelestia.sh"

APPLETSRC = """[ActionPlugins][0]
RightButton;NoModifier=org.kde.contextmenu

[Containments][1]
activityId=a
formfactor=0
plugin=org.kde.plasma.folder
wallpaperplugin=org.kde.image

[Containments][1][Applets][5]
plugin=org.kde.plasma.folder

[Containments][2]
formfactor=2
plugin=org.kde.panel
"""


def layout_block():
    text = SCRIPT.read_text(encoding="utf-8")
    start = text.index("import json, os, re, sys")
    end = text.index("\nEOF\n", start)
    return text[start:end] + "\n"


class CaelestiaKdeLayoutTest(unittest.TestCase):
    def run_block(self, shell_config=None):
        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp)
            appletsrc = config / "plasma-org.kde.plasma.desktop-appletsrc"
            appletsrc.write_text(APPLETSRC, encoding="utf-8")
            shell_json = config / "shell.json"
            if shell_config is not None:
                shell_json.write_text(json.dumps(shell_config), encoding="utf-8")
            subprocess.run(
                [sys.executable, "-I", "-", str(config), str(shell_json)],
                input=layout_block(), text=True, check=True,
            )
            return appletsrc.read_text(encoding="utf-8")

    def test_desktop_containment_matches_caelestia_desktop_mode(self):
        result = self.run_block()
        self.assertIn("[Containments][1]\nactivityId=a\nformfactor=0\nplugin=org.kde.desktopcontainment\n", result)
        self.assertIn("[Containments][1][Applets][5]\nplugin=org.kde.plasma.folder\n", result)
        self.assertIn("formfactor=2\nplugin=org.kde.panel\n", result)

    def test_folder_mode_is_left_alone(self):
        result = self.run_block({"background": {"disableQuickshellDesktop": True}})
        self.assertEqual(result, APPLETSRC)


if __name__ == "__main__":
    unittest.main()
