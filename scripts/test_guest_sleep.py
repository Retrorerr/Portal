#!/usr/bin/env python3
"""Exercise the display event protocol with real GLib watches on Linux."""

import os
from pathlib import Path
import runpy
import socket
import sys
import time

from gi.repository import GLib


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


def main(script):
    event_type = runpy.run_path(str(script))["SleepEvents"]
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
    print("PASS: screen state, concurrent delay holders, release and timeout")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parents[1] / "assets/portal-login.py")
