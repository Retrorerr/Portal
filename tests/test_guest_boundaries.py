import ast
import base64
import contextlib
import io
import runpy
import struct
from unittest.mock import Mock, patch
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ASSETS = Path(__file__).resolve().parents[1] / "assets"


class GuestBoundaries(unittest.TestCase):
    def test_scheduling_policy_preserves_the_kernel_time_budget(self):
        resource = Mock(RLIM_INFINITY=-1)
        with patch.dict("sys.modules", resource=resource):
            limits = runpy.run_path(str(ASSETS / "portal-scheduling.py"))["scheduling_limits"]
        unlimited = limits(-1)
        self.assertEqual(unlimited["MaxRealtimePriority"], ("i", 0))
        self.assertEqual(unlimited["MinNiceLevel"], ("i", 0))
        self.assertEqual(unlimited["RTTimeUSecMax"], ("x", (1 << 63) - 1))
        self.assertEqual(limits(200000)["RTTimeUSecMax"], ("x", 200000))

    def test_input_diagnostics_only_accept_static_categories(self):
        for name in ("portal-ibus-engine.py", "portal-ime-bridge.py"):
            source = (ASSETS / name).read_text()
            self.assertNotIn("log_file", source)
            for node in ast.walk(ast.parse(source)):
                if isinstance(node, ast.Call) and getattr(node.func, "id", "") == "log":
                    self.assertIsInstance(node.args[0], ast.Constant, (name, node.lineno))

    def test_unavailable_bwrap_never_starts_command(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "started"
            wrapper = (ASSETS / "portal-bwrap.sh").read_text().replace("/usr/bin/bwrap", "/no/bwrap")
            result = subprocess.run(["sh", "-c", wrapper, "bwrap", "--", "touch", path], capture_output=True)
            self.assertEqual(result.returncode, 126)
            self.assertFalse(path.exists())

    def test_systemd_run_setup_and_exec_errors(self):
        with tempfile.TemporaryDirectory() as work:
            def run(*args):
                return subprocess.run(["sh", ASSETS / "portal-systemd-run.sh", "--user", *args],
                                      env=dict(os.environ, XDG_RUNTIME_DIR=work), capture_output=True, text=True)
            self.assertNotEqual(run("--wait", "--working-directory=/missing/directory", "--", "pwd").returncode, 0)
            self.assertNotEqual(run("--", "/does/not/exist").returncode, 0)
            self.assertNotEqual(run("--uid=0", "--", "true").returncode, 0)
            self.assertNotEqual(run("--scope", "--property=User=root", "--", "true").returncode, 0)
            result = run("--scope", "--property=OOMPolicy=continue", "--slice=app-graphical.slice",
                         "--quiet", "--collect", "--same-dir", "--", "printf", "%s", "two words")
            self.assertEqual((result.returncode, result.stdout), (0, "two words"))
            result = run("--wait", "--working-directory", work, "--setenv=VALUE=hello", "--",
                         "sh", "-c", 'echo "$PWD $VALUE"; exit 7')
            self.assertEqual(result.returncode, 7)
            self.assertEqual(result.stdout.strip(), work + " hello")
            self.assertEqual(run("--unit=desktop", "--", "/bin/true").returncode, 0)

    def test_wayland_private_focus_and_failed_commit_do_not_leak(self):
        bridge = runpy.run_path(str(ASSETS / "portal-ime-bridge.py"))
        secret = "Portal-canary-\u00e9-\u79d8\U0001f526"
        encoded = base64.b64encode(secret.encode()).decode()
        command = f"@11:COMMIT:{encoded}\n".encode()
        preedit = f"@11:PREEDIT:{encoded}\n".encode()
        sock = Mock()
        def activate(context):
            return struct.pack("<III", 4, 12 << 16, context)
        private = struct.pack("<IIII", 5, (16 << 16) | 2, 0, 8)
        sock.recv.side_effect = [activate(5) + private, activate(6), b""]
        sent = []
        def send(data):
            if data[0] == 5 and data[4] == 1:
                raise OSError(secret)
            sent.append(data)
        sock.sendall.side_effect = send
        log = io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, WAYLAND_SOCKET="3", PORTAL_IME_DEBUG="1"))
            stack.enter_context(patch("socket.fromfd", return_value=sock))
            stack.enter_context(patch("time.monotonic_ns", side_effect=[11, 12]))
            stack.enter_context(patch("select.select", side_effect=[
                ([sock, 7], [], []), ([sock, 7], [], []), ([sock], [], [])]))
            for name in ["mkfifo", "chmod", "close"]:
                stack.enter_context(patch("os." + name))
            stack.enter_context(patch("os.open", return_value=7))
            events = stack.enter_context(patch("os.write"))
            stack.enter_context(patch("os.read", side_effect=[preedit + command, command]))
            with contextlib.redirect_stderr(log):
                bridge["main"]()
        events.assert_any_call(7, b"PRIVATE:wayland:11:1\n")
        self.assertTrue(any(secret.encode() in data for data in sent))
        self.assertFalse(any(data[0] == 6 for data in sent))
        self.assertIn("Failed to send commit_string", log.getvalue())
        self.assertNotIn(secret, log.getvalue())
        self.assertNotIn(encoded, log.getvalue())

    def test_ibus_pending_input_is_scoped_to_the_original_field(self):
        path = ASSETS / "portal-ibus-engine.py"
        scope = runpy.run_path(str(path))
        main = next(n for n in ast.parse(path.read_text()).body if getattr(n, "name", "") == "main")
        handlers = [n for n in main.body if getattr(n, "name", "") in (
            "focused_engine", "HostQueue", "enqueue", "commit_items", "handle_command")]
        exec(compile(ast.Module(handlers, type_ignores=[]), str(path), "exec"), scope)
        engine = Mock(focused=True, token=10)
        scope.update(active=[engine], queue=scope["HostQueue"](), GLib=Mock(), write_events=Mock(return_value=True))
        secret = "PRIVATE-\u6d4b\u8bd5"
        encoded = base64.b64encode(secret.encode()).decode()
        log = io.StringIO()
        with patch.dict(os.environ, PORTAL_IME_DEBUG="1"), contextlib.redirect_stderr(log):
            for command in ("PREEDIT:" + encoded, "COMMIT:" + encoded, "COMMIT:a", "ENTER", "COMMIT:" + encoded):
                scope["handle_command"]("@10:" + command)
            engine.token = 11
            scope["queue"].release()
            scope["handle_command"]("@10:COMMIT:" + encoded)
        engine.host_preedit.assert_called_once_with(secret)
        engine.host_commit.assert_called_once_with(secret)
        self.assertNotIn(secret, log.getvalue())
        self.assertNotIn(encoded, log.getvalue())

    def test_plasma_exit_requires_current_teardown(self):
        launcher = (ASSETS / "localdesktop-startplasma.sh").read_text()
        # Exercise the actual decision after wait, substituting a distinct
        # exit for the graphical recovery session.
        decision = launcher.split('trim_log "$session_log"\n')[-1].replace(
            "exec /usr/local/bin/start-localdesktop-recovery", "exit 73")
        for status, marker, declined, expected in (
            (139, None, False, 73), (0, None, False, 73),
            (139, "previous", False, 73), (139, "current", True, 73),
            (139, "current", False, 0), (0, "current", False, 0),
        ):
            with self.subTest(status=status, marker=marker, declined=declined), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "portal-logout-requested").touch()
                (root / "kwin-crash").write_text("crash evidence")
                if marker:
                    (root / "plasma-logout").write_text(marker + "\n")
                if declined:
                    (root / "portal-logout-declined").touch()
                env = dict(os.environ, state_dir=".", XDG_RUNTIME_DIR=".", attempt_id="current",
                           logout_marker="plasma-logout", failure_marker="plasma-failed",
                           crash_marker="kwin-crash", runtime="90", status=str(status),
                           clipboard_bridge_pid="")
                result = subprocess.run(["bash", "-c", decision], cwd=work, env=env, timeout=5)
                self.assertEqual(result.returncode, expected)
                self.assertEqual((root / "kwin-crash").exists(), expected == 73)
                self.assertEqual((root / "plasma-failed").exists(), expected == 73)

    def test_plasma_logout_decline_and_missing_bus_leave_session_alive(self):
        for mode in ("cancel", "unavailable", "accept"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as work:
                bus = Path(work) / "dbus-send"
                bus.write_text("""#!/bin/sh
case "$*" in
    *Shutdown.logout*) touch requested ;;
    *string:org.kde.ksmserver*)
        [ "$mode" != unavailable ] || exit 1
        if [ "$mode" != accept ] || [ ! -f requested ]; then echo 'boolean true'; fi ;;
esac
""")
                bus.chmod(0o700)
                app = """
echo logout > portal-logout.fifo
for i in $(seq 1 60); do
    [ ! -e portal-logout-declined ] || exit 17
    if [ "$mode" = accept ] && [ -e requested ]; then exit 0; fi
    sleep 0.05
done
exit 19
"""
                result = subprocess.run(["sh", ASSETS / "portal-logout.sh", "sh", "-c", app],
                    cwd=work, timeout=8, env=dict(os.environ, mode=mode, XDG_RUNTIME_DIR=work,
                                                PATH=work + ":" + os.environ["PATH"]))
                self.assertEqual(result.returncode, 0 if mode == "accept" else 17)
                self.assertEqual((Path(work) / "requested").exists(), mode != "unavailable")
                self.assertFalse((Path(work) / "portal-logout.fifo").exists())
