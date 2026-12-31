import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-wallpaper.py"
SPEC = importlib.util.spec_from_file_location("portal_wallpaper", SOURCE)
wallpaper = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(wallpaper)

LAYOUT = """[ActionPlugins][0]
RightButton;NoModifier=org.kde.contextmenu

[Containments][1]
lastScreen=1
plugin=org.kde.plasma.folder
wallpaperplugin=org.kde.image

[Containments][1][Wallpaper][org.kde.image][General]
Image=file:///other.png

[Containments][7]
lastScreen=0
plugin=org.kde.plasma.folder
wallpaperplugin=%s

[Containments][7][Wallpaper][org.kde.image][General]
Image=%s
"""


class WallpaperTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.home = self.root / "home/desktop"
        self.picture = self.put(self.home / "Pictures/one two.png", "picture")
        self.wallpaper = wallpaper.Wallpaper(str(self.home), "eDP-1", str(self.root))

    def put(self, path, content):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def use(self, shell):
        self.put(self.root / "var/lib/localdesktop/desktop-shell", shell + "\n")

    def found(self, width=3392, height=2400):
        path = self.wallpaper.path(width, height)
        return path and Path(path)

    def test_plasma_reads_the_first_screens_picture(self):
        address = "file://" + self.picture.as_posix().replace(" ", "%20")
        self.put(self.home / ".config/plasma-org.kde.plasma.desktop-appletsrc", LAYOUT % ("org.kde.image", address))
        self.assertEqual(self.found(), self.picture)
        self.put(self.home / ".config/plasma-org.kde.plasma.desktop-appletsrc", LAYOUT % ("org.kde.color", address))
        self.assertIsNone(self.found())

    def test_plasmas_own_wallpaper_suits_the_screen_and_colours(self):
        package = self.root / "usr/share/wallpapers/Next/contents"
        for folder in ("images", "images_dark"):
            for size in ("1440x2960", "5120x2880", "7680x2160"):
                self.put(package / folder / f"{size}.png", folder)
        self.assertEqual(self.found(), package / "images/5120x2880.png")
        self.put(self.home / ".config/kdeglobals", "[Colors:Window]\nBackgroundNormal=32,35,38\n")
        self.assertEqual(self.found(1080, 2400), package / "images_dark/1440x2960.png")

    def test_each_shells_own_choice(self):
        path = self.picture.as_posix()
        chosen = {
            "caelestia": (".local/state/caelestia/wallpaper/path.txt", path + "\n"),
            "noctalia": (".local/state/noctalia/settings.toml", f'[wallpaper.default]\npath = "{path}"\n'),
            "dms": (".local/state/dms/session.json", json.dumps({"wallpaperPath": path})),
            "illogical-impulse": (".config/illogical-impulse/config.json",
                                  json.dumps({"background": {"wallpaperPath": "/a.mp4", "thumbnailPath": path}})),
            "ambxst": (".cache/ambxst/wallpapers.json", json.dumps({"currentWall": path})),
            "nextkde": (".local/state/quickshell/by-shell/x/wallpaper.ini", f"[Wallpaper]\nimage=file://{path}\n"),
        }
        for shell, (file, content) in chosen.items():
            with self.subTest(shell):
                self.use(shell)
                self.put(self.home / file, content)
                self.assertEqual(self.found(), self.picture)

    def test_without_a_picture_there_is_none(self):
        for shell in ("plasma", "nextkde", "caelestia", "noctalia", "dms", "illogical-impulse", "ambxst", "vanilla", "console"):
            with self.subTest(shell):
                self.use(shell)
                self.assertIsNone(self.found())
        self.use("dms")
        for broken in ("{", "[]", '{"wallpaperPath": "#112233"}'):
            self.put(self.home / ".local/state/dms/session.json", broken)
            self.assertIsNone(self.found())

    def test_a_picture_is_sent_once(self):
        self.use("caelestia")
        self.put(self.home / ".local/state/caelestia/wallpaper/path.txt", str(self.picture))
        screen = {"width": 3392, "height": 2400}
        message, picture = self.wallpaper.answer(screen)
        self.assertEqual(picture, b"picture")
        self.assertIsNone(self.wallpaper.answer({**screen, "have": message["key"]}))
        self.assertIsNotNone(self.wallpaper.answer({"width": 2400, "height": 3392, "have": message["key"]}))


if __name__ == "__main__":
    unittest.main()
