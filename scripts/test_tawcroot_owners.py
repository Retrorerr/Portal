#!/usr/bin/env python3
"""Check that ownership changes stick, inside a Portal guest as guest root."""

import os
import shutil
import tempfile

DAEMON = 968
PERSON = 1000


def owner(path):
    info = os.lstat(path)
    return info.st_uid, info.st_gid


def main():
    assert os.geteuid() == 0
    top = tempfile.mkdtemp(prefix="owners-", dir="/run")
    try:
        # A daemon's directory: by path and by descriptor.
        for name, change in (
            ("path", lambda p: os.chown(p, DAEMON, DAEMON)),
            ("slash", lambda p: os.chown(p + "/", DAEMON, DAEMON)),
            ("fd", lambda p: with_fd(p, os.O_RDONLY, lambda fd: os.fchown(fd, DAEMON, DAEMON))),
        ):
            path = f"{top}/{name}"
            os.mkdir(path)
            assert owner(path) == (0, 0)
            change(path)
            assert owner(path) == owner(path + "/") == (DAEMON, DAEMON), (name, owner(path))
        path = f"{top}/path"

        # One id at a time, and back to root.
        os.chown(path, 0, -1)
        assert owner(path) == (0, DAEMON)
        os.chown(path, 0, 0)
        assert owner(path) == (0, 0)

        # The owner moves with the name and doesn't outlive it.
        os.chown(path, DAEMON, DAEMON)
        os.rename(path, f"{top}/moved")
        assert owner(f"{top}/moved") == (DAEMON, DAEMON)
        os.rmdir(f"{top}/moved")
        os.mkdir(f"{top}/moved")
        assert owner(f"{top}/moved") == (0, 0)

        # Files, by descriptor too, the way packages are unpacked.
        file = f"{top}/file"
        with open(file, "w") as out:
            os.fchown(out.fileno(), DAEMON, DAEMON)
        assert owner(file) == (DAEMON, DAEMON)
        os.rename(file, f"{top}/file2")
        assert owner(f"{top}/file2") == (DAEMON, DAEMON)
        unnamed = tempfile.TemporaryFile(dir=top)
        os.fchown(unnamed.fileno(), DAEMON, DAEMON)
        unnamed.close()

        # A person's own directory is theirs, whatever root did to it.
        home = f"{top}/home"
        os.mkdir(home)
        os.chown(home, PERSON, PERSON)
        child = os.fork()
        if child == 0:
            os.setgroups([])
            os.setresgid(PERSON, PERSON, PERSON)
            os.setresuid(PERSON, PERSON, PERSON)
            os._exit(0 if owner(home) == (PERSON, PERSON)
                     and owner(f"{top}/fd") == (DAEMON, DAEMON) else 1)
        assert os.waitpid(child, 0)[1] == 0
        assert sorted(os.listdir(top)) == ["fd", "file2", "home", "moved", "slash"]
    finally:
        shutil.rmtree(top)
    assert not os.path.exists(top)
    print("PASS: owners of directories and files, by path and descriptor")


def with_fd(path, flags, action):
    fd = os.open(path, flags)
    try:
        action(fd)
    finally:
        os.close(fd)


if __name__ == "__main__":
    main()
