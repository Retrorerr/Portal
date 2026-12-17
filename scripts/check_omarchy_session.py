#!/usr/bin/env python3
"""Check a live Portal Debug Omarchy session before or after a system update."""

import argparse
import subprocess
import sys

from guest_exec import Session


CHECK = r"""
set -eu
fail() { echo "FAIL: $*" >&2; exit 1; }
grep -qx 'ID=omarchy' /etc/os-release || fail 'Open an Omarchy workspace first'
test "$(uname -m)" = aarch64 || fail 'Expected ARM64'
test "$(id -u)" != 0 || fail 'Expected an unprivileged session'
channel=$(omarchy-channel-current)
echo "Omarchy $(omarchy-version) on $channel"
test -z "$1" || test "$1" = "$channel" || fail "Expected channel $1"
test -s /.portal-runtime-complete || fail 'Setup is incomplete'
test "$(stat -Lc %u "$XDG_RUNTIME_DIR")" = "$(id -u)" || fail 'Runtime directory owner'
test "$(stat -Lc %a "$XDG_RUNTIME_DIR")" = 700 || fail 'Runtime directory permissions'
for parent in /run /run/user /run/lock; do
    test "$(stat -Lc %u "$parent")" = 0 || fail "Owner of $parent"
done

/usr/local/lib/portal/portal-omarchy-gpu --check
/usr/local/lib/portal/portal-omarchy-session --check
omarchy-shell -q ping
errors=$(hyprctl configerrors)
test -z "$errors" || fail "$errors"
hyprctl monitors | grep -E '^Monitor |@[0-9.]+ at |scale:'
failed=$(systemctl --user --failed --no-legend)
test -z "$failed" || fail "$failed"
test "$(systemctl --user show -p ActiveState --value graphical-session.target)" = active ||
    fail 'Graphical session inactive'
systemd-inhibit --what=sleep:idle --mode=block --who=portal-check true
systemd-inhibit --what=sleep --mode=delay --who=portal-check true
test ! -e "$XDG_RUNTIME_DIR/omarchy-update-stay-awake/inhibit-pid" || fail 'Update inhibitor left behind'

test ! -e /var/lib/pacman/db.lck || fail 'Package manager lock present'
pacman -Dk
test "$(pacman-conf DownloadUser)" = alpm || fail 'Unexpected download user'
pacman-conf SigLevel | grep -qx PackageRequired || fail 'Required package signatures missing'
pacman-conf SigLevel | grep -qx PackageTrustedOnly || fail 'Package trust requirement missing'
test "$(fakeroot -- id -u)" = 0 || fail 'Package build IPC'
if pending=$(omarchy-migrate --pending); then
    fail "Pending migrations: $pending"
else
    test "$?" = 1 && test -z "$pending" || fail 'Could not query migrations'
fi
if test "$2" = online; then
    if checkupdates; then
        echo 'Updates available'
    else
        test "$?" = 2 || fail 'Could not refresh update databases'
        echo 'No updates available'
    fi
fi
echo 'PASS: desktop, user services, inhibitors, package database and migrations'
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial")
    parser.add_argument("--channel", choices=("stable", "rc", "edge"))
    parser.add_argument("--online", action="store_true", help="Refresh checkupdates' separate database")
    args = parser.parse_args()
    try:
        session = Session.connect(args.serial)
        mode = "online" if args.online else "offline"
        command = f"set -- '{args.channel or ''}' {mode}\n" + CHECK
        return session.run_desktop(command, timeout=180).returncode
    except (RuntimeError, subprocess.SubprocessError) as error:
        print(str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
