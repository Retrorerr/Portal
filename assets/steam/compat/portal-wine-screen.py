#!/usr/bin/env python3
"""Portal: keep a running Windows game right when the screen is turned.

Usage: portal-wine-screen.py PROTON HELPER.exe

Runs beside Proton for as long as the game does. Whenever the X screen
changes size, it has Wine take over the new one (see portal-wine-screen.c).
"""
import ctypes
import os
import signal
import subprocess
import sys
import time

STRUCTURE_NOTIFY_MASK = 1 << 17
CONFIGURE_NOTIFY = 22
PR_SET_PDEATHSIG = 1
# Rotations come in bursts, and Wine needs a second or two to notice one.
SETTLE_SECONDS = 1.5
ATTEMPTS = 4


class ConfigureEvent(ctypes.Structure):
    _fields_ = [('type', ctypes.c_int), ('serial', ctypes.c_ulong), ('send_event', ctypes.c_int),
                ('display', ctypes.c_void_p), ('event', ctypes.c_ulong), ('window', ctypes.c_ulong),
                ('x', ctypes.c_int), ('y', ctypes.c_int),
                ('width', ctypes.c_int), ('height', ctypes.c_int)]


class Event(ctypes.Union):
    _fields_ = [('type', ctypes.c_int), ('configure', ConfigureEvent), ('pad', ctypes.c_long * 24)]


class Screen:
    """The X screen's size and its changes."""

    def __init__(self):
        x = self.x = ctypes.CDLL('libX11.so.6')
        x.XOpenDisplay.restype = ctypes.c_void_p
        x.XDefaultRootWindow.restype = ctypes.c_ulong
        self.display = ctypes.c_void_p(x.XOpenDisplay(None))
        if not self.display:
            raise OSError('no X display')
        self.root = x.XDefaultRootWindow(self.display)
        x.XSelectInput(self.display, ctypes.c_ulong(self.root), ctypes.c_long(STRUCTURE_NOTIFY_MASK))

    def read_event(self):
        """The new size, or None for an event about something else."""
        event = Event()
        self.x.XNextEvent(self.display, ctypes.byref(event))
        if event.type == CONFIGURE_NOTIFY and event.configure.window == self.root:
            return event.configure.width, event.configure.height
        return None

    def next_size(self):
        size = None
        while not size:
            size = self.read_event()
        return size

    def newer_size(self):
        """The latest size that arrived meanwhile, if any."""
        size = None
        while self.x.XPending(self.display) > 0:
            size = self.read_event() or size
        return size


def follow(screen, adopt, settle=SETTLE_SECONDS):
    """Has Wine adopt each size the screen comes to rest at."""
    while True:
        size, tries = screen.next_size(), ATTEMPTS
        while tries:
            time.sleep(settle)
            newer = screen.newer_size()
            if newer:
                size, tries = newer, ATTEMPTS
            elif adopt(*size):
                break
            else:
                tries -= 1


def main():
    proton, helper = sys.argv[1:3]
    # The shell that started this becomes Proton, so this ends with the game.
    parent = os.getppid()
    ctypes.CDLL(None).prctl(PR_SET_PDEATHSIG, signal.SIGTERM)
    if os.getppid() != parent:
        return

    def adopt(width, height):
        return subprocess.run([proton, 'runinprefix', helper, str(width), str(height)],
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL).returncode == 0

    follow(Screen(), adopt)


if __name__ == '__main__':
    main()
