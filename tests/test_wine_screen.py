import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

COMPAT = Path(__file__).resolve().parents[1] / 'assets/steam/compat'
SPEC = importlib.util.spec_from_file_location('portal_wine_screen', COMPAT / 'portal-wine-screen.py')
wine_screen = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(wine_screen)


class Done(Exception):
    pass


class FakeScreen:
    """Each entry is one change, with the sizes that follow while it settles."""

    def __init__(self, *changes):
        self.changes = list(changes)
        self.meanwhile = []

    def next_size(self):
        if not self.changes:
            raise Done
        size, *self.meanwhile = self.changes.pop(0)
        return size

    def newer_size(self):
        return self.meanwhile.pop(0) if self.meanwhile else None


class WineScreenTests(unittest.TestCase):
    def follow(self, *changes, results=()):
        results, adopted = list(results), []

        def adopt(width, height):
            adopted.append((width, height))
            return results.pop(0) if results else True

        with self.assertRaises(Done):
            wine_screen.follow(FakeScreen(*changes), adopt, settle=0)
        return adopted

    def test_every_rotation_reaches_wine(self):
        self.assertEqual(self.follow([(200, 100)], [(100, 200)]), [(200, 100), (100, 200)])

    def test_only_the_size_the_screen_rests_at_counts(self):
        self.assertEqual(self.follow([(200, 100), (100, 200), (200, 100)]), [(200, 100)])

    def test_wine_gets_time_to_notice_but_not_forever(self):
        self.assertEqual(self.follow([(200, 100)], results=[False, True]), [(200, 100)] * 2)
        self.assertEqual(self.follow([(200, 100)], results=[False] * 9), [(200, 100)] * wine_screen.ATTEMPTS)

    @unittest.skipUnless(os.name == 'posix' and Path('/proc/self').exists(), 'needs Linux')
    def test_the_watcher_runs_beside_the_game_and_ends_with_it(self):
        with tempfile.TemporaryDirectory(prefix='portal-wine-screen-') as tmp:
            root = Path(tmp)
            tool = shutil.copy(COMPAT / 'portal-proton.sh', root / 'portal-proton')
            (root / 'portal-wine-screen.exe').write_bytes(b'')
            # Stands in for the watcher: the real one needs an X server.
            (root / 'portal-wine-screen.py').write_text(
                'import ctypes, pathlib, signal, sys, time\n'
                'ctypes.CDLL(None).prctl(1, signal.SIGTERM)\n'
                f'pathlib.Path({str(root / "watcher")!r}).write_text(__import__("json").dumps('
                '[__import__("os").getpid(), *sys.argv[1:]]))\ntime.sleep(60)\n')
            proton = root / 'proton'
            proton.write_text('#!/bin/sh\necho "$@" > "${0%/*}/ran"\nsleep 2\nexit 7\n')
            proton.chmod(0o700)
            env = dict(os.environ, HOME=tmp, DISPLAY=':9', PORTAL_PROTON=str(proton), PORTAL_WINE_DPI='off')
            result = subprocess.run(['sh', str(tool), 'waitforexitandrun', 'game.exe'],
                                    env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 7)
            self.assertEqual((root / 'ran').read_text().split(), ['waitforexitandrun', 'game.exe'])
            pid, *args = __import__('json').loads((root / 'watcher').read_text())
            self.assertEqual(args, [str(proton), str(root / 'portal-wine-screen.exe')])
            for _ in range(50):
                state = Path(f'/proc/{pid}/stat')
                if not state.exists() or state.read_text().rsplit(')', 1)[1].split()[0] == 'Z':
                    break
                time.sleep(0.1)
            else:
                self.fail('the watcher outlived the game')


if __name__ == '__main__':
    unittest.main()
