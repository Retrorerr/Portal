#!/usr/bin/env python3
"""Verify that unrelated host listeners cannot shadow guest /tmp streams."""
import argparse
from pathlib import Path
import socket
import subprocess
import tempfile
import uuid


GUEST = r"""
import socket, sys
name = bytes.fromhex(sys.argv[1])
with socket.socket(socket.AF_UNIX) as server, socket.socket(socket.AF_UNIX) as client:
    server.bind(name)
    assert server.getsockname() == name
    server.listen()
    server.settimeout(3)
    client.connect(name)
    assert client.getpeername() == name
    peer, _ = server.accept()
    with peer:
        assert peer.getsockname() == name
        client.sendall(b'ok')
        assert peer.recv(2) == b'ok'
with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as sender:
    sender.sendto(b'datagram', name)
with socket.socket(socket.AF_UNIX) as other:
    other.connect(name.replace(b'/tmp/', b'other', 1))
    other.sendall(b'pass')
"""


def run(engine):
    with tempfile.TemporaryDirectory() as root:
        command = [str(Path(engine).resolve()), '-r', root]
        for path in ('/usr', '/bin', '/lib', '/lib64', '/proc', '/dev'):
            if Path(path).exists():
                command.extend(['-b', f'{path}:{path}'])
        for length in (32, 108):
            name = (b'\0/tmp/' + uuid.uuid4().bytes + b'\0tail').ljust(length, b'\0')
            with socket.socket(socket.AF_UNIX) as occupied, \
                    socket.socket(socket.AF_UNIX) as other, \
                    socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as receiver:
                occupied.bind(name)
                occupied.listen()
                receiver.bind(name)
                receiver.settimeout(3)
                other.bind(name.replace(b'/tmp/', b'other', 1))
                other.listen()
                other.settimeout(3)
                subprocess.run(command + ['--', '/usr/bin/python3', '-c', GUEST, name.hex()],
                               check=True, timeout=15)
                assert receiver.recv(8) == b'datagram'
                peer, _ = other.accept()
                with peer:
                    assert peer.recv(4) == b'pass'
    print('PASS: abstract stream isolation, binary names and unaffected sockets')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('engine')
    run(parser.parse_args().engine)
