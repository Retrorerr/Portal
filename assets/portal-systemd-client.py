#!/usr/bin/python3 -I
"""Run as `hostnamectl` or `localectl`: systemd's own commands, which refuse to
ask a daemon anything unless systemd started the system. The daemons work
without it, so the command gets a view in which /run/systemd/system exists.
"""

import json
import os
import shutil
import subprocess
import sys

BOOTED = "/run/systemd/system"
HOSTNAMED = ("org.freedesktop.hostname1", "/org/freedesktop/hostname1", "org.freedesktop.hostname1")
ROWS = (("Static hostname", "StaticHostname"), ("Pretty hostname", "PrettyHostname"),
        ("Transient hostname", "Hostname"), ("Icon name", "IconName"), ("Chassis", "Chassis"),
        ("Deployment", "Deployment"), ("Location", "Location"), ("Machine ID", "MachineID"), ("Boot ID", "BootID"),
        ("Operating System", "OperatingSystemPrettyName"), ("Kernel", "KernelRelease"),
        ("Hardware Vendor", "HardwareVendor"), ("Hardware Model", "HardwareModel"),
        ("Firmware Version", "FirmwareVersion"))


def describe(answer):
    """hostnamectl's own summary also needs systemd itself to answer."""
    rows = [(label, answer[key]) for label, key in ROWS if answer.get(key)]
    if answer.get("Hostname") == answer.get("StaticHostname"):
        rows = [row for row in rows if row[0] != "Transient hostname"]
    width = max((len(label) for label, _ in rows), default=0)
    return "".join(f"{label:>{width}}: {value}\n" for label, value in rows)


def main(command, args):
    real = f"/usr/bin/{command}"
    if command == "hostnamectl" and args in ([], ["status"]) and not os.path.isdir(BOOTED):
        reply = subprocess.run(["busctl", "--system", "--json=short", "call", *HOSTNAMED, "Describe"],
                               capture_output=True, text=True)
        if reply.returncode == 0:
            print(describe(json.loads(json.loads(reply.stdout)["data"][0])), end="")
            return
    if not os.path.isdir(BOOTED) and shutil.which("bwrap"):
        os.execvp("bwrap", ["bwrap", "--dev-bind", "/", "/", "--tmpfs", "/run/systemd", "--dir", BOOTED, real, *args])
    os.execv(real, [real, *args])


if __name__ == "__main__":
    main(os.path.basename(sys.argv[0]), sys.argv[1:])
