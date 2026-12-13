import runpy
from pathlib import Path
import tempfile
import unittest


bench = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/kde_chooser_bench.py"))


class ChooserBenchmarkTests(unittest.TestCase):
    def test_route_is_explicit_and_paths_are_arguments(self):
        folder = Path("folder with spaces")
        command = bench["command"]
        self.assertEqual(command("native", folder, False, None),
                         ["kdialog", "--getopenfilename", "folder with spaces/"])
        self.assertEqual(command("portal", folder, True, None)[-2:], ["SaveFile", str(folder)])
        with self.assertRaises(ValueError):
            command("flatpak", folder, False, None)
        self.assertEqual(command("flatpak", folder, False, "org.example.Test")[:4],
                         ["flatpak", "run", "--command=python3", "org.example.Test"])
        compile(bench["PORTAL"], "<client>", "exec")

    def test_idle_cpu_does_not_count_a_reused_pid(self):
        with tempfile.TemporaryDirectory() as root:
            proc = Path(root)
            process = proc / "44"
            process.mkdir()
            (process / "cmdline").write_bytes(b"/loader\0/usr/lib/xdg-desktop-portal-kde\0")
            def snapshot(start, ticks):
                fields = ["0"] * 20
                fields[11], fields[12], fields[19] = str(ticks), "2", str(start)
                (process / "stat").write_text("44 (worker) " + " ".join(fields))
                return bench["processes"](proc)
            before = snapshot(5, 100)
            self.assertEqual(bench["idle_cpu"](before, snapshot(5, 125), 10, 100),
                             {"xdg-desktop-portal-kde": 2.5})
            self.assertEqual(bench["idle_cpu"](before, snapshot(6, 175), 10, 100), {})
