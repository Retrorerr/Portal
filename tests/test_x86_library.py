import hashlib
import importlib.util
import io
import lzma
from pathlib import Path
import re
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import urllib.error

ASSETS = Path(__file__).resolve().parents[1] / 'assets'
spec = importlib.util.spec_from_file_location('x86_library', ASSETS / 'portal-x86-library.py')
fetcher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fetcher)

DIRECTORY = './usr/lib/x86_64-linux-gnu/'


def package(files):
    """A .deb with files, where a value that starts with -> is a symlink."""
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w:xz') as archive:
        for name, contents in files.items():
            member = tarfile.TarInfo(name)
            if contents.startswith('->'):
                member.type, member.linkname = tarfile.SYMTYPE, contents[2:]
                archive.addfile(member)
            else:
                member.size = len(contents)
                archive.addfile(member, io.BytesIO(contents.encode()))
    result = b'!<arch>\n'
    for name, body in (('debian-binary', b'2.0\n'), ('control.tar.xz', b'odd'), ('data.tar.xz', data.getvalue())):
        result += f'{name:<16}{0:<12}{0:<6}{0:<6}{644:<8}{len(body):<10}`\n'.encode()
        result += body + b'\n' * (len(body) % 2)
    return result


class LibraryTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.folder = self.root / 'x86_64'
        self.requests, self.served = [], {}
        self.deb = package({
            DIRECTORY + 'libfoo.so.1': '->libfoo.so.1.2',
            DIRECTORY + 'libfoo.so.1.2': 'foo',
            DIRECTORY + 'libbar-3.4.so': 'bar',
            DIRECTORY + 'libevil.so.1': '->/etc/passwd',
            DIRECTORY + 'plugins/libplugin.so': 'plugin',
            './etc/libfoo.so.1': 'elsewhere',
        })
        self.index(self.deb)
        for target in (patch.object(fetcher, 'INDEX', self.root / 'libraries.xz'),
                       patch.object(fetcher, 'notify'),
                       patch.object(fetcher.lookup, '__defaults__', (self.root / 'libraries.xz',)),
                       patch.object(fetcher.download, '__defaults__', (self.open,))):
            started = target.start()
            self.addCleanup(target.stop)
            if target.attribute == 'notify':
                self.notify = started

    def index(self, deb):
        row = f'amd64 pool/f/foo.deb {len(deb)} {hashlib.sha256(deb).hexdigest()} libbar-3.4.so libfoo.so.1\n'
        with lzma.open(self.root / 'libraries.xz', 'wt') as output:
            output.write('20261224T000000Z\ni386 pool/f/other.deb 1 00 libfoo.so.1\n' + row)

    def open(self, url, timeout):
        self.requests.append(url)
        answer = next((body for prefix, body in self.served.items() if url.startswith(prefix)), None)
        if answer is None:
            raise urllib.error.HTTPError(url, 404, 'Not Found', {}, None)
        if isinstance(answer, Exception):
            raise answer
        return io.BytesIO(answer)

    def run_for(self, name):
        with patch('sys.stderr', new_callable=io.StringIO) as errors:
            status = fetcher.main([str(self.folder), name])
        self.errors = errors.getvalue()
        return status

    def test_a_library_and_its_neighbours_are_unpacked(self):
        self.served['https://deb.debian.org/'] = self.deb
        self.assertEqual(self.run_for('libfoo.so.1'), 0)
        self.assertEqual((self.folder / 'libfoo.so.1').read_text(), 'foo')
        self.assertEqual(sorted(path.name for path in self.folder.iterdir() if path.name[0] != '.'),
                         ['libbar-3.4.so', 'libfoo.so.1', 'libfoo.so.1.2'])
        self.notify.assert_called_once()

    def test_a_package_the_mirrors_dropped_comes_from_the_snapshot(self):
        self.served['https://snapshot.debian.org/archive/debian/20261224T000000Z/pool/f/foo.deb'] = self.deb
        self.assertEqual(self.run_for('libfoo.so.1'), 0)
        self.assertEqual(len(self.requests), 3)

    def test_a_changed_package_is_refused(self):
        self.served['https://'] = self.deb[:-1] + b'x'
        self.assertEqual(self.run_for('libfoo.so.1'), 1)
        self.assertIn('checksum', self.errors)
        self.assertFalse((self.folder / 'libfoo.so.1').exists())

    def test_without_a_connection_only_the_first_library_waits(self):
        self.served['https://'] = urllib.error.URLError('no route')
        self.assertEqual(self.run_for('libfoo.so.1'), 1)
        self.assertEqual(self.run_for('libbar-3.4.so'), 1)
        self.assertEqual(len(self.requests), 1)

    def test_a_library_box64_refused_is_not_fetched_again(self):
        self.served['https://'] = self.deb
        self.assertEqual(self.run_for('libfoo.so.1'), 0)
        self.assertEqual(self.run_for('libfoo.so.1'), 1)
        self.assertEqual(len(self.requests), 1)
        # A newer list can have a version that fits.
        self.deb = package({DIRECTORY + 'libfoo.so.1': 'new'})
        self.index(self.deb)
        self.served['https://'] = self.deb
        self.assertEqual(self.run_for('libfoo.so.1'), 0)
        self.assertEqual((self.folder / 'libfoo.so.1').read_text(), 'new')

    def test_unknown_and_odd_names(self):
        self.assertEqual(self.run_for('libnothere.so.1'), 1)
        for name in ('../libfoo.so.1', 'lib/../x', 'ld-linux.so.2'):
            self.assertEqual(self.run_for(name), 2)
        self.assertEqual(self.requests, [])

    def test_the_user_learns_why_a_program_does_not_open(self):
        self.assertEqual(fetcher.main(['--failed', '/opt/app/app', 'libfoo.so.1']), 0)
        self.assertIn('app', self.notify.call_args.args[0])
        self.assertIn('libfoo.so.1', self.notify.call_args.args[1])


class IndexTests(unittest.TestCase):
    def test_the_list_that_ships_has_what_programs_often_need(self):
        index = ASSETS / 'guest-arm64/portal-x86-libraries.xz'
        for arch in ('amd64', 'i386'):
            for name in ('libstdc++.so.6', 'libcurl.so.4', 'libnss3.so', 'libssl.so.1.1', 'libtinfo.so.5'):
                date, path, size, checksum = fetcher.lookup(arch, name, index)
                self.assertRegex(date, r'^\d{8}T000000Z$')
                self.assertRegex(path, rf'^pool/main/.+_{arch}\.deb$')
                self.assertGreater(size, 1000)
                self.assertRegex(checksum, r'^[0-9a-f]{64}$')


class LicenceTests(unittest.TestCase):
    def test_every_library_that_ships_has_its_licence(self):
        listed = (ASSETS.parent / 'patches/box64/LIBRARY-LICENSES').read_text(encoding='utf-8').partition('=====')[0]
        with tarfile.open(ASSETS / 'guest-arm64/portal-box64-libs.tar') as archive:
            names = {Path(member.name).name for member in archive if member.isfile()}
        self.assertTrue(names)
        for name in names:
            self.assertRegex(listed, rf'(?m)(?:^|[ ,]){re.escape(name)}(?:[ ,]|$)')


if __name__ == '__main__':
    unittest.main()
