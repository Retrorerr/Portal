import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import io
from pathlib import Path
import re
import tempfile
import threading
import unittest
from unittest import mock
import zipfile

SOURCE = Path(__file__).resolve().parents[1] / 'assets/steam/portal-steam-bootstrap.py'
spec = importlib.util.spec_from_file_location('portal_steam_bootstrap', SOURCE)
bootstrap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bootstrap)


def client_package():
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, 'w') as archive:
        archive.writestr('steamrtarm64/steam', b'\x7fELF' + bytes(range(256)) * 2000)
        archive.writestr('steamrtarm64\\notes.txt', 'separators')
    return buffer.getvalue()


class SteamBootstrapTests(unittest.TestCase):
    def setUp(self):
        self.package = client_package()
        self.sha256 = hashlib.sha256(self.package).hexdigest()
        self.ranges = []
        # How much of the package each request serves; the rest serve it all.
        self.cuts = []
        self.corrupt = 0
        test = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                if self.path == '/steam_client_linuxarm64':
                    body = ('"linuxarm64"\n{\n"version" "7"\n"bins_linuxarm64_linuxarm64"\n{\n'
                            f'"file" "bins.zip"\n"size" "{len(test.package)}"\n"sha2" "{test.sha256}"\n}}\n}}\n').encode()
                    self.send_response(200)
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                requested = self.headers.get('Range')
                test.ranges.append(requested)
                start = int(re.match(r'bytes=(\d+)-', requested)[1]) if requested else 0
                body = test.package[start:]
                if test.corrupt:
                    test.corrupt -= 1
                    body = bytes(len(body))
                self.send_response(206 if requested else 200)
                if requested:
                    self.send_header('Content-Range', f'bytes {start}-{len(test.package) - 1}/{len(test.package)}')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body[:test.cuts.pop(0)] if test.cuts else body)

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        folder = tempfile.TemporaryDirectory(prefix='portal-steam-bootstrap-')
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / 'Steam'
        for change in (mock.patch.object(bootstrap, 'CDN', f'http://127.0.0.1:{self.server.server_port}/'),
                       mock.patch.object(bootstrap, 'RETRY_DELAY', 0),
                       mock.patch.object(bootstrap, 'CLIENT_BYTES', 1),
                       mock.patch('builtins.print')):
            change.start()
            self.addCleanup(change.stop)

    def installed(self):
        self.assertEqual((self.root / 'steamrtarm64/steam').read_bytes()[:4], b'\x7fELF')
        self.assertEqual((self.root / 'steamrtarm64/notes.txt').read_text(), 'separators')
        self.assertEqual({path.name for path in self.root.iterdir()}, {'steamrtarm64', '.portal-download.lock'})

    def test_a_dropped_connection_continues_where_it_stopped(self):
        self.cuts = [1000, 500]
        bootstrap.install(str(self.root), 'stable')
        self.assertEqual(self.ranges, [None, 'bytes=1000-', 'bytes=1500-'])
        self.installed()

    def test_the_next_run_continues_an_interrupted_one(self):
        self.cuts = [1000, 0]
        with mock.patch.object(bootstrap, 'ATTEMPTS', 2), self.assertRaises(SystemExit):
            bootstrap.install(str(self.root), 'stable')
        self.assertFalse((self.root / 'steamrtarm64').exists())
        bootstrap.install(str(self.root), 'stable')
        self.assertEqual(self.ranges[-1], 'bytes=1000-')
        self.installed()

    def test_a_corrupt_package_is_downloaded_again(self):
        self.corrupt = 1
        bootstrap.install(str(self.root), 'stable')
        self.assertEqual(self.ranges, [None, None])
        self.installed()

    def test_two_at_once_download_it_once(self):
        with mock.patch.object(bootstrap.time, 'sleep', return_value=None):
            both = [threading.Thread(target=bootstrap.install, args=(str(self.root), 'stable')) for _ in range(2)]
            for one in both:
                one.start()
            for one in both:
                one.join(20)
        self.assertEqual(self.ranges, [None])
        self.installed()

    def test_a_full_device_is_reported_before_downloading(self):
        with mock.patch.object(bootstrap, 'CLIENT_BYTES', 1 << 62), \
                self.assertRaisesRegex(SystemExit, 'free storage'):
            bootstrap.install(str(self.root), 'stable')
        self.assertEqual(self.ranges, [])


if __name__ == '__main__':
    unittest.main()
