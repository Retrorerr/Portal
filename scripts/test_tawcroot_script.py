#!/usr/bin/env python3
"""Run inside a Portal desktop as its unprivileged user."""

import os
from pathlib import Path
import subprocess
import tempfile


def main():
    uid = os.getuid()
    assert uid != 0
    for path, owner in [('/run', 0), ('/run/lock', 0), ('/run/user', 0), (f'/run/user/{uid}', uid)]:
        assert os.stat(path).st_uid == owner, path
        fd = os.open(path, os.O_DIRECTORY)
        try:
            assert os.fstat(fd).st_uid == owner, path
        finally:
            os.close(fd)

    with tempfile.TemporaryDirectory() as tmp:
        script = Path(tmp) / 'script'
        script.write_text('#!/bin/bash -p\nreadlink /proc/$$/exe\nread -r _\n')
        script.chmod(0o700)
        with subprocess.Popen([script], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True) as child:
            try:
                assert Path(child.stdout.readline().strip()).samefile('/bin/bash')
                proc = Path('/proc') / str(child.pid)
                assert (proc / 'exe').resolve() == Path('/bin/bash').resolve()
                assert (proc / 'cmdline').read_bytes().split(b'\0')[:3] == [
                    b'/bin/bash', b'-p', bytes(script)]
            finally:
                child.communicate('\n', timeout=5)
        assert child.returncode == 0
    print('PASS: runtime directory owners, interpreter, argv and peer exe')


if __name__ == '__main__':
    main()
