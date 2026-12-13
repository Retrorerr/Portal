#!/usr/bin/python3
"""Open part of Portal over the desktop: the Portal app in the Linux menu.

portal-menu [menu|keyboard|settings|screen|updates|workspaces|files|game|report]

The Portal app (portal-app) offers all of these in a window.
"""

import os
import socket
import sys

REQUESTS = {"menu", "keyboard", "settings", "screen", "updates", "workspaces", "files", "game", "report"}
# Written by Portal at every desktop start, for apps that did not inherit
# the session's environment.
NAME_FILE = "/usr/local/lib/portal/control-socket"


def socket_name():
    name = os.environ.get("PORTAL_CONTROL_SOCKET", "").strip()
    if name:
        return name
    try:
        with open(NAME_FILE) as source:
            return source.read().strip()
    except OSError:
        return ""


def main():
    request = sys.argv[1] if len(sys.argv) > 1 else "menu"
    if request not in REQUESTS:
        print(f"usage: portal-menu [{'|'.join(sorted(REQUESTS))}]", file=sys.stderr)
        return 2
    name = socket_name()
    if not name:
        print("portal-menu: Portal is not running this desktop", file=sys.stderr)
        return 1
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.settimeout(6)
            connection.connect("\0" + name)
            connection.sendall(request.encode("ascii") + b"\n")
            reply = connection.recv(4096)
    except OSError as error:
        print(f"portal-menu: could not reach Portal: {error}", file=sys.stderr)
        return 1
    if b'"ok":false' in reply:
        print(f"portal-menu: {reply.decode(errors='replace').strip()}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
