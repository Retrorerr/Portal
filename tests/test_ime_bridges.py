"""The guest input-method bridges: what they report about the focused field, and the order of what they send."""
import base64
import os
import runpy
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

ASSETS = Path(__file__).resolve().parents[1] / "assets"
BRIDGE = ASSETS / "portal-ime-bridge.py"
ENGINE = ASSETS / "portal-ibus-engine.py"
CONTEXT = 0xFF000000  # Ids a compositor makes start here.
# Runs the bridge with its FIFOs in the test's own directory.
RUNNER = """
import runpy, sys
scope = runpy.run_path(sys.argv[1])
names = scope["main"].__globals__
for name in ("EVENTS_FIFO", "COMMANDS_FIFO", "LEGACY_FIFO"):
    names[name] = sys.argv[2] + "/" + name
names["main"]()
"""


def b64(text):
    return base64.b64encode(text.encode()).decode()


class Translation(unittest.TestCase):
    def setUp(self):
        self.bridge = runpy.run_path(str(BRIDGE))
        self.engine = runpy.run_path(str(ENGINE))

    def test_purposes_are_numbered_differently(self):
        kind, v1, v3 = (self.bridge[n] for n in ("field_kind", "KINDS_V1", "KINDS_V3"))
        for purpose, one, three in ((0, "text", "text"), (1, "text", "text"), (3, "number", "number"),
                                    (4, "phone", "phone"), (5, "url", "url"), (6, "email", "email"),
                                    (7, "name", "name"), (8, "password", "password"),
                                    (9, "number", "password"), (12, "terminal", "number"),
                                    (13, "text", "terminal"), (99, "text", "text")):
            self.assertEqual((kind(purpose, v1), kind(purpose, v3)), (one, three), purpose)
        self.assertEqual(self.engine["field_kind"](10), "terminal")
        self.assertEqual(self.engine["field_kind"](9), "password")

    def test_flags(self):
        flags = self.bridge["field_flags"]
        self.assertEqual(flags(0), "")
        self.assertEqual(flags(0x7), "")
        self.assertEqual(flags(0x4), "")  # Chromium's ordinary text area
        self.assertEqual(flags(0x1), "nocaps")
        self.assertEqual(flags(0x8), "nocaps")
        self.assertEqual(flags(0x207), "multiline")
        self.assertEqual(flags(0x10), "uppercase")
        self.assertEqual(flags(0x20), "titlecase")
        flags = self.engine["field_flags"]
        self.assertEqual(flags(0), "")
        self.assertEqual(flags(1 << 1), "nocorrect")
        self.assertEqual(flags(1 << 3 | 1 << 4 | 1 << 5), "nocaps,uppercase,titlecase")

    def test_private_fields(self):
        private, v3 = self.bridge["is_private"], self.bridge["KINDS_V3"]
        self.assertTrue(private(0x40, 0, v3) and private(0x80, 0, v3) and private(0, 9, v3))
        self.assertFalse(private(0x20, 0, v3) or private(0x10, 0, v3))
        private = self.engine["is_private"]
        self.assertTrue(private(8, 0) and private(9, 0) and private(0, 1 << 11))
        self.assertFalse(private(0, 1 << 6))

    def test_text_around_the_caret(self):
        around = self.bridge["text_around"]
        raw = "né🦀x中".encode()
        self.assertEqual(around(raw, 3, 3), (False, "né", "🦀x中"))
        self.assertEqual(around(raw, 7, 3), (True, "né", "x中"))
        self.assertEqual(around(raw, 5, 5), (False, "né", "x中"))  # inside a character
        self.assertEqual(around(b"ab", 99, 99), (False, "ab", ""))
        long = "🦀" * 500
        selected, before, after = around(long.encode(), 2000, 2000)
        self.assertFalse(selected)
        self.assertEqual((len(before), len(after)), (240, 0))
        self.assertEqual(len(around(long.encode(), 0, 0)[2]), 80)
        self.assertLess(len(f"AROUND:wayland:{2**64}:0:{b64('🦀' * 240)}:{b64('🦀' * 80)}\n"), 4096)

        around = self.engine["text_around"]
        self.assertEqual(around("né🦀x中", 2, 2), (False, "né", "🦀x中"))
        self.assertEqual(around("né🦀x中", 1, 3), (True, "n", "x中"))
        self.assertEqual(self.engine["around_fields"]("ab", 1, 1), f"0:{b64('a')}:{b64('b')}")
        self.assertEqual(self.engine["around_fields"]("\ud800a", 2, 2), f"0:{b64('a')}:")


