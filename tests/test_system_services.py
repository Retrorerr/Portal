from pathlib import Path
import os
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
# Load the real service functions without starting any system services.
FUNCTIONS = (ROOT / 'assets/portal-system-services.sh').read_text().rsplit('\ncase "$1" in', 1)[0]


class StaleBusPidTests(unittest.TestCase):
    def stop(self, directory, pid):
        directory = Path(directory)
        (directory / 'pid').write_text(f'{pid}\n')
        # pkill must not reach the host's own daemons.
        (directory / 'pkill').write_text('#!/bin/sh\nexit 1\n')
        (directory / 'pkill').chmod(0o755)
        env = dict(os.environ, PATH=str(directory) + os.pathsep + os.environ['PATH'])
        script = FUNCTIONS + f'\npidfile={directory}/pid\nsocket={directory}/socket\nstop'
        return subprocess.run(['/bin/sh', '-c', script], env=env, capture_output=True, text=True)

    def spawn(self, directory, name):
        # comm is the basename of the path that was executed. Python, not
        # sleep: a multi-call coreutils (uutils) picks its applet by that name.
        executable = Path(directory) / name
        executable.symlink_to(sys.executable)
        process = subprocess.Popen([str(executable), '-c', 'import time; time.sleep(30)'])
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        deadline = time.monotonic() + 5
        while Path(f'/proc/{process.pid}/comm').read_text().strip() != name[:15]:
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.01)
        return process

    def test_reused_pid_of_another_process_survives(self):
        with tempfile.TemporaryDirectory() as tmp:
            process = self.spawn(tmp, 'app.polarbear')
            self.stop(tmp, process.pid)
            time.sleep(0.2)
            self.assertIsNone(process.poll())
            self.assertFalse((Path(tmp) / 'pid').exists())

    def test_previous_bus_is_stopped(self):
        with tempfile.TemporaryDirectory() as tmp:
            process = self.spawn(tmp, 'dbus-daemon')
            self.stop(tmp, process.pid)
            self.assertIsNotNone(process.wait(timeout=5))

    def test_malformed_pidfile_is_ignored(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.stop(tmp, '-1')
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_interrupted_package_work_is_finished(self):
        for name, status, updates, runs in (
            ("whole", "install ok installed", [], False),
            ("removed", "deinstall ok config-files", [], False),
            ("killed while configuring", "install ok half-configured", [], True),
            ("killed while unpacking", "install ok installed", ["0001"], True),
        ):
            with self.subTest(name), tempfile.TemporaryDirectory() as tmp:
                db = Path(tmp) / "db"
                (db / "updates").mkdir(parents=True)
                (db / "status").write_text(f"Package: demo\nStatus: {status}\n")
                for update in updates:
                    (db / "updates" / update).touch()
                dpkg = Path(tmp) / "dpkg"
                dpkg.write_text(f'#!/bin/sh\necho "$@" > {tmp}/ran\n')
                dpkg.chmod(0o755)
                env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"])
                script = FUNCTIONS + f"\nlog={tmp}/log\nfinish_packages {db}"
                subprocess.run(["/bin/sh", "-c", script], env=env, check=True)
                self.assertEqual((Path(tmp) / "ran").exists(), runs)

    def test_arch_guest_matches_omarchy_os_release(self):
        with tempfile.TemporaryDirectory() as tmp:
            os_release = Path(tmp) / 'os-release'
            for distro, expected in (('omarchy', 0), ('arch', 0), ('archarm', 0), ('debian', 1)):
                os_release.write_text(f'ID={distro}\n')
                script = FUNCTIONS.replace('/usr/lib/os-release /etc/os-release', str(os_release)) + '\narch_guest'
                res = subprocess.run(['/bin/sh', '-c', script], capture_output=True, text=True)
                self.assertEqual(res.returncode, expected, distro)

    def test_stop_waits_for_portal_bus_to_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            marker = directory / 'exited'
            # Stub pkill/pgrep to simulate portal-bus taking ~150 ms to release its socket.
            (directory / 'pkill').write_text(
                f'#!/bin/sh\ncase "$*" in */usr/local/lib/portal/portal-bus*) (sleep 0.15; touch "{marker}") & exit 0 ;; esac\nexit 1\n'
            )
            (directory / 'pgrep').write_text(
                f'#!/bin/sh\n[ ! -e "{marker}" ]\n'
            )
            (directory / 'pkill').chmod(0o755)
            (directory / 'pgrep').chmod(0o755)
            env = dict(os.environ, PATH=str(directory) + os.pathsep + os.environ['PATH'])
            script = FUNCTIONS + f'\npidfile={directory}/pid\nsocket={directory}/socket\nstop'
            res = subprocess.run(['/bin/sh', '-c', script], env=env, capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertTrue(marker.exists())


if __name__ == '__main__':
    unittest.main()
