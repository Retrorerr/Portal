#!/usr/bin/env python3
"""Fail when Portal's library needs system functions the oldest supported Android lacks.

Android's linker resolves every import when a library loads. One function that
arrived after minSdk 26 therefore keeps the whole app from starting on older
releases, even if it is never called there. The linker gives no build error,
because the app is linked against the newest platform. Bionic's exports carry
the release they arrived in (memfd_create@LIBC_R), so the import table alone
shows the problem. Look such functions up with dlsym, or use a system call.

    scripts/check_android_symbols.py target/Portal-Debug.apk
"""

import struct
import sys
import zipfile

LIBRARY = "lib/arm64-v8a/liblocaldesktop.so"
NEWEST = "O"  # Android 8.0, API 26
SHT_DYNSYM, SHT_VERSYM, SHT_VERNEED = 11, 0x6FFFFFFF, 0x6FFFFFFE
STB_WEAK = 2


def text(table, offset):
    return table[offset:table.index(b"\0", offset)].decode()


def imports(data):
    """Yield (name, version, weak) for every undefined dynamic symbol."""
    if data[:6] != b"\x7fELF\x02\x01":
        raise SystemExit("not a 64-bit little-endian ELF file")
    offset, = struct.unpack_from("<Q", data, 0x28)
    size, count = struct.unpack_from("<HH", data, 0x3A)
    sections = [struct.unpack_from("<IIQQQQIIQQ", data, offset + i * size) for i in range(count)]
    body = lambda section: data[section[4]:section[4] + section[5]]
    symbols = next(s for s in sections if s[1] == SHT_DYNSYM)
    names = body(sections[symbols[6]])
    versions, versym = {}, b""
    for section in sections:
        if section[1] == SHT_VERSYM:
            versym = body(section)
        elif section[1] == SHT_VERNEED:
            table, strings, at = body(section), body(sections[section[6]]), 0
            for _ in range(section[7]):
                _, entries, _, aux, following = struct.unpack_from("<HHIII", table, at)
                entry = at + aux
                for _ in range(entries):
                    _, _, index, name, skip = struct.unpack_from("<IHHII", table, entry)
                    versions[index & 0x7FFF] = text(strings, name)
                    entry += skip
                at += following
    table = body(symbols)
    for index in range(1, len(table) // 24):
        name, info, _, defined_in = struct.unpack_from("<IBBH", table, index * 24)
        if defined_in == 0 and name:
            number = struct.unpack_from("<H", versym, index * 2)[0] & 0x7FFF if versym else 0
            yield text(names, name), versions.get(number, ""), info >> 4 == STB_WEAK


def too_new(data):
    for name, version, weak in imports(data):
        release = version.rpartition("_")[2]
        if not weak and "_" in version and len(release) == 1 and release > NEWEST:
            yield f"{name}@{version}"


def main(path):
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as apk:
            data = apk.read(LIBRARY)
    else:
        with open(path, "rb") as library:
            data = library.read()
    found = sorted(too_new(data))
    if found:
        print(f"{path}: Portal would not start on Android 8, which lacks {', '.join(found)}")
    return 1 if found else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__.strip())
    sys.exit(main(sys.argv[1]))