class Compositor:
    """The other end of the bridge's Wayland connection."""

    def __init__(self, sock):
        self.sock = sock
        self.buf = b""
        sock.settimeout(5)

    def send(self, *messages):
        self.sock.sendall(b"".join(messages))

    def request(self):
        """(object, opcode, body) of the next request."""
        while len(self.buf) < 8 or len(self.buf) < struct.unpack("<I", self.buf[4:8])[0] >> 16:
            data = self.sock.recv(4096)
            if not data:
                raise EOFError
            self.buf += data
        obj, head = struct.unpack("<II", self.buf[:8])
        body, self.buf = self.buf[8:head >> 16], self.buf[head >> 16:]
        return obj, head & 0xFFFF, body

    def expect(self, obj, opcode):
        got = self.request()
        assert got[:2] == (obj, opcode), f"{got} instead of {(obj, opcode)}"
        return got[2]


def event(obj, opcode, body=b""):
    return struct.pack("<II", obj, (8 + len(body)) << 16 | opcode) + body


def string(text):
    raw = text.encode() + b"\0"
    return struct.pack("<I", len(raw)) + raw + b"\0" * (-len(raw) % 4)


def wl_global(name, interface):
    return event(2, 0, struct.pack("<I", name) + string(interface) + struct.pack("<I", 1))


def surrounding(text, cursor, anchor=None):
    return string(text) + struct.pack("<II", cursor, cursor if anchor is None else anchor)


def pair(a, b):
    return struct.pack("<II", a, b)


def one(a):
    return struct.pack("<I", a)


