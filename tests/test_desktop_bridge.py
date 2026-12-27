import base64
import importlib.util
from pathlib import Path
import socket
import struct
import tempfile
import unittest
import unittest.mock
import zlib


SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-desktop-bridge.py"
SPEC = importlib.util.spec_from_file_location("desktop_bridge", SOURCE)
BRIDGE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BRIDGE)

PICTURE = b"\x89PNG\r\n\x1a\nrest"


class NotificationTests(unittest.TestCase):
    def make(self, title="Title", body="Body", **hints):
        sent = BRIDGE.notification("App", "", title, body,
                                   {name.replace("_", "-"): value for name, value in hints.items()})
        return sent and sent[0]

    def test_body_markup_becomes_text(self):
        sent = self.make(title="1 < 2 <b>", body='A <b>bold</b> <a href="x">link</a> &amp; 3 < 4<br/>end')
        self.assertEqual(sent["title"], "1 < 2 <b>")
        self.assertEqual(sent["body"], "A bold link & 3 < 4\nend")

    def test_only_notifications_worth_leaving_the_desktop_for(self):
        self.assertIsNotNone(self.make())
        self.assertIsNone(self.make(urgency=0))
        self.assertIsNone(self.make(transient=True))
        self.assertIsNone(self.make(x_canonical_private_synchronous="volume"))
        self.assertIsNone(self.make(title="", body=""))
        self.assertTrue(self.make(urgency=2)["critical"])

    def test_progress(self):
        self.assertEqual(self.make(value=140)["progress"], 100)
        self.assertIsNone(self.make()["progress"])

    def test_picture_files_only(self):
        with tempfile.TemporaryDirectory() as directory:
            picture, other = Path(directory, "a b.png"), Path(directory, "secret")
            picture.write_bytes(PICTURE)
            other.write_bytes(b"text")
            self.assertEqual(BRIDGE.read_image(str(picture)), PICTURE)
            self.assertIsNone(BRIDGE.read_image(str(other)))
            self.assertIsNone(BRIDGE.read_image(directory))
        data = "data:image/png;base64," + base64.b64encode(PICTURE).decode()
        self.assertEqual(BRIDGE.image_from(data), PICTURE)
        self.assertIsNone(BRIDGE.image_from("https://example.org/a.png"))

    def test_raw_picture(self):
        # Two rows of one RGB pixel, padded to four bytes.
        image = BRIDGE.png(1, 2, 4, 3, b"abc\0def")
        self.assertTrue(image.startswith(b"\x89PNG"))
        at = image.index(b"IDAT")
        size, = struct.unpack(">I", image[at - 4:at])
        self.assertEqual(zlib.decompress(image[at + 4:at + 4 + size]), b"\0abc\0def")
        self.assertIsNone(BRIDGE.png(2, 2, 4, 3, b"short"))


class PlayerTests(unittest.TestCase):
    def test_track(self):
        track = BRIDGE.track({
            "PlaybackStatus": "Playing", "CanSeek": True, "CanGoNext": True,
            "Metadata": {"xesam:title": "Song", "xesam:artist": ["One", "Two"], "mpris:length": 61_000_000},
        }, 2_500_000)
        self.assertEqual((track["title"], track["artist"]), ("Song", "One, Two"))
        self.assertEqual((track["position_ms"], track["duration_ms"]), (2500, 61000))
        self.assertTrue(track["can_next"] and track["can_seek"] and track["can_pause"])
        self.assertFalse(track["can_previous"])

    def test_a_player_that_says_nothing(self):
        track = BRIDGE.track({}, -1)
        self.assertEqual((track["status"], track["position_ms"], track["duration_ms"]), ("Stopped", 0, 0))


class LinkTests(unittest.TestCase):
    def test_frames(self):
        ours, theirs = socket.socketpair()
        self.addCleanup(ours.close)
        self.addCleanup(theirs.close)
        link, other = (BRIDGE.Link.__new__(BRIDGE.Link) for _ in range(2))
        link.socket, other.socket = ours, theirs
        link.lock = other.lock = BRIDGE.threading.Lock()
        link.send({"title": "né" * 5000}, PICTURE)
        self.assertEqual(other.receive(), ({"title": "né" * 5000}, PICTURE))
        link.send({})
        self.assertEqual(other.receive(), ({}, b""))
        theirs.close()
        self.assertRaises((EOFError, OSError), link.receive)


class PictureTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.sent = []
        link = unittest.mock.Mock(send=lambda message, picture: self.sent.append(picture))
        self.pictures = BRIDGE.Pictures(link, str(self.directory))

    def copy(self, data, new=True):
        path = self.directory / "copy"
        path.write_bytes(data)
        self.pictures.copied(str(path), new)
        self.assertFalse(path.exists())

    def test_only_new_pictures_that_did_not_come_from_android(self):
        self.copy(PICTURE, new=False)
        self.copy(b"")
        self.assertEqual(self.sent, [])
        self.copy(PICTURE)
        self.assertEqual(self.sent, [PICTURE])
        self.pictures.from_android = BRIDGE.hashlib.sha256(PICTURE).digest()
        self.copy(PICTURE)
        self.assertEqual(self.sent, [PICTURE])

    def test_a_picture_waits_for_the_desktop(self):
        with unittest.mock.patch.object(BRIDGE.subprocess, "Popen") as copy:
            self.pictures.offer(b"not a picture")
            self.pictures.offer(PICTURE)
            copy.assert_not_called()
            self.pictures.give({"WAYLAND_DISPLAY": "wayland-1"}, None)
            self.pictures.give({"WAYLAND_DISPLAY": "wayland-1"}, None)
            copy.assert_called_once()
            self.pictures.offer(PICTURE)
            self.assertEqual(copy.call_count, 2)

    def test_the_desktop_socket(self):
        self.assertIsNone(BRIDGE.desktop_environment(str(self.directory)))
        (self.directory / "wayland-1.lock").touch()
        self.assertIsNone(BRIDGE.desktop_environment(str(self.directory)))
        (self.directory / "wayland-1").touch()
        self.assertEqual(BRIDGE.desktop_environment(str(self.directory))["WAYLAND_DISPLAY"], "wayland-1")


class IncomingFilesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.downloads = Path(directory.name) / "Downloads"
        self.parts = Path(directory.name) / "parts"
        self.files = BRIDGE.IncomingFiles(str(self.downloads), str(self.parts))

    def send(self, number, *pieces, name="a report.pdf"):
        self.files.receive({"id": number, "name": name}, b"")
        for piece in pieces:
            self.files.receive({"id": number}, piece)

    def kept(self):
        return {file.name: file.read_bytes() for file in self.downloads.glob("*")}

    def test_pieces_make_one_file_for_the_app(self):
        self.send(1, b"one ", b"two", name="../a report.pdf")
        self.send(2, b"other")
        self.assertEqual(self.kept(), {})
        self.assertTrue(self.files.address("portal-file:1").endswith("a%20report.pdf"))
        self.assertTrue(self.files.address("portal-file:2").endswith("a%20report%20%282%29.pdf"))
        self.assertEqual(self.kept(), {"a report.pdf": b"one two", "a report (2).pdf": b"other"})
        self.assertEqual(list(self.parts.iterdir()), [])
        self.assertEqual(self.files.address("https://example.com"), "https://example.com")
        self.assertIsNone(self.files.address("portal-file:1"))

    def test_an_empty_file_is_a_file(self):
        self.send(1, name="empty.txt")
        self.assertTrue(self.files.address("portal-file:1").endswith("empty.txt"))
        self.assertEqual(self.kept(), {"empty.txt": b""})

    def test_a_file_that_breaks_off_leaves_nothing(self):
        self.send(1, b"half")
        self.files.receive({"id": 1, "broken": True}, b"")
        self.assertIsNone(self.files.address("portal-file:1"))
        self.assertEqual((self.kept(), list(self.parts.iterdir())), ({}, []))

    def test_the_rest_of_a_file_from_before_this_desktop(self):
        self.send(1, b"half")
        files = self.files = BRIDGE.IncomingFiles(str(self.downloads), str(self.parts))
        self.assertFalse(self.parts.exists())
        files.receive({"id": 1}, b"the other half")
        self.assertIsNone(files.address("portal-file:1"))
        files.receive({"id": 1, "broken": True}, b"")
        self.assertEqual(self.kept(), {})

    def test_a_full_disk(self):
        self.send(1, b"half")
        with unittest.mock.patch("builtins.open", side_effect=OSError), self.assertRaises(OSError):
            self.files.receive({"id": 1}, b"more")
        self.files.receive({"id": 1}, b"even more")
        self.assertIsNone(self.files.address("portal-file:1"))
        with unittest.mock.patch.object(BRIDGE.shutil, "move", side_effect=OSError):
            self.send(2, b"whole")
            self.assertIsNone(self.files.address("portal-file:2"))
        self.assertEqual((self.kept(), list(self.parts.iterdir())), ({}, []))

if __name__ == "__main__":
    unittest.main()
