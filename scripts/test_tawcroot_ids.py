#!/usr/bin/env python3
"""Verify virtual UID/GID drops inside a Portal guest as guest root."""

import os
import subprocess
import sys


def expect_denied(fn, *args):
    try:
        fn(*args)
    except PermissionError:
        return
    raise AssertionError(f"unexpected success: {fn.__name__}{args}")


def main():
    if sys.argv[1:] == ["child"]:
        assert os.getresuid() == os.getresgid() == (1000, 1000, 1000)
        assert not os.getgroups()
        expect_denied(os.setgroups, [0])
        expect_denied(os.setgid, 0)
        expect_denied(os.setuid, 0)
        return

    assert os.geteuid() == 0
    # setpriv retains permitted capabilities while dropping user IDs,
    # then explicitly activates the group capability before setting GIDs.
    subprocess.run(["setpriv", "--reuid", "1000", "--regid", "1000",
                    "--clear-groups", sys.executable, __file__, "child"], check=True)
    os.setresuid(1000, 1000, 1000)
    expect_denied(os.setresgid, 1000, 1000, 1000)
    expect_denied(os.setgroups, [1000])
    expect_denied(os.setuid, 0)
    print("PASS: group drop with retained capabilities, ordinary drop, exec")


if __name__ == "__main__":
    main()