@unittest.skipUnless(hasattr(os, "mkfifo") and hasattr(socket, "AF_UNIX"), "needs FIFOs and Unix sockets")
class Bridge(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.TemporaryDirectory()
        self.addCleanup(self.work.cleanup)
        for name in ("EVENTS_FIFO", "COMMANDS_FIFO", "LEGACY_FIFO"):
            os.mkfifo(f"{self.work.name}/{name}")
        self.events = os.open(f"{self.work.name}/EVENTS_FIFO", os.O_RDWR | os.O_NONBLOCK)
        self.commands = os.open(f"{self.work.name}/COMMANDS_FIFO", os.O_RDWR | os.O_NONBLOCK)
        self.addCleanup(os.close, self.events)
        self.addCleanup(os.close, self.commands)
        self.lines = []
        self.partial = b""

    def start(self, env, fds=()):
        env = {k: v for k, v in {**os.environ, **env}.items() if v is not None}
        process = subprocess.Popen([sys.executable, "-c", RUNNER, str(BRIDGE), self.work.name],
                                   env=env, pass_fds=fds, stderr=subprocess.PIPE)
        self.addCleanup(process.stderr.close)
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)

    def line(self, timeout=5):
        if not self.lines:
            if not select.select([self.events], [], [], timeout)[0]:
                return None
            data = self.partial + os.read(self.events, 65536)
            *lines, self.partial = data.split(b"\n")
            self.lines = [line.decode() for line in lines]
        return self.lines.pop(0)

    def nothing_more(self):
        self.assertIsNone(self.line(0.2))

    def activated(self):
        kind, source, token, private = self.line().split(":")
        self.assertEqual((kind, source, private), ("ACTIVATE", "wayland", "0"))
        return token

    def command(self, token, *lines):
        os.write(self.commands, "".join(f"@{token}:{line}\n" for line in lines).encode())

    def start_v1(self):
        ours, theirs = socket.socketpair()
        self.addCleanup(ours.close)
        self.start({"WAYLAND_SOCKET": str(theirs.fileno())}, (theirs.fileno(),))
        theirs.close()
        kwin = Compositor(ours)
        kwin.expect(1, 1)
        kwin.expect(1, 0)
        kwin.send(wl_global(1, "zwp_input_method_v1"), event(3, 0, one(1)), event(1, 1, one(3)))
        kwin.expect(2, 0)
        return kwin

    def test_v1_reports_the_field(self):
        kwin = self.start_v1()
        # KWin's order: the text comes before the content type.
        kwin.send(event(4, 0, one(CONTEXT)), event(CONTEXT, 0, surrounding("né x", 3)),
                  event(CONTEXT, 2, pair(0x207, 0)), event(CONTEXT, 4, one(1)))
        token = self.activated()
        self.assertEqual(self.line(), f"PRIVATE:wayland:{token}:0")
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:text:multiline")
        around = f"AROUND:wayland:{token}:0:{b64('né')}:{b64(' x')}"
        self.assertEqual(self.line(), around)
        # An identical report says nothing new; a changed one does.
        kwin.send(event(CONTEXT, 0, surrounding("né x", 3)), event(CONTEXT, 0, surrounding("né x", 0, 3)))
        self.assertEqual(self.line(), f"AROUND:wayland:{token}:1::{b64(' x')}")
        # A reset may be the start of a password field in the same context.
        kwin.send(event(CONTEXT, 1), event(CONTEXT, 0, surrounding("secret", 6)))
        self.assertEqual(self.line(), f"RESET:wayland:{token}")
        kwin.send(event(CONTEXT, 2, pair(0xC0, 8)))
        self.assertEqual(self.line(), f"PRIVATE:wayland:{token}:1")
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:password:")
        kwin.send(event(CONTEXT, 0, surrounding("secrets", 7)))
        self.nothing_more()
        kwin.send(event(4, 1, one(CONTEXT)))
        self.assertEqual(self.line(), f"DEACTIVATE:wayland:{token}:0")

    def test_v1_text_after_a_reset_needs_no_content_type(self):
        kwin = self.start_v1()
        kwin.send(event(4, 0, one(CONTEXT)), event(CONTEXT, 2, pair(0, 12)))
        token = self.activated()
        self.line()
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:terminal:")
        kwin.send(event(CONTEXT, 1), event(CONTEXT, 0, surrounding("a", 1)))
        self.assertEqual(self.line(), f"RESET:wayland:{token}")
        self.assertEqual(self.line(), f"AROUND:wayland:{token}:0:{b64('a')}:")

    def test_v1_without_a_content_type_is_text(self):
        kwin = self.start_v1()
        kwin.send(event(4, 0, one(CONTEXT)))
        token = self.activated()
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:text:")

    def test_v1_order_and_sync(self):
        kwin = self.start_v1()
        kwin.send(event(4, 0, one(CONTEXT)), event(CONTEXT, 4, one(7)))
        token = self.activated()
        self.line()
        self.command(token, "DELETE:1", f"COMMIT:{b64('the')}", "SYNC:41", "SYNC:42", "SYNC:x")
        press, release = kwin.expect(CONTEXT, 8), kwin.expect(CONTEXT, 8)
        pressed = time.monotonic()
        self.assertEqual(struct.unpack("<IIIII", press)[2:4], (0xFF08, 1))
        self.assertEqual(struct.unpack("<IIIII", release)[2:4], (0xFF08, 0))
        self.assertEqual(kwin.expect(CONTEXT, 1), one(7) + string("the"))
        self.assertGreater(time.monotonic() - pressed, 0.04)  # Qt applies a close key late.
        self.assertEqual(kwin.expect(1, 0), one(5))
        self.nothing_more()  # not before the compositor answers
        kwin.send(event(5, 0, one(0)), event(1, 1, one(5)))
        self.assertEqual(self.line(), f"SYNCED:wayland:{token}:41")
        self.assertEqual(kwin.expect(1, 0), one(5))
        kwin.send(event(5, 0, one(0)), event(1, 1, one(5)))
        self.assertEqual(self.line(), f"SYNCED:wayland:{token}:42")
        self.command("1", "SYNC:43")  # another field's
        self.nothing_more()

    def test_v2_field_order_and_sync(self):
        listener = socket.socket(socket.AF_UNIX)
        self.addCleanup(listener.close)
        listener.bind(f"{self.work.name}/wayland-1")
        listener.listen(1)
        listener.settimeout(5)
        events = socket.socket(socket.AF_UNIX)
        self.addCleanup(events.close)
        os.makedirs(f"{self.work.name}/hypr/one")
        events.bind(f"{self.work.name}/hypr/one/.socket2.sock")
        events.listen(1)
        events.settimeout(5)
        self.start({"WAYLAND_SOCKET": None, "WAYLAND_DISPLAY": "wayland-1", "HYPRLAND_INSTANCE_SIGNATURE": "one",
                    "XDG_RUNTIME_DIR": self.work.name, "PORTAL_IME_READY_FILE": ""})
        ours, _ = listener.accept()
        self.addCleanup(ours.close)
        hypr = Compositor(ours)
        hypr.expect(1, 1)
        hypr.expect(1, 0)
        hypr.send(wl_global(1, "wl_seat"), wl_global(2, "zwp_input_method_manager_v2"),
                  wl_global(3, "zwp_virtual_keyboard_manager_v1"), event(3, 0, one(1)), event(1, 1, one(3)))
        for request in ((2, 0), (2, 0), (5, 0), (2, 0), (7, 0), (8, 0)):
            hypr.expect(*request)
        self.assertEqual(hypr.expect(1, 0), one(9))
        hypr.send(event(9, 0, one(1)), event(1, 1, one(9)))

        # Titlecase (0x20) is not private.
        hypr.send(event(6, 0), event(6, 2, surrounding("né x", 3)), event(6, 4, pair(0x20, 0)))
        self.nothing_more()  # nothing counts before "done"
        hypr.send(event(6, 5))
        token = self.activated()
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:text:titlecase")
        self.assertEqual(self.line(), f"AROUND:wayland:{token}:0:{b64('né')}:{b64(' x')}")
        hypr.send(event(6, 2, surrounding("né x", 3)), event(6, 5))
        self.nothing_more()

        self.command(token, f"COMMIT:{b64('a')}", "SYNC:5", "DELETE:1")
        self.assertEqual(hypr.expect(8, 2), bytes(16))  # the user is there
        self.assertEqual(hypr.expect(6, 0), string("a"))
        hypr.expect(6, 3)
        self.assertEqual(hypr.expect(1, 0), one(10))
        self.assertEqual(struct.unpack("<III", hypr.expect(8, 1))[1:], (14, 1))
        self.assertEqual(struct.unpack("<III", hypr.expect(8, 1))[1:], (14, 0))
        hypr.send(event(10, 0, one(0)), event(1, 1, one(10)))
        self.assertEqual(self.line(), f"SYNCED:wayland:{token}:5")
        self.command(token, f"COMMIT:{b64('b')}")
        self.assertEqual(hypr.expect(6, 0), string("b"))  # not said with every letter
        hypr.expect(6, 3)

        # Sensitive data (0x80) and a pin (9) are, from the first event on.
        for hint, purpose, kind in ((0x80, 0, "text"), (0, 9, "password")):
            hypr.send(event(6, 1), event(6, 0), event(6, 4, pair(hint, purpose)),
                      event(6, 2, surrounding("secret", 6)), event(6, 5))
            token = self.activated()
            self.assertEqual(self.line(), f"PRIVATE:wayland:{token}:1")
            self.assertEqual(self.line(), f"FIELD:wayland:{token}:{kind}:")
            self.nothing_more()

        # Nothing tells the input method that an empty desktop has the focus.
        windows, _ = events.accept()
        self.addCleanup(windows.close)
        windows.sendall(b"activewindow>>a,b\nactivewindowv2>>55")
        self.nothing_more()  # until the line is whole
        windows.sendall(b"aa\nworkspace>>2\nactivewindowv2>>\n")
        self.assertEqual(self.line(), f"DEACTIVATE:wayland:{token}:0")
        self.nothing_more()
        # Nor that the window it left has it again, with the same field...
        windows.sendall(b"activewindowv2>>55aa\n")
        token = self.activated()
        self.assertEqual(self.line(), f"PRIVATE:wayland:{token}:1")
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:password:")
        time.sleep(0.2)
        windows.sendall(b"activewindowv2>>\n")
        self.assertEqual(self.line(), f"DEACTIVATE:wayland:{token}:0")
        # ...but another window makes it let go,
        windows.sendall(b"activewindowv2>>66bb\n")
        hypr.send(event(6, 1), event(6, 5))
        self.nothing_more()
        # and one with a field of its own says so.
        hypr.send(event(6, 0), event(6, 5))
        token = self.activated()
        self.assertEqual(self.line(), f"FIELD:wayland:{token}:text:")
        hypr.send(event(6, 1), event(6, 5))
        self.assertEqual(self.line(), f"DEACTIVATE:wayland:{token}:0")

        # A window that hides and returns with no other focus in between gets it anew. It may
        # have another address then.
        listener.settimeout(0.3)
        for told in (b"closewindow>>66bb\nactivewindowv2>>77cc\nactivewindowv2>>66bb\n",
                     b"closewindow>>88dd\nactivewindowv2>>66bb\nactivewindowv2>>\nactivewindowv2>>88dd\n",
                     b"activewindowv2>>\nactivewindowv2>>66bb\n"):
            windows.sendall(told)
            with self.assertRaises(TimeoutError, msg=told):
                listener.accept()
        windows.sendall(b"closewindow>>66bb\nactivewindowv2>>\nactivewindowv2>>\n")
        windows.sendall(b"openwindow>>99ee,1,a,b\nactivewindowv2>>99ee\n")
        listener.settimeout(5)
        listener.accept()[0].close()
        windows.close()
        self.nothing_more()
        hypr.send(event(6, 0), event(6, 5))
        self.activated()


