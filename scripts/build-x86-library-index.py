#!/usr/bin/env python3
"""Build the list of x86 libraries portal-x86-library.py may download.

For every library in Debian that a program can link to, the list holds the
package it comes from with its size and SHA-256. So what a workspace downloads
is fixed by the APK, and finding a library needs no package lists. Older
releases add the libraries that newer ones have dropped.

Usage: build-x86-library-index.py [output]
"""
import gzip
import hashlib
import lzma
import os
import re
import sys
import time
import urllib.request

MIRROR = 'https://deb.debian.org/debian'
SUITES = ('trixie', 'bookworm', 'bullseye')
TRIPLETS = {'amd64': 'x86_64-linux-gnu', 'i386': 'i386-linux-gnu'}
# Box64 always answers these with the workspace's own ARM ones.
LIBC = {'libc6', 'libc6-i386', 'libc6-amd64'}


def fetch(suite, name, sums):
    data = urllib.request.urlopen(f'{MIRROR}/dists/{suite}/{name}', timeout=120).read()
    if hashlib.sha256(data).hexdigest() != sums[name]:
        raise SystemExit(f'{suite}/{name} does not match its Release file')
    return data


def release_sums(suite):
    text = urllib.request.urlopen(f'{MIRROR}/dists/{suite}/Release', timeout=60).read().decode()
    rows = (line.split() for line in text.partition('SHA256:')[2].splitlines())
    return {row[2]: row[0] for row in rows if len(row) == 3}


def packages(text):
    for block in text.split('\n\n'):
        fields = dict(re.findall(r'^(Package|Filename|Size|SHA256): (.*)$', block, re.M))
        if len(fields) == 4:
            yield fields


def libraries(text, triplet):
    """The names in the library folder, by package."""
    pattern = re.compile(rf'^(?:usr/)?lib/{triplet}/(lib[^/ ]+\.so(?:\.[0-9.]+)?)\s+(\S+)$', re.M)
    found = {}
    for name, owners in pattern.findall(text):
        for owner in owners.split(','):
            package = owner.rsplit('/', 1)[-1]
            if package not in LIBC and not package.endswith(('-dev', '-dbg', '-dbgsym', '-cross')):
                found.setdefault(package, set()).add(name)
    # libfoo.so.1.2.3 is only the file behind libfoo.so.1.
    return {package: {name for name in names
                      if not any(name.startswith(other + '.') for other in names)}
            for package, names in found.items()}


def match(library, package):
    """How well the package's name fits, as Debian names it after the library."""
    stem = re.sub(r'\.so\.?', '', library).lower().replace('_', '-')
    return (package.startswith(stem.replace('-', '')) or package.startswith(stem), -len(package))


def main():
    output = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.path.dirname(__file__), '..', 'assets', 'guest-arm64', 'portal-x86-libraries.xz')
    # The day the list was made, for Debian's archive of every day's packages.
    lines = [time.strftime('%Y%m%dT000000Z', time.gmtime())]
    for arch, triplet in TRIPLETS.items():
        known = set()
        for suite in SUITES:
            sums = release_sums(suite)
            listed = {row['Package']: row for row in packages(
                lzma.decompress(fetch(suite, f'main/binary-{arch}/Packages.xz', sums)).decode())}
            contents = gzip.decompress(fetch(suite, f'main/Contents-{arch}.gz', sums)).decode()
            owners = {}
            for package, names in libraries(contents, triplet).items():
                if package in listed:
                    for name in names - known:
                        owners.setdefault(name, []).append(package)
            chosen = {}
            for name, candidates in owners.items():
                best = max(candidates, key=lambda package: match(name, package))
                chosen.setdefault(best, []).append(name)
            known.update(owners)
            for package, names in sorted(chosen.items()):
                row = listed[package]
                lines.append(' '.join([arch, row['Filename'], row['Size'], row['SHA256'], *sorted(names)]))
            print(arch, suite, len(chosen), 'packages', len(owners), 'libraries')
    data = lzma.compress(('\n'.join(lines) + '\n').encode(), preset=9 | lzma.PRESET_EXTREME)
    with open(output, 'wb') as stream:
        stream.write(data)
    print(output, len(data), 'bytes')


if __name__ == '__main__':
    main()
