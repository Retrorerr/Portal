#!/usr/bin/env python3
"""Verify what getpid answers in and out of a PID namespace, in a Portal guest."""

import ctypes
import os
import subprocess
import sys
import time

CLONE_NEWUSER = 0x10000000
CLONE_NEWPID = 0x20000000


def stat_pid():
    with open("/proc/self/stat", encoding="ascii", errors="replace") as stat:
        return int(stat.read().split(" ", 1)[0])


def exec_ids():
    code = "import os; print(os.getpid(), os.getppid())"
    out = subprocess.run([sys.executable, "-c", code], check=True, stdout=subprocess.PIPE)
    return [int(word) for word in out.stdout.split()]


def in_child(check):
    pid = os.fork()
    if not pid:
        try:
            check()
        except BaseException as error:
            print(f"FAIL: {error!r}", flush=True)
            os._exit(1)
        os._exit(0)
    assert os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) == 0


def namespace():
    libc = ctypes.CDLL(None, use_errno=True)
    outer = os.getpid()
    assert libc.unshare(CLONE_NEWUSER | CLONE_NEWPID) == 0, os.strerror(ctypes.get_errno())
    assert os.getpid() == outer, "unshare moved the caller itself"

    def init():
        assert (os.getpid(), os.getppid()) == (1, 0), (os.getpid(), os.getppid())
        child, parent = exec_ids()
        assert child != 1 and parent == 1, (child, parent)

        def nested():
            assert libc.unshare(CLONE_NEWUSER | CLONE_NEWPID) == 0
            in_child(lambda: exec_ids() and None)
            assert os.getppid() == 1, os.getppid()

        in_child(nested)

    in_child(init)


def main():
    assert os.getpid() == stat_pid()
    child, parent = exec_ids()
    assert child != os.getpid() and parent == os.getpid()
    in_child(namespace)
    started = time.perf_counter()
    for _ in range(100000):
        os.getppid()
    cost = (time.perf_counter() - started) * 10
    print(f"PASS: pids outside, inside and across exec; a getppid takes {cost:.2f} us")


if __name__ == "__main__":
    main()