@unittest.skipUnless(hasattr(socket, "AF_UNIX"), "needs Unix sockets")
class RoomForTheKeyboard(unittest.TestCase):
    GLOBALS = ("wl_compositor", "wl_shm", "wl_output", "zwlr_layer_shell_v1", "zxdg_output_manager_v1")
    COMPOSITOR, SHM, _, SHELL, OUTPUTS, SURFACE, LAYER, OUTPUT, REGION, POOL, BUFFER = range(4, 15)

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.listener = socket.socket(socket.AF_UNIX)
        self.addCleanup(self.listener.close)
        self.listener.bind(f"{work.name}/wayland-1")
        self.listener.listen(1)
        self.listener.settimeout(5)
        environment = patch.dict(os.environ, {"WAYLAND_DISPLAY": "wayland-1", "XDG_RUNTIME_DIR": work.name})
        environment.start()
        self.addCleanup(environment.stop)
        self.room = runpy.run_path(str(BRIDGE))["Room"]()

    def accept(self):
        ours, _ = self.listener.accept()
        self.addCleanup(ours.close)
        desktop = Compositor(ours)
        desktop.expect(1, 1)
        desktop.expect(1, 0)
        return desktop

    def set_up(self, desktop):
        desktop.send(*(wl_global(name, interface) for name, interface in enumerate(self.GLOBALS, 1)),
                     event(3, 0, one(0)))
        for _ in self.GLOBALS:
            desktop.expect(2, 0)
        for obj, opcode in ((self.COMPOSITOR, 0), (self.SHELL, 0), (self.OUTPUTS, 1), (self.LAYER, 0),
                            (self.LAYER, 1), (self.COMPOSITOR, 1), (self.SURFACE, 5), (self.SHM, 0),
                            (self.POOL, 0), (self.SURFACE, 6)):
            desktop.expect(obj, opcode)
        desktop.send(event(self.OUTPUT, 1, pair(600, 1000)))

    def reserved(self, desktop):
        zone, = struct.unpack("<i", desktop.expect(self.LAYER, 2))
        desktop.expect(self.SURFACE, 6)
        return zone

    def test_it_follows_the_keyboard_and_a_turned_screen(self):
        self.room.ask("400")
        desktop = self.accept()
        self.set_up(desktop)
        self.assertEqual(self.reserved(desktop), 400)
        desktop.send(event(self.OUTPUT, 1, pair(1000, 600)))
        self.assertEqual(self.reserved(desktop), 240)
        self.room.ask("0")
        self.assertEqual(self.reserved(desktop), 0)

    def renewed(self, desktop):
        for wanted in (1, 0):
            self.assertEqual(desktop.expect(self.LAYER, 4), one(wanted))
            desktop.expect(self.SURFACE, 6)

    def test_it_takes_the_focus_and_gives_it_back(self):
        self.room.renew_focus()
        desktop = self.accept()
        self.set_up(desktop)
        desktop.send(event(self.LAYER, 0, struct.pack("<III", 7, 1000, 1)))
        self.assertEqual(desktop.expect(self.LAYER, 6), one(7))
        desktop.expect(self.SURFACE, 1)
        desktop.expect(self.SURFACE, 6)
        self.renewed(desktop)  # once the surface is there, and only once
        desktop.send(event(self.LAYER, 0, struct.pack("<III", 8, 1000, 1)))
        desktop.expect(self.LAYER, 6)
        desktop.expect(self.SURFACE, 6)
        self.room.ask("400")
        self.assertEqual(self.reserved(desktop), 400)
        self.room.renew_focus()
        self.renewed(desktop)

    def test_space_kept_for_a_bar_that_stays_is_not_added(self):
        kept = Path(os.environ["XDG_RUNTIME_DIR"]) / "portal-bare-bottom"
        kept.write_text("60")
        self.room.ask("400")
        desktop = self.accept()
        self.set_up(desktop)
        self.assertEqual(self.reserved(desktop), 340)
        self.room.ask("0")
        self.assertEqual(self.reserved(desktop), 0)
        kept.write_text("0")
        self.room.ask("400")
        self.assertEqual(self.reserved(desktop), 400)

    def test_it_comes_back_with_a_screen(self):
        self.room.ask("400")
        desktop = self.accept()
        self.set_up(desktop)
        self.assertEqual(self.reserved(desktop), 400)
        desktop.send(event(self.LAYER, 1))  # closed
        self.set_up(self.accept())

    def test_a_desktop_without_layers_is_left_alone(self):
        self.room.ask("400")
        desktop = self.accept()
        desktop.send(wl_global(1, "wl_compositor"), event(3, 0, one(0)))
        with self.assertRaises(EOFError):
            desktop.request()

    def test_nonsense_is_ignored(self):
        self.room.ask("much")
        self.room.ask("0")
        self.assertIsNone(self.room.ident)


if __name__ == "__main__":
    unittest.main()
