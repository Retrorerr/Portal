"""Exercise the input-method choice helper and the scripts that follow it."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ASSETS = Path(__file__).resolve().parents[1] / "assets"
HELPER = (ASSETS / "portal-input-method-choice.sh").as_posix()


class InputMethodChoiceTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)
        (self.home / ".config").mkdir()

    def desktop_file(self, name, text="[Desktop Entry]\nExec=/usr/bin/im\n"):
        path = self.home / name
        path.write_text(text, newline="\n")
        return path

    def run_helper(self, command):
        # The shell's own $HOME, so paths are absolute on Windows hosts too.
        script = 'cd "$1" && HOME=$(pwd) && unset XDG_CONFIG_HOME && . "$2" && ' + command
        return subprocess.run(
            ["bash", "-c", script, "choice-test", self.home.as_posix(), HELPER],
            env=dict(os.environ), capture_output=True, text=True,
        )

    def choice(self, kwinrc):
        if kwinrc is not None:
            (self.home / ".config/kwinrc").write_text(kwinrc, newline="\n")
        result = self.run_helper("portal_input_method_choice")
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.strip().rsplit("/", 1)[-1]

    def test_portal_stays_the_default(self):
        self.desktop_file("portal-ime.desktop")
        for kwinrc in (
            None,
            "",
            "[Wayland]\nVirtualKeyboardMode=1\n",
            "[Wayland]\nInputMethod=\n",
            "[Wayland]\nInputMethod[$e]=$HOME/portal-ime.desktop\n",
        ):
            with self.subTest(kwinrc=kwinrc):
                self.assertEqual(self.choice(kwinrc), "")

    def test_an_installed_choice_is_followed(self):
        self.desktop_file("other.desktop")
        for kwinrc in (
            "[Wayland]\nInputMethod[$e]=$HOME/other.desktop\n",
            "[Desktops]\nNumber=1\n\n[Wayland]\nInputMethod=$HOME/other.desktop",
        ):
            with self.subTest(kwinrc=kwinrc):
                self.assertEqual(self.choice(kwinrc), "other.desktop")

    def test_an_unusable_choice_or_another_group_falls_back_to_portal(self):
        self.desktop_file("other.desktop")
        self.desktop_file("empty.desktop", "[Desktop Entry]\nName=Empty\n")
        for kwinrc in (
            "[Wayland]\nInputMethod=$HOME/removed.desktop\n",
            "[Wayland]\nInputMethod=$HOME/empty.desktop\n",
            "[Wayland]\nInputMethod=other.desktop\n",
            "[Other]\nInputMethod=$HOME/other.desktop\n",
        ):
            with self.subTest(kwinrc=kwinrc):
                self.assertEqual(self.choice(kwinrc), "")

    def test_ibus_counts_as_served_only_by_a_live_process(self):
        address = ".config/ibus/bus/machine-unix-wayland-0"
        (self.home / address).parent.mkdir(parents=True)
        serve = f'echo "IBUS_DAEMON_PID=$PID" > {address}; portal_ibus_is_served'
        self.assertNotEqual(self.run_helper("portal_ibus_is_served").returncode, 0)
        self.assertEqual(self.run_helper(f"PID=$$; {serve}").returncode, 0)
        self.assertNotEqual(
            self.run_helper(f"true & PID=$!; wait $PID; {serve}").returncode, 0
        )

    def test_kwin_and_ibus_ask_before_taking_over(self):
        wrapper = (ASSETS / "localdesktop-kwin-wrapper-v2.sh").read_text(encoding="utf-8")
        self.assertEqual(wrapper.count("--inputmethod /usr"), 1)
        self.assertEqual(wrapper.count('"${input_method_args[@]}"'), 3)
        starter = (ASSETS / "portal-ibus-lazy.sh").read_text(encoding="utf-8")
        self.assertLess(starter.index("portal_ibus_is_served"), starter.index("ibus-daemon -r"))


if __name__ == "__main__":
    unittest.main()
