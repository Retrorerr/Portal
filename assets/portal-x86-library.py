#!/usr/bin/python3 -I
"""Get an x86 library that a program needs and the workspace does not have.

Box64 calls this while it starts a program:
    fetch-library FOLDER NAME      exit 0 when FOLDER has the library now
    fetch-library --failed PROGRAM NAME

libraries.xz beside this file lists Debian's packages with their checksums, so
only a package that Portal's build has seen is ever used. Box64 asks for each
library those need in turn, and takes the workspace's ARM ones where it can.
"""
import fcntl
import hashlib
import io
import lzma
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

INDEX = os.path.join(os.path.dirname(os.path.realpath(__file__)), 'libraries.xz')
ARCHITECTURES = {'x86_64': ('amd64', 'x86_64-linux-gnu'), 'i386': ('i386', 'i386-linux-gnu')}
MIRRORS = ('https://deb.debian.org/debian/', 'https://archive.debian.org/debian/')
SNAPSHOT = 'https://snapshot.debian.org/archive/debian/{}/'
QUIET_SECONDS = 60
MAX_PACKAGE = 400 * 1024 * 1024


class Unavailable(Exception):
    pass


def notify(title, body):
    print(f'Portal: {title}. {body}', file=sys.stderr, flush=True)
    try:
        subprocess.Popen(['notify-send', '--app-name=Portal', '--icon=system-software-install', title, body],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except OSError:
        pass


def mark(path):
    with open(path, 'w'):
        os.utime(path)


def marked(path):
    """True if path was marked in the last minute."""
    try:
        return 0 <= time.time() - os.stat(path).st_mtime < QUIET_SECONDS
    except OSError:
        return False


def lookup(arch, name, index=INDEX):
    """The date of the list, and the pool path, size and checksum for a library."""
    with lzma.open(index, 'rt') as lines:
        date = next(lines).strip()
        for line in lines:
            row = line.split()
            if row[0] == arch and name in row[4:]:
                return date, row[1], int(row[2]), row[3]
    raise Unavailable(f'{name} is in no Debian package')


def download(date, path, size, checksum, opener=urllib.request.urlopen):
    if size > MAX_PACKAGE:
        raise Unavailable(f'{path} is too large')
    problem = None
    # Debian drops a package from its mirrors when it has a newer one.
    for mirror in (*MIRRORS, SNAPSHOT.format(date)):
        try:
            with opener(mirror + path, timeout=15) as response:
                data = response.read(size + 1)
        except urllib.error.HTTPError as error:
            problem = error
            continue
        except OSError as error:
            raise Unavailable(f'no connection ({error})') from error
        if len(data) == size and hashlib.sha256(data).hexdigest() == checksum:
            return data
        problem = 'the download does not match its checksum'
    raise Unavailable(f'{path}: {problem}')


def package_files(data):
    """The archive of files in a .deb, which is an ar archive."""
    if data[:8] != b'!<arch>\n':
        raise Unavailable('the package is damaged')
    offset = 8
    while offset + 60 <= len(data):
        name = data[offset:offset + 16].decode('ascii').strip().rstrip('/')
        size = int(data[offset + 48:offset + 58])
        offset += 60
        if name.startswith('data.tar'):
            return tarfile.open(fileobj=io.BytesIO(data[offset:offset + size]))
        offset += size + size % 2
    raise Unavailable('the package has no files')


def unpack(data, triplet, folder):
    """Put the package's libraries in folder, each complete before it has its name."""
    pattern = re.compile(rf'(?:\./)?(?:usr/)?lib/{triplet}/(lib[^/]+\.so[0-9.]*|lib[^/]+-[0-9.]+\.so)')
    with tempfile.TemporaryDirectory(dir=folder, prefix='.new-') as scratch:
        names, links = [], []
        with package_files(data) as archive:
            for member in archive:
                found = pattern.fullmatch(member.name)
                if not found:
                    continue
                target = os.path.join(scratch, found[1])
                if member.isfile():
                    with archive.extractfile(member) as source, open(target, 'wb') as output:
                        shutil.copyfileobj(source, output)
                    names.append(found[1])
                elif member.issym() and '/' not in member.linkname:
                    os.symlink(member.linkname, target)
                    links.append(found[1])
        for name in names + links:
            os.replace(os.path.join(scratch, name), os.path.join(folder, name))


def fetch(folder, name):
    arch, triplet = ARCHITECTURES[os.path.basename(folder)]
    os.makedirs(folder, exist_ok=True)
    present = os.path.join(folder, name)
    before = file_id(present)
    with open(os.path.join(folder, '.lock'), 'w') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if file_id(present) != before:
            return   # another program just got it
        offline, told = os.path.join(folder, '.offline'), os.path.join(folder, '.told')
        if marked(offline):
            raise Unavailable('no connection')
        date, path, size, checksum = lookup(arch, name)
        # Box64 has looked here, so what is there can't be used.
        stamp = os.path.join(folder, f'.{name}.package')
        try:
            with open(stamp) as saved:
                if before and saved.read() == checksum:
                    raise Unavailable(f'the program needs another version of {name}')
        except FileNotFoundError:
            pass
        if not marked(told):
            notify('Getting libraries for an x86 app', 'It opens when they are downloaded.')
        mark(told)
        try:
            data = download(date, path, size, checksum)
        except Unavailable as error:
            if 'no connection' in str(error):
                mark(offline)
            raise
        unpack(data, triplet, folder)
        with open(stamp, 'w') as output:
            output.write(checksum)
        if not os.path.exists(present):
            raise Unavailable(f'{path} does not have {name}')


def file_id(path):
    try:
        info = os.stat(path)
        return info.st_ino, info.st_size, info.st_mtime_ns
    except OSError:
        return None


def main(arguments):
    if len(arguments) == 3 and arguments[0] == '--failed':
        program, name = os.path.basename(arguments[1]), arguments[2]
        notify(f"Can't open {program}", f'It needs the x86 library {name}, which could not be downloaded.')
        return 0
    if len(arguments) != 2 or not re.fullmatch(r'lib[\w.+-]+', arguments[1]):
        return 2
    try:
        fetch(*arguments)
    except (Unavailable, OSError, ValueError, EOFError, tarfile.TarError, lzma.LZMAError) as error:
        print(f'Portal: {arguments[1]}: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
