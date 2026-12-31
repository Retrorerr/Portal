import ast
import base64
import contextlib
import io
import runpy
import shutil
import socket
import struct
from unittest.mock import Mock, patch
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ASSETS = Path(__file__).resolve().parents[1] / "assets"


class GuestBoundaries(unittest.TestCase):
    def test_anland_ships_the_display_abi_its_backend_requires(self):
        reader = shutil.which("readelf") or shutil.which("llvm-readelf")
        if not reader:
            self.skipTest("requires readelf")

        def dynamic(name):
            return subprocess.check_output(
                [reader, "-d", ASSETS / "guest-arm64" / name], text=True,
                env=dict(os.environ, LC_ALL="C"),
            )

        backend = dynamic("portal-aquamarine.so")
        library = dynamic("portal-libdisplay-info.so")
        self.assertRegex(backend, r"NEEDED.*\[libdisplay-info\.so\.3\]")
        self.assertRegex(library, r"SONAME.*\[libdisplay-info\.so\.3\]")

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
            # A service ignores SIGPIPE (bit 12), a scope keeps the caller's setting.
            for scope, expected in (([], True), (["--scope"], False)):
                mask = run("--wait", *scope, "--", "grep", "SigIgn", "/proc/self/status").stdout.split()[1]
                self.assertEqual(bool(int(mask, 16) & 1 << 12), expected, scope)
            self.assertNotEqual(run("--uid=0", "--", "true").returncode, 0)
            self.assertNotEqual(run("--scope", "--property=User=root", "--", "true").returncode, 0)
            self.assertNotEqual(run("--scope", "-p", "User=root", "--", "true").returncode, 0)
            # Omarchy's log out, reboot and shut down run with a time limit.
            for limit in ("30s", "infinity", "1min 30s", "90", "500ms"):
                self.assertEqual(run("--wait", f"--property=RuntimeMaxSec={limit}", "--", "true").returncode, 0, limit)
            for limit in ("soon", "", "5 parsecs", "0"):
                self.assertNotEqual(run("--wait", f"--property=RuntimeMaxSec={limit}", "--", "true").returncode, 0, limit)
            self.assertEqual(run("--wait", "-pRuntimeMaxSec=1", "sleep", "20").returncode, 124)
            self.assertEqual(run("-pRuntimeMaxSec=30s", "/does/not/exist").returncode, 127)
            result = run("--scope", "--property=OOMPolicy=continue", "--slice=app-graphical.slice",
                         "--quiet", "--collect", "--same-dir", "--", "printf", "%s", "two words")
            self.assertEqual((result.returncode, result.stdout), (0, "two words"))
            # The arguments app2unit puts in front of every app it launches.
            result = run("--scope", "--same-dir", "--property=After=graphical-session.target",
                         "--property=PartOf=graphical-session.target",
                         "--property=SourcePath=/usr/share/applications/app.desktop",
                         "--unit=app-printf-1.scope", "--description=printf", "--quiet", "--collect",
                         "--", "printf", "%s", "two words")
            self.assertEqual((result.returncode, result.stdout), (0, "two words"))
            result = run("--scope", "--property=StandardOutput=null", "-p", "StandardError=null", "--",
                         "sh", "-c", "echo out; echo err >&2")
            self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))
            result = run("--wait", "--working-directory", work, "--setenv=VALUE=hello", "--setenv=PATH", "--",
                         "sh", "-c", 'echo "$PWD $VALUE"; exit 7')
            self.assertEqual(result.returncode, 7)
            self.assertEqual(result.stdout.strip(), work + " hello")
            self.assertEqual(run("--unit=desktop", "--", "/bin/true").returncode, 0)
            # Joined and attached short options, and settings with an equivalent here.
            for args, expected in (
                    (["-qdP", "-EVALUE=a b", "--", "sh", "-c", 'echo "$VALUE"'], "a b\n"),
                    (["--scope", "-pNice=3", "--slice", "app.slice", "nice"], "3\n"),
                    (["--scope", "-p", "WorkingDirectory=/usr", "-p", "Environment=A=1", "sh", "-c", "echo $PWD$A"], "/usr1\n"),
                    (["--pty", "--nice", "4", "--expand-environment=no", "nice"], "4\n"),
                    (["--scope", "-p", "MemoryMax=1G", "--property=StandardOutput=journal", "echo", "ran"], "ran\n")):
                result = run(*args)
                self.assertEqual((result.returncode, result.stdout), (0, expected), args)
            self.assertNotEqual(run("--nice=4", "/does/not/exist").returncode, 0)
            # -G is --collect. It must not make the caller wait for the program.
            import time
            started = time.monotonic()
            self.assertEqual(run("-G", "sleep", "5").returncode, 0)
            self.assertLess(time.monotonic() - started, 3)
            log_path = Path(work) / "portal-systemd-run.log"
            log_path.unlink(missing_ok=True)
            marker = Path(work) / "detached-ok"
            result = run("--quiet", "--collect", "--unit=browser",
                         "--property=StandardOutput=null", "--property=StandardError=null",
                         "sh", "-c", f"echo noisy; echo noisy >&2; touch '{marker}'")
            self.assertEqual(result.returncode, 0)
            for _ in range(40):
                if marker.exists():
                    break
                time.sleep(0.05)
            self.assertTrue(marker.exists())
            self.assertFalse(log_path.exists())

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

    def test_wayland_v2_ready_marker_and_field_switch_reset_private(self):
        bridge = runpy.run_path(str(ASSETS / "portal-ime-bridge.py"))

        def wl_global(name, iface):
            raw = iface.encode() + b"\0"
            pad = b"\0" * (((len(raw) + 3) // 4) * 4 - len(raw))
            body = struct.pack("<II", name, len(raw)) + raw + pad + struct.pack("<I", 1)
            return struct.pack("<II", 2, ((8 + len(body)) << 16) | 0) + body

        def wl_msg(obj_id, opcode, body=b""):
            return struct.pack("<II", obj_id, ((8 + len(body)) << 16) | opcode) + body

        registry = (
            wl_global(1, "wl_seat")
            + wl_global(2, "zwp_input_method_manager_v2")
            + wl_msg(3, 0, struct.pack("<I", 1))
        )
        ready_sync = wl_msg(9, 0, struct.pack("<I", 2))
        # Field 1: password field activates.
        field1 = wl_msg(6, 0) + wl_msg(6, 4, struct.pack("<II", 0, 8)) + wl_msg(6, 5)
        # Direct switch to Field 2 (deactivate + activate in one done, no content_type).
        field2 = wl_msg(6, 1) + wl_msg(6, 0) + wl_msg(6, 5)
        # Deactivate cleanly.
        end = wl_msg(6, 1) + wl_msg(6, 5)

        sock = Mock()
        sock.recv.side_effect = [registry, ready_sync + field1, field2, end, b""]
        written = []
        with tempfile.TemporaryDirectory() as work, contextlib.ExitStack() as stack:
            ready_path = Path(work) / "ime-ready"
            stack.enter_context(patch.dict(os.environ, {
                "WAYLAND_DISPLAY": "wayland-1",
                "XDG_RUNTIME_DIR": work,
                "PORTAL_IME_READY_FILE": str(ready_path),
            }, clear=False))
            os.environ.pop("WAYLAND_SOCKET", None)
            stack.enter_context(patch.object(bridge["socket"], "socket", return_value=sock))
            stack.enter_context(patch("time.monotonic_ns", side_effect=[100, 100]))
            stack.enter_context(patch("select.select", side_effect=[
                ([sock], [], []), ([sock], [], []), ([sock], [], []), ([sock], [], []), ([sock], [], [])]))
            for name in ["mkfifo", "chmod", "close"]:
                stack.enter_context(patch("os." + name))
            stack.enter_context(patch("os.open", return_value=7))
            stack.enter_context(patch("os.write", side_effect=lambda fd, data: written.append(data) or len(data)))
            bridge["run_v2"](Mock())
            self.assertTrue(ready_path.is_file())
        events = [item.decode() for item in written if item.startswith((b"ACTIVATE:", b"PRIVATE:", b"DEACTIVATE:"))]
        self.assertEqual(events, [
            "ACTIVATE:wayland:100:0\n",
            "PRIVATE:wayland:100:1\n",
            "ACTIVATE:wayland:101:0\n",
            "DEACTIVATE:wayland:101:0\n",
        ])

    def test_wayland_v2_unavailable_does_not_mark_ready(self):
        bridge = runpy.run_path(str(ASSETS / "portal-ime-bridge.py"))

        def wl_global(name, iface):
            raw = iface.encode() + b"\0"
            pad = b"\0" * (((len(raw) + 3) // 4) * 4 - len(raw))
            body = struct.pack("<II", name, len(raw)) + raw + pad + struct.pack("<I", 1)
            return struct.pack("<II", 2, ((8 + len(body)) << 16) | 0) + body

        def wl_msg(obj_id, opcode, body=b""):
            return struct.pack("<II", obj_id, ((8 + len(body)) << 16) | opcode) + body

        registry = (
            wl_global(1, "wl_seat")
            + wl_global(2, "zwp_input_method_manager_v2")
            + wl_msg(3, 0, struct.pack("<I", 1))
        )
        rejected = wl_msg(6, 6) + wl_msg(9, 0, struct.pack("<I", 2))
        sock = Mock()
        sock.recv.side_effect = [registry, rejected]
        with tempfile.TemporaryDirectory() as work, contextlib.ExitStack() as stack:
            ready_path = Path(work) / "ime-ready"
            stack.enter_context(patch.dict(os.environ, {
                "WAYLAND_DISPLAY": "wayland-1",
                "XDG_RUNTIME_DIR": work,
                "PORTAL_IME_READY_FILE": str(ready_path),
            }, clear=False))
            os.environ.pop("WAYLAND_SOCKET", None)
            stack.enter_context(patch.object(bridge["socket"], "socket", return_value=sock))
            stack.enter_context(patch("select.select", side_effect=[([sock], [], []), ([sock], [], [])]))
            for name in ["mkfifo", "chmod", "close"]:
                stack.enter_context(patch("os." + name))
            stack.enter_context(patch("os.open", return_value=7))
            bridge["run_v2"](Mock())
            self.assertFalse(ready_path.exists())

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

    def test_a_hyprland_session_that_cannot_start_says_why(self):
        launcher = (ASSETS / "localdesktop-startplasma.sh").read_text()
        # From the shared checks to the end of the desktop choice.
        choice = launcher[launcher.index("session_check() {"):launcher.index("# Package versions make")]
        for os_release, name in (("omarchy", "omarchy-check"), ("archarm", "hyprland-check")):
            for passes in (True, False):
                with self.subTest(name=name, passes=passes), tempfile.TemporaryDirectory() as work:
                    root = Path(work)
                    check = root / "session"
                    check.write_text("#!/bin/sh\necho 'first line' >&2\n" + (
                        "exit 0\n" if passes else f"echo '{name}: a part is missing' >&2\nexit 1\n"))
                    check.chmod(0o755)
                    (root / "os-release").write_text(f"ID={os_release}\n")
                    script = (choice
                              .replace("/usr/local/lib/portal/portal-omarchy-session", "./session")
                              .replace("/usr/local/lib/portal/portal-hyprland-session", "./session")
                              .replace("/etc/os-release /usr/lib/os-release", "./os-release"))
                    env = dict(os.environ, session_log="log", failure_marker="plasma-failed",
                               attempt_id="current", ANLAND_SOCKET="socket", arch_shell_choice="vanilla",
                               launcher="./no-plasma")
                    result = subprocess.run(["bash", "-c", script], cwd=work, env=env, timeout=5)
                    self.assertEqual(result.returncode, 0 if passes else 1)
                    self.assertIn("first line", (root / "log").read_text())
                    self.assertEqual((root / "plasma-failed").exists(), not passes)
                    if not passes:
                        reason = (root / "plasma-failed").read_text()
                        self.assertTrue(reason.startswith(f"reason={name} detail={name}: a part is missing "), reason)

    def test_portals_commands_stay_ahead_of_the_systems(self):
        portal = "/usr/local/lib/portal/kde-bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        cases = {
            # As Caelestia's script leaves it, and a second reading of that.
            f"/usr/bin:{portal}:/usr/games": f"{portal}:/usr/games",
            f"{portal}:/usr/games": f"{portal}:/usr/games",
            # The user's own folders keep their place.
            f"/home/a b/bin:/usr/bin:{portal}:/opt/x/bin": f"/home/a b/bin:{portal}:/opt/x/bin",
            "/home/me/bin": "/home/me/bin",
        }
        for before, after in cases.items():
            with self.subTest(before=before):
                script = f'PATH="$1"; set -eu; {(ASSETS / "portal-session-path.sh").read_text()}\necho "$PATH"'
                result = subprocess.run(["/bin/sh", "-c", script, "sh", before],
                                        capture_output=True, text=True, timeout=5)
                self.assertEqual(result.stdout.strip(), after, result.stderr)

    def test_a_slow_start_gets_more_time_only_while_it_works(self):
        launcher = (ASSETS / "localdesktop-startplasma.sh").read_text()
        wait = launcher[launcher.index("\nready=0\nwaited=0\n"):launcher.index('\nif [ "$ready" -ne 1 ]; then')]
        # Ticks per second the session uses, and when it gives up or is done.
        for ticks, stops, waited in ((0, 0, 120), (100, 0, 300), (100, 150, 150)):
            with self.subTest(ticks=ticks, stops=stops), tempfile.TemporaryDirectory() as work:
                script = (
                    "session_pid=$$ attempt_id=a crash_marker=c ready_marker=r display_paused=p session_log=log\n"
                    f"session_cpu() {{ echo $((waited * {ticks})); }}\n"
                    f'sleep() {{ [ "$waited" -ne {stops - 1} ] || echo frame > r; }}\n'
                    f'{wait}\necho "$waited $ready"\n')
                result = subprocess.run(["bash", "-c", script], cwd=work, capture_output=True, text=True, timeout=30)
                self.assertEqual(result.stdout.split(), [str(waited), "1" if stops else "0"], result.stderr)

    def kept(self, root, *args, script=None):
        """Run the kept-Hyprland helper on a stand-in system under root."""
        text = (ASSETS / "portal-hyprland-kept.sh").read_text().replace("/usr/", f"{root}/usr/")
        (root / "kept.sh").write_text(text)
        env = dict(os.environ, HOME=str(root / "home"), XDG_STATE_HOME=str(root / "home/state"),
                   XDG_RUNTIME_DIR=str(root / "run"), ANLAND_SOCKET="socket",
                   PATH=f"{root}/bin:{os.environ['PATH']}")
        command = ["bash", str(root / "kept.sh"), *args] if script is None else [
            "bash", "-uc", f". {root}/kept.sh\nportal={root}/usr/local/lib/portal\n"
                           f"compositor={root}/usr/bin/Hyprland\nanland_dir=$portal/anland\n{script}"]
        return subprocess.run(command, env=env, capture_output=True, text=True, timeout=20)

    def test_last_working_hyprland_is_kept_and_used(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            for d in ("home", "run", "bin", "usr/bin", "usr/lib", "usr/local/lib/portal/anland"):
                (root / d).mkdir(parents=True)
            anland = root / "usr/local/lib/portal/anland/libaquamarine.so.15"
            for path, text in ((root / "usr/bin/Hyprland", "one"), (root / "usr/bin/hyprctl", "ctl"),
                               (root / "usr/bin/start-hyprland", "start"), (anland, "portal"),
                               (root / "usr/lib/libaquamarine.so.15", "arch"),
                               (root / "usr/lib/libhyprutils.so.9", "utils"),
                               (root / "usr/lib/libstdc++.so.6", "runtime")):
                path.write_text(text)
                path.chmod(0o755)
            (root / "bin/ldd").write_text(f"""#!/bin/sh
[ -e {root}/ldd-fails ] && [ "$1" = -r ] && echo 'undefined symbol: gone'
echo '  libaquamarine.so.15 => {anland} (0x1)'
echo '  libhyprutils.so.9 => {root}/usr/lib/libhyprutils.so.9 (0x2)'
echo '  libstdc++.so.6 => {root}/usr/lib/libstdc++.so.6 (0x3)'
echo '  /lib/ld-linux-aarch64.so.1 => {root}/usr/lib/libstdc++.so.6 (0x4)'
""")
            (root / "bin/ldd").chmod(0o755)
            choose = ('works() { [ ! -e broken ]; }\nhyprland_choose works driver || exit 9\n'
                      'hyprland_kept_note; echo "$compositor|$anland_dir"')
            choose = choose.replace("broken", str(root / "broken"))
            copy = root / "home/state/portal/hyprland/copy"
            installed = f"{root}/usr/bin/Hyprland"

            # Nothing kept yet: a broken one has nothing to fall back to.
            (root / "broken").touch()
            self.assertEqual(self.kept(root, script=choose).returncode, 9)
            self.assertNotEqual(self.kept(root, "--failed").returncode, 0)
            (root / "broken").unlink()

            result = self.kept(root, "--save")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((copy / "Hyprland").read_text(), "one")
            self.assertEqual([p.name for p in (copy / "lib").iterdir()], ["libhyprutils.so.9"])
            self.assertIn(installed, self.kept(root, script=choose).stdout)
            # The one that was kept closing again isn't helped by its copy.
            self.assertNotEqual(self.kept(root, "--failed").returncode, 0)

            # An update breaks it: the check says so, or it closes when started.
            (root / "usr/bin/Hyprland").write_text("two")
            (root / "usr/lib/libhyprutils.so.9").unlink()
            (root / "broken").touch()
            result = self.kept(root, script=choose)
            self.assertIn(f"{copy}/Hyprland|{copy}/anland:", result.stdout, result.stderr)
            self.assertTrue((copy.parent / "use/libhyprutils.so.9").exists())
            (root / "broken").unlink()
            self.assertIn(installed, self.kept(root, script=choose).stdout)
            self.assertEqual(self.kept(root, "--failed").returncode, 0)
            self.assertIn(f"{copy}/Hyprland", self.kept(root, script=choose).stdout)
            # What runs from the copy is never kept as a new one.
            self.assertEqual(self.kept(root, "--save").returncode, 0)
            self.assertEqual((copy / "Hyprland").read_text(), "one")

            # The next update is tried again, and replaces the copy once it works.
            (root / "usr/bin/Hyprland").write_text("three")
            (root / "usr/lib/libhyprutils.so.9").write_text("utils")
            self.assertIn(installed, self.kept(root, script=choose).stdout)
            self.assertEqual(self.kept(root, "--save").returncode, 0)
            self.assertEqual((copy / "Hyprland").read_text(), "three")

            # A copy that can't load isn't started.
            (root / "usr/bin/Hyprland").write_text("fourth")
            (root / "broken").touch()
            (root / "ldd-fails").touch()
            self.assertEqual(self.kept(root, script=choose).returncode, 9)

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

    def test_omarchy_gpu_overlay_stages_validates_and_fixes_permissions(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            base = root / "gpu"
            bin_dir = root / "bin"
            bin_dir.mkdir()
            script = root / "portal-omarchy-gpu.sh"
            script.write_text((ASSETS / "portal-omarchy-gpu.sh").read_text().replace(
                "base=/usr/local/lib/portal/gpu", f"base={base}"
                # The stub sudo below doesn't make anyone root, so as a normal
                # user the script would call it again for ever.
            ).replace("(( EUID != 0 ))", "false"))
            script.chmod(0o755)

            def write_overlay(path: Path, valid: bool = True):
                for rel in (
                    "usr/lib/libgallium-1.so",
                    "usr/lib/dri/kgsl_dri.so",
                    "usr/lib/gbm/dri_gbm.so",
                    "usr/lib/libEGL_mesa.so.0",
                    "usr/lib/libgbm.so.1",
                    "usr/lib/libvulkan_freedreno.so",
                    "usr/bin/Xwayland",
                    "usr/bin/faked",
                    "usr/lib/libfakeroot/libfakeroot-0.so",
                    "usr/share/vulkan/icd.d/freedreno_icd.aarch64.json",
                ):
                    target = path / rel
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_text('{"library_path":"/usr/lib/libvulkan_freedreno.so"}\n')
                fakeroot_bin = path / "usr/bin/fakeroot"
                fakeroot_bin.write_text("#!/bin/sh\nPREFIX=/usr\n")
                fakeroot_bin.chmod(0o755)
                if valid:
                    (path / ".complete").touch()
                    (path / ".android-ipc").touch()

            # Build a fake package archive containing the overlay files.
            pkg_src = root / "pkg_src"
            write_overlay(pkg_src, valid=False)
            pkg_tar = root / "fake-1-aarch64.pkg.tar.zst"
            subprocess.run(["tar", "-cf", str(pkg_tar), "-C", str(pkg_src), "usr"], check=True)

            # Stub pacman, bsdtar, ldd, sudo so install runs offline as non-root.
            downloads = root / "downloads"

            def publish(version: str, extra: str = ""):
                name = f"mesa-{version}-aarch64.pkg.tar.zst"
                (bin_dir / "pacman").write_text(f"""#!/bin/sh
all="$*"
while [ $# -gt 0 ]; do
    if [ "$1" = "--cachedir" ]; then cache="$2"; shift 2; continue; fi
    if [ "$1" = "--config" ]; then conf="$2"; shift 2; continue; fi
    shift
done
case "$all" in
    {extra}
    *" -Spdd "*) echo "{name}" ;;
    *" -Swdd "*) echo {version} >> {downloads}; cp {pkg_tar} "$cache/{name}" ;;
esac
""")
                (bin_dir / "pacman").chmod(0o755)

            publish("2-1")
            (bin_dir / "bsdtar").write_text("""#!/bin/sh
file="" dest=""
while [ $# -gt 0 ]; do
    case "$1" in
        -xf) file="$2"; shift 2 ;;
        -C) dest="$2"; shift 2 ;;
        *) shift ;;
    esac
done
tar -xf "$file" -C "$dest" usr
""")
            (bin_dir / "ldd").write_text("""#!/bin/sh
case "$*" in
    *"$FAIL_MATCH"*)
        if [ -n "$FAIL_MATCH" ]; then
            echo "undefined symbol: broken_abi ($*)"
            exit 0
        fi ;;
esac
echo "libc.so.6 => /usr/lib/libc.so.6"
""")
            (bin_dir / "sudo").write_text('#!/bin/sh\n[ "$1" = "-n" ] && shift\nexec "$@"\n')
            for name in ("bsdtar", "ldd", "sudo"):
                (bin_dir / name).chmod(0o755)

            env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}", FAIL_MATCH="")
            # Run with permissive umask 0000 to prove the script enforces 0755.
            res = subprocess.run(
                ["bash", "-c", f'umask 0000; "{script}" --install'],
                env=env, capture_output=True, text=True,
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            live = base / "mesa-2-1"
            self.assertEqual(os.readlink(base / "current"), "mesa-2-1")
            self.assertEqual(base.stat().st_mode & 0o777, 0o755)
            self.assertEqual(live.stat().st_mode & 0o777, 0o755)
            self.assertIn(f"PREFIX={live}/usr", (live / "usr/bin/fakeroot").read_text())
            self.assertIn(f'"{live}/usr/lib/libvulkan_freedreno.so"',
                          (live / "usr/share/vulkan/icd.d/freedreno_icd.aarch64.json").read_text())

            # Keep live intact when a staged overlay fails IPC validation.
            (live / ".sentinel").write_text("keep")
            publish("3-1")
            res = subprocess.run(
                ["bash", str(script), "--install"],
                env=dict(env, FAIL_MATCH="libfakeroot-0.so"),
                capture_output=True, text=True,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertFalse((base / "mesa-3-1.partial").exists())
            self.assertFalse((base / "mesa-3-1").exists())
            self.assertEqual(os.readlink(base / "current"), "mesa-2-1")
            self.assertTrue((live / ".sentinel").exists())

            # A library newer than Omarchy's is kept beside the overlay.
            lib_src = root / "lib_src"
            (lib_src / "usr/lib").mkdir(parents=True)
            (lib_src / "usr/lib/libdisplay-info.so.0.4.0").write_text("new abi")
            os.symlink("libdisplay-info.so.0.4.0", lib_src / "usr/lib/libdisplay-info.so.4")
            lib_tar = root / "lib.pkg.tar.xz"
            subprocess.run(["tar", "-cf", str(lib_tar), "-C", str(lib_src), "usr"], check=True)
            plain_ldd = (bin_dir / "ldd").read_text()
            (bin_dir / "ldd").write_text("""#!/bin/sh
if [ -e "$LD_LIBRARY_PATH/libdisplay-info.so.4" ]; then
    echo "libdisplay-info.so.4 => $LD_LIBRARY_PATH/libdisplay-info.so.4"
else
    echo "libdisplay-info.so.4 => not found"
fi
""")
            publish("4-1", extra=f"""*"libdisplay-info.so=4-64"*)
        grep -q "SigLevel = Required" "$conf" || exit 1
        cp {lib_tar} "$cache/libdisplay-info-0.4.0-1-aarch64.pkg.tar.xz" ;;""")
            res = subprocess.run(["bash", str(script), "--install"], env=env,
                                 capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(os.readlink(base / "current"), "mesa-4-1")
            supplied = base / "current/usr/lib/libdisplay-info.so.4"
            self.assertFalse(supplied.is_symlink())
            self.assertEqual(supplied.read_text(), "new abi")
            (bin_dir / "ldd").write_text(plain_ldd)

            def run(action: str, **extra):
                return subprocess.run(["bash", str(script), action], env=dict(env, **extra),
                                      capture_output=True, text=True)

            # Nothing newer: --update downloads nothing and changes nothing.
            downloads.unlink()
            res = run("--update")
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertFalse(downloads.exists())
            self.assertFalse(os.path.lexists(base / "next"))

            # A newer overlay waits for the next session, which takes it and
            # keeps the one it replaced.
            publish("5-1")
            res = run("--update")
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(os.readlink(base / "current"), "mesa-4-1")
            self.assertEqual(os.readlink(base / "next"), "mesa-5-1")
            self.assertEqual(run("--update").returncode, 0)
            self.assertEqual(downloads.read_text(), "5-1\n")
            res = run("--ensure")
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(os.readlink(base / "current"), "mesa-5-1")
            self.assertFalse(os.path.lexists(base / "next"))
            self.assertTrue((base / "mesa-4-1").is_dir())

            # One that no longer loads by then is dropped; the current stays.
            publish("6-1")
            self.assertEqual(run("--update").returncode, 0)
            res = run("--ensure", FAIL_MATCH="mesa-6-1")
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(os.readlink(base / "current"), "mesa-5-1")
            self.assertFalse((base / "mesa-6-1").exists())
            self.assertFalse(os.path.lexists(base / "next"))

            # --check must also reject an overlay whose faked ELF fails ldd -r.
            res = subprocess.run(
                ["bash", str(script), "--check"],
                env=dict(env, FAIL_MATCH="usr/bin/faked"),
                capture_output=True, text=True,
            )
            self.assertNotEqual(res.returncode, 0)

    def test_omarchy_session_checks_overlay_before_ldd_and_enforces_ime_env(self):
        session_src = (ASSETS / "portal-omarchy-session.sh").read_text()
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            portal = root / "portal"
            anland = portal / "anland"
            gpu = portal / "gpu/current"
            bin_dir = root / "bin"
            for d in (anland, gpu / "usr/lib", bin_dir):
                d.mkdir(parents=True)
            (anland / "libaquamarine.so.15").write_text("anland")
            shutil.copy(ASSETS / "portal-hyprland-kept.sh", portal)
            (root / "Hyprland").write_text("hypr")
            (root / "start-hyprland").write_text("start")
            (root / "omarchy-version").write_text("4.6.1\n")
            (root / "sys-aquamarine.so.15").write_text("sys")
            events = root / "events.log"

            gpu_helper = portal / "portal-omarchy-gpu"
            gpu_helper.write_text(f"""#!/bin/sh
echo "gpu:$1" >> "{events}"
""")
            gpu_helper.chmod(0o755)
            (bin_dir / "ldd").write_text(f"""#!/bin/sh
echo "ldd:$LD_LIBRARY_PATH:$*" >> "{events}"
if [ "$1" = "-r" ]; then
    [ "$FAIL_ANLAND_LDD" = "1" ] && echo "undefined symbol: foo"
    echo "libgbm.so.1 => {gpu}/usr/lib/libgbm.so.1"
else
    echo "libaquamarine.so.15 => {anland}/libaquamarine.so.15"
fi
""")
            (bin_dir / "nm").write_text("""#!/bin/sh
echo "0000000000000000 0000000000000080 V vtable for Aquamarine::IOutput"
if [ "$MISSING_SYM" != "1" ] || [ "$5" != "$ANLAND_LIB" ]; then
    echo "0000000000000000 0000000000000010 T Aquamarine::IOutput::test()"
fi
""")
            for name in ("ldd", "nm"):
                (bin_dir / name).chmod(0o755)

            rewritten = (
                session_src
                .replace("portal=/usr/local/lib/portal", f"portal={portal}")
                .replace("compositor=/usr/bin/Hyprland", f"compositor={root / 'Hyprland'}")
                .replace("/usr/bin/start-hyprland", str(root / "start-hyprland"))
                .replace("/usr/share/omarchy/version", str(root / "omarchy-version"))
                .replace("/usr/lib/libaquamarine.so.15", str(root / "sys-aquamarine.so.15"))
            )
            script = root / "portal-omarchy-session.sh"
            script.write_text(rewritten)
            script.chmod(0o755)

            env = dict(
                os.environ,
                PATH=f"{bin_dir}:{os.environ['PATH']}",
                ANLAND_SOCKET="/tmp/anland.sock",
                ANLAND_LIB=str(anland / "libaquamarine.so.15"),
                XDG_STATE_HOME=str(root / "state"),
            )
            res = subprocess.run(["bash", str(script), "--check"], env=env, capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, res.stderr)
            lines = events.read_text().splitlines()
            self.assertEqual(len(lines), 3)
            self.assertTrue(lines[0].startswith("ldd:"))
            self.assertEqual(lines[1], "gpu:--ensure")
            self.assertEqual(lines[2], f"ldd:{anland}:{gpu}/usr/lib:-r {anland}/libaquamarine.so.15")

            # What was checked is not checked again until something it depends on
            # changes, and a desktop that then fails to start is.
            def check(**extra):
                return subprocess.run(["bash", str(script), "--check"], env=dict(env, **extra),
                                      capture_output=True, text=True)

            self.assertEqual(check(MISSING_SYM="1").returncode, 0)
            self.assertEqual(len(events.read_text().splitlines()), 3)
            subprocess.run(["bash", str(portal / "portal-hyprland-kept.sh"), "--failed"], env=env)
            self.assertNotEqual(check(MISSING_SYM="1").returncode, 0)

            # Missing vtable/method ABI mismatch must be rejected cleanly.
            res = subprocess.run(
                ["bash", str(script), "--check"],
                env=dict(env, MISSING_SYM="1"),
                capture_output=True, text=True,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("Aquamarine::IOutput::test()", res.stderr)

            # Undefined symbol against GPU overlay must be rejected cleanly.
            res = subprocess.run(
                ["bash", str(script), "--check"],
                env=dict(env, FAIL_ANLAND_LDD="1"),
                capture_output=True, text=True,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("no longer loads", res.stderr)

            # System fcitx env defaults must yield to Portal Wayland IME, while
            # explicit user env overrides still win.
            sys_env = root / "sys-env.d"
            user_env = root / "user-cfg/environment.d"
            sys_env.mkdir(parents=True)
            user_env.mkdir(parents=True)
            (sys_env / "10-omarchy-fcitx.conf").write_text(
                "QT_IM_MODULE=fcitx\nSDL_IM_MODULE=fcitx\nXMODIFIERS=@im=fcitx\nINPUT_METHOD=fcitx\n"
            )
            env_block = session_src.split('. "$portal/portal-environment.sh"\n', 1)[1].split("\nexport OMARCHY_PATH", 1)[0]
            env_block = env_block.replace("/usr/lib/environment.d", str(sys_env))
            for number, path in enumerate(("/usr/share/uwsm/env.d", "/usr/local/lib/environment.d", "/etc/environment.d")):
                env_block = env_block.replace(path, str(root / f"empty{number}"))
            probe = (
                f"set -u\n. {ASSETS / 'portal-environment.sh'}\n{env_block}\n"
                'printf "%s|%s|%s|%s|%s\\n" "$QT_IM_MODULE" "$QT_IM_MODULES" '
                '"${SDL_IM_MODULE:-}" "${XMODIFIERS:-}" "${INPUT_METHOD:-}"\n'
            )
            base_env = {"PATH": os.environ["PATH"], "HOME": str(root), "XDG_CONFIG_HOME": str(root / "user-cfg")}
            res = subprocess.run(["bash", "-c", probe], env=base_env, capture_output=True, text=True, check=True)
            self.assertEqual(res.stdout.strip(), "wayland|wayland|||")

            (user_env / "99-user.conf").write_text("QT_IM_MODULE=fcitx\nXMODIFIERS=@im=fcitx\n")
            res = subprocess.run(["bash", "-c", probe], env=base_env, capture_output=True, text=True, check=True)
            self.assertEqual(res.stdout.strip(), "fcitx|wayland||@im=fcitx|")

            # uwsm's own files are shell scripts, which may read what isn't set.
            (root / "user-cfg/uwsm").mkdir()
            (root / "user-cfg/uwsm/env").write_text("QT_IM_MODULES=user$NOT_SET\n")
            res = subprocess.run(["bash", "-c", probe], env=base_env, capture_output=True, text=True, check=True)
            self.assertEqual(res.stdout.strip(), "fcitx|user||@im=fcitx|")


class RunShellTests(unittest.TestCase):
    """portal-run-shell restarts a crashed shell, not one that was closed."""

    def run_shell(self, script, display="wayland-0"):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            text = (ASSETS / "portal-run-shell.sh").read_text()
            helper = root / "run"
            helper.write_text(text.replace("/var/lib/localdesktop/session", directory)
                              .replace("delay=1\n", "delay=0\n"))
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(str(root / "wayland-0"))
                subprocess.run(["sh", helper, "test", "sh", "-c", script], cwd=root, timeout=20,
                               check=True, env={**os.environ, "XDG_RUNTIME_DIR": directory,
                                                "WAYLAND_DISPLAY": display})
            log = root / "test-shell.log"
            return log.read_text() if log.exists() else ""

    def test_a_crash_restarts_and_a_clean_exit_does_not(self):
        self.assertEqual(self.run_shell("echo run; mkdir once 2>/dev/null && exit 1; exit 0"),
                         "run\nrun\n")

    def test_nothing_restarts_once_hyprland_is_gone(self):
        self.assertEqual(self.run_shell("echo run; rm wayland-0; exit 1"), "run\n")
        self.assertEqual(self.run_shell("echo run", display="gone"), "")


class PythonCommandTests(unittest.TestCase):
    """assets.rs runs these through a stub that imports them and calls main()."""

    def test_every_installed_program_has_a_main_and_no_import_effects(self):
        guest = ASSETS.parent / "src/android/guest"
        setup = "".join((guest / f"{name}.rs").read_text(encoding="utf-8") for name in ("assets", "session_files"))
        self.assertIn("from {module} import main", setup)
        for name in ("portal-systemctl", "portal-ime-bridge", "portal-ibus-engine", "portal-run",
                     "portal-screen-inhibit", "portal-desktop-bridge", "localdesktop-output-scale"):
            self.assertIn(f'"{name.replace("-", "_")}"', setup)
            tree = ast.parse((ASSETS / f"{name}.py").read_text(encoding="utf-8"))
            self.assertIn("main", [n.name for n in tree.body if isinstance(n, ast.FunctionDef)], name)
