import os
import subprocess
import tempfile
import unittest
from pathlib import Path

LOADER = Path(__file__).parents[1] / "assets/portal-environment.sh"


class SessionEnvironment(unittest.TestCase):
    """environment.d files, read the way environment.d(5) describes."""

    def load(self, *dirs, **variables):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            names = []
            for index, files in enumerate(dirs):
                folder = root / str(index)
                folder.mkdir()
                names.append(str(folder))
                for name, text in files.items():
                    if text is None:
                        (folder / name).symlink_to("/dev/null")
                    else:
                        (folder / name).write_text(text)
            script = f'set -u; . "{LOADER}"; portal_environment_d "$@"; exec env -0'
            result = subprocess.run(
                ["bash", "-c", script, "load", *names], capture_output=True, text=True,
                env={"PATH": os.environ["PATH"], "HOME": "/home/desktop", **variables},
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stderr, "")
            return dict(item.split("=", 1) for item in result.stdout.split("\0") if item)

    def value(self, text, **variables):
        return self.load({"a.conf": f"RESULT={text}\n"}, **variables).get("RESULT")

    def test_unset_variable_expands_to_nothing(self):
        self.assertEqual(self.value("/opt/lib:$NOT_SET"), "/opt/lib:")
        self.assertEqual(self.value("/opt/lib:${NOT_SET}"), "/opt/lib:")

    def test_value_with_spaces(self):
        self.assertEqual(self.value("Adwaita dark"), "Adwaita dark")
        self.assertEqual(self.value('"Adwaita dark"  '), "Adwaita dark")
        self.assertEqual(self.value("'Adwaita dark'"), "Adwaita dark")

    def test_expansion(self):
        self.assertEqual(self.value("$HOME/bin:$PATH", PATH=os.environ["PATH"]), f"/home/desktop/bin:{os.environ['PATH']}")
        self.assertEqual(self.value("${A:-none}"), "none")
        self.assertEqual(self.value("${A:-none}", A="set"), "set")
        self.assertEqual(self.value("x${A:+:${A}}", A="set"), "x:set")
        self.assertEqual(self.value("x${A:+:$A}"), "x")
        self.assertEqual(self.value("cost$$5"), "cost$5")
        self.assertEqual(self.value("100%$ (a;b) & `id` $(id)"), "100%$ (a;b) & `id` $(id)")

    def test_partly_quoted_and_escaped_values(self):
        self.assertEqual(self.value('"$HOME/my apps":rest'), "/home/desktop/my apps:rest")
        self.assertEqual(self.value("my\\ apps"), "my apps")
        self.assertEqual(self.value('"say \\"hi\\" \\d"'), 'say "hi" \\d')
        self.assertEqual(self.value("it's"), "it's")

    def test_order_and_replacement(self):
        env = self.load(
            {"10-a.conf": "A=system\nB=system\n", "20-b.conf": "C=system\n", "30-c.conf": "D=system\n"},
            {"10-a.conf": "A=replaced\n", "15-z.conf": "E=$A\n", "30-c.conf": None},
        )
        self.assertEqual(env["A"], "replaced")
        self.assertNotIn("B", env)
        self.assertEqual(env["C"], "system")
        self.assertNotIn("D", env)
        self.assertEqual(env["E"], "replaced")

    def test_comments_exports_and_invalid_lines(self):
        env = self.load({"a.conf": "# A=1\n; B=2\n\nexport C=3\r\nnot an assignment\n1D=4\nE=5 # five\nUID=0\nF=6"})
        self.assertEqual({key: env.get(key) for key in "ABCDEF"}, {"A": None, "B": None, "C": "3", "D": None, "E": "5 # five", "F": "6"})

    def test_no_files(self):
        self.assertNotIn("RESULT", self.load({}))


if __name__ == "__main__":
    unittest.main()
