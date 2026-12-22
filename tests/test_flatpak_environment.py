from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
# Load the real service functions without starting any system services.
FUNCTIONS = (ROOT / 'assets/portal-system-services.sh').read_text().rsplit('\ncase "$1" in', 1)[0]


class FlatpakEnvironmentTests(unittest.TestCase):
    def setup_case(self, directory, overrides=''):
        directory = Path(directory)
        (directory / 'overrides').write_text(overrides)
        executable = directory / 'flatpak'
        executable.write_text('#!' + sys.executable + '\n' + '''
import json,os,pathlib,sys
base=pathlib.Path(os.environ['FLATPAK_FIXTURE'])
if sys.argv[1:]==['override','--system','--show']:
 print((base/'overrides').read_text(),end='')
else:
 with (base/'calls').open('a') as f:f.write(json.dumps(sys.argv[1:])+'\\n')
 if os.environ.get('FAIL_OVERRIDE')=='1':sys.exit(1)
''')
        executable.chmod(0o755)
        return dict(os.environ, PATH=str(directory) + os.pathsep + os.environ['PATH'], FLATPAK_FIXTURE=str(directory))

    def migrate(self, directory, env, *defaults):
        return subprocess.run(['/bin/sh', '-c', FUNCTIONS + '\nflatpak_env_defaults "$@"',
                               'test', str(Path(directory) / 'state/environment-v1'), *defaults],
                              env=env, capture_output=True, text=True)

    def calls(self, directory):
        path = Path(directory) / 'calls'
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def test_only_missing_environment_defaults_are_changed(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self.setup_case(tmp, '[Context]\nfilesystems=home:ro;\n'
                                      'unset-environment=TURNIP_KMD;\n[Environment]\nFD_FORCE_KGSL=0\n')
            result = self.migrate(tmp, env, 'FD_FORCE_KGSL=1', 'FD_KGSL_ENABLE_DMABUF=1', 'TURNIP_KMD=kgsl')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.calls(tmp), [['override', '--system', '--env=FD_KGSL_ENABLE_DMABUF=1']])

    def test_later_user_removals_are_preserved(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self.setup_case(tmp)
            self.assertEqual(self.migrate(tmp, env, 'FD_FORCE_KGSL=1').returncode, 0)
            self.assertEqual(self.migrate(tmp, env, 'FD_FORCE_KGSL=1').returncode, 0)
            self.assertEqual(len(self.calls(tmp)), 1)

    def test_failed_write_retries_and_interrupted_marker_does_not_replace_choices(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self.setup_case(tmp)
            self.assertNotEqual(self.migrate(tmp, dict(env, FAIL_OVERRIDE='1'), 'FD_FORCE_KGSL=1').returncode, 0)
            marker = Path(tmp) / 'state/environment-v1'
            self.assertFalse(marker.exists())
            # The override succeeded before an interrupted marker write.
            (Path(tmp) / 'overrides').write_text('[Environment]\nFD_FORCE_KGSL=1\n')
            self.assertEqual(self.migrate(tmp, env, 'FD_FORCE_KGSL=1').returncode, 0)
            self.assertTrue(marker.exists())
            self.assertEqual(len(self.calls(tmp)), 1)

    def test_renderer_choices_survive_legacy_variable_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self.setup_case(tmp, '[Environment]\nMESA_LOADER_DRIVER_OVERRIDE=custom\n')
            result = self.migrate(tmp, env, 'MESA_LOADER_DRIVER_OVERRIDE', 'GALLIUM_DRIVER')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.calls(tmp), [['override', '--system', '--unset-env=GALLIUM_DRIVER']])

    def test_kgsl_env_v2_adds_explicit_sync_heuristic_without_reapplying_v1(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = self.setup_case(tmp, '[Environment]\nFD_KGSL_ENABLE_DMABUF=1\n')
            state = Path(tmp) / 'state'
            state.mkdir()
            (state / 'environment-v1').write_text('1\n')
            result = subprocess.run(
                ['/bin/sh', '-c', FUNCTIONS + '\nflatpak_kgsl_env_default "$1"', 'test', str(state)],
                env=env, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                self.calls(tmp),
                [['override', '--system', '--env=disable_explicit_sync_heuristic=true']],
            )
            self.assertTrue((state / 'environment-v2').exists())

    def flatpak_build(self, release):
        """The Flatpak driver release and checksum used with this driver."""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'release'
            if release is not None:
                path.write_text(release)
            result = subprocess.run(
                ['/bin/sh', '-c', FUNCTIONS + '\ndriver_release_files="/nonexistent $1"\nfind_driver_release\n'
                 'echo "$flatpak_gl_url"\nflatpak_gl_sha256 25.08', 'test', str(path)],
                capture_output=True, text=True, check=True)
            return result.stdout.split()

    def test_flatpak_driver_follows_the_installed_driver(self):
        sha = 'ab' * 32
        self.assertEqual(
            self.flatpak_build('version=27.0.0-20270102\ntag=mesa-27.0.0-devel-portal-20270102\n'
                               f'flatpak-24.08={"0" * 64}\nflatpak-25.08={sha}\n'),
            ['https://github.com/Retrorerr/Portal/releases/download/mesa-27.0.0-devel-portal-20270102', sha])

    def test_flatpak_driver_for_older_drivers_stays_pinned(self):
        for release in (None, 'garbage\n', 'tag=../../evil\nflatpak-25.08=' + 'ab' * 32 + '\n'):
            url, sha = self.flatpak_build(release)
            self.assertIn('/flatpak-gl-portal-', url)
            self.assertNotEqual(sha, 'ab' * 32)
            self.assertEqual(len(sha), 64)


if __name__ == '__main__':
    unittest.main()
