"""Exercise the display event protocol with real GLib watches on Linux."""

import os
from pathlib import Path
import runpy
import socket
import sys
import time
import unittest

try:
    from gi.repository import GLib
except ImportError:
    GLib = None

LOGIN = Path(__file__).resolve().parents[1] / "assets/portal-login.py"


class Bus:
    def __init__(self):
        self.signals = []

    def emit_signal(self, destination, path, interface, signal, params):
        assert signal == "PrepareForSleep"
        self.signals.append(params.unpack()[0])


def until(predicate, timeout=2):
    deadline = time.monotonic() + timeout
    loop = GLib.MainContext.default()
    while not predicate():
        if time.monotonic() >= deadline:
            raise TimeoutError("GLib event not delivered")
        loop.iteration(False)
        time.sleep(0.001)


@unittest.skipUnless(GLib and sys.platform == "linux", "needs GLib on Linux")
class GuestSleepTests(unittest.TestCase):
    def test_screen_state_delay_holders_and_timeout(self):
        event_type = runpy.run_path(str(LOGIN))["SleepEvents"]
        address = f"\0portal-test.{os.getpid()}"
        bus = Bus()
        android_only = True
        events = event_type(address, bus, GLib, lambda: android_only)

        for value in (1, 0):
            with socket.socket(socket.AF_UNIX) as host:
                host.connect(address + ".sleep")
                host.sendall(bytes([value]))
                host.setblocking(False)

                def released():
                    try:
                        return host.recv(1) == b""
                    except BlockingIOError:
                        return False

                until(released)
        assert not events.sleeping and not bus.signals
        android_only = False

        def send(sleeping):
            stream = socket.socket(socket.AF_UNIX)
            stream.settimeout(1)
            stream.connect(address + ".sleep")
            count = len(bus.signals)
            stream.sendall(bytes([sleeping]))
            until(lambda: len(bus.signals) > count)
            assert bus.signals[-1] == events.sleeping == sleeping
            return stream

        first, second = events.delay(), events.delay()
        with send(True) as host:
            late = events.delay()
            second.close()
            until(lambda: len(events.waiting) == 1)
            assert events.pending is not None
            first.close()
            until(lambda: events.pending is None)
            assert host.recv(1) == b""
            assert len(events.holders) == 1
        with send(False) as wake:
            assert wake.recv(1) == b""
        with send(True) as host:
            assert events.pending is not None
            until(lambda: events.pending is None, timeout=7)
            assert events.timer is None and len(events.holders) == 1
            assert host.recv(1) == b""
        late.close()
        until(lambda: not events.holders)
        assert bus.signals == [True, False, True]


if __name__ == "__main__":
    unittest.main()
