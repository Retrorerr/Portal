import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

STEAM = Path(__file__).resolve().parents[1] / 'assets/steam'
spec = importlib.util.spec_from_file_location('portal_steam_compat', STEAM / 'portal-steam-compat.py')
compat = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compat)


def elf(machine):
    return b'\x7fELF' + bytes(14) + machine.to_bytes(2, 'little') + bytes(44)


class ProtonQueueTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix='portal-steam-compat-')
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.manifest = self.root / f'steamapps/appmanifest_{compat.PROTON_APPID}.acf'

    def install_proton(self):
        proton = self.root / 'steamapps/common' / compat.PROTON_NAME / 'proton'
        proton.parent.mkdir(parents=True)
        proton.write_text('')

    def test_the_first_start_queues_proton_once(self):
        self.assertTrue(compat.queue_proton(str(self.root)))
        self.assertIn(f'"StateFlags"\t\t"{compat.STATE_UPDATE_DUE}"', self.manifest.read_text())
        # Removing Proton is a choice Portal keeps.
        self.manifest.unlink()
        self.assertFalse(compat.queue_proton(str(self.root)))
        self.assertFalse(self.manifest.exists())

    def test_an_installed_proton_is_left_alone(self):
        self.install_proton()
        self.assertFalse(compat.queue_proton(str(self.root)))
        self.assertFalse(self.manifest.exists())

    def test_proton_is_ready_once_steam_has_installed_it(self):
        root = str(self.root)
        self.assertFalse(compat.proton_ready(root))
        self.install_proton()
        self.manifest.write_text('"AppState"\n{\n"StateFlags"\t\t"1026"\n}\n')
        self.assertFalse(compat.proton_ready(root))
        self.manifest.write_text('"AppState"\n{\n"StateFlags"\t\t"4"\n}\n')
        self.assertTrue(compat.proton_ready(root))

    def test_the_waiting_game_starts_only_while_steam_runs(self):
        self.install_proton()
        pipe = self.root / 'pipe'
        later, asked = os.pipe()
        self.addCleanup(os.close, later)
        self.addCleanup(os.close, asked)
        with mock.patch.object(compat, 'PLAY_LATER', str(pipe)), \
                mock.patch.object(compat.shutil, 'which', return_value=None), \
                mock.patch.object(compat.subprocess, 'run') as run:
            compat.play_when_ready(str(self.root), '220', later)
            run.assert_not_called()
            pipe.write_text('')
            compat.play_when_ready(str(self.root), '220; reboot', later)
            run.assert_not_called()
            compat.play_when_ready(str(self.root), '220', later)
            run.assert_called_once_with(['steam', 'steam://rungameid/220'], check=False)
            run.reset_mock()
            # Pressed again, and then another game: the last one is wanted.
            os.write(asked, b'220\n420\n')
            compat.play_when_ready(str(self.root), '220', later)
            run.assert_called_once_with(['steam', 'steam://rungameid/420'], check=False)
            self.assertEqual(compat.last_asked_for('220', later), '220')

    @unittest.skipUnless(hasattr(os, 'mkfifo'), 'needs named pipes')
    def test_a_game_without_proton_is_left_with_the_launcher(self):
        pipe = self.root / '.steam/portal-play-later'
        pipe.parent.mkdir()
        os.mkfifo(pipe)
        reader = subprocess.Popen(['head', '-n', '1', str(pipe)], stdout=subprocess.PIPE, text=True)
        result = subprocess.run(
            ['sh', str(STEAM / 'compat/portal-proton.sh'), 'waitforexitandrun', '/games/game.exe'],
            env=dict(HOME=str(self.root), PATH='/usr/bin:/bin', TMPDIR=str(self.root), SteamAppId='220',
                     STEAM_COMPAT_CLIENT_INSTALL_PATH=str(self.root)),
            capture_output=True, text=True, timeout=15)
        self.assertEqual(reader.communicate(timeout=5)[0], '220\n')
        self.assertEqual(result.returncode, 0)


class LinuxGameTests(unittest.TestCase):
    def tool(self, *machines, exe=False):
        with tempfile.TemporaryDirectory(prefix='portal-steam-game-') as folder:
            for index, machine in enumerate(machines):
                (Path(folder) / f'game{index}').write_bytes(elf(machine))
            if exe:
                (Path(folder) / 'game.exe').write_bytes(b'MZ')
            return compat.x86_linux_tool(folder)

    def test_only_a_32_bit_game_goes_to_proton(self):
        self.assertEqual(self.tool(0x3E), 'portal-box64')
        self.assertEqual(self.tool(0x03), 'portal-proton-arm64')
        self.assertEqual(self.tool(0x03, 0x3E), 'portal-box64')
        self.assertIsNone(self.tool(0xB7))
        self.assertIsNone(self.tool(0x3E, exe=True))

    def test_a_mapping_the_user_chose_is_kept(self):
        with tempfile.TemporaryDirectory(prefix='portal-steam-config-') as folder:
            config = Path(folder) / 'config.vdf'
            config.write_text('"Steam"\n{\n"CompatToolMapping"\n{\n"10"\n{\n"name" "mine"\n}\n}\n}\n')
            added = compat.add_mappings(str(config), {'10': 'portal-box64', '20': 'portal-proton-arm64'})
            self.assertEqual(added, 1)
            text = config.read_text()
            self.assertIn('"name" "mine"', text)
            self.assertIn('"20"', text)
            self.assertIn('"name"\t\t"portal-proton-arm64"', text)
            self.assertNotIn('portal-box64', text)


if __name__ == '__main__':
    unittest.main()
