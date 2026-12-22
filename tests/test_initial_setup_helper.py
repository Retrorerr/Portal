"""Host-side tests for the first-run Plasma handoff helper.

The helper runs in Debian/Plasma and uses ``fcntl`` for its process lock. On
Windows, replace only that unavailable lock module while importing so its
pure validation/merge logic can still be exercised; lock behavior itself is
covered by the Linux runtime.
"""

import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
HELPER_PATH = ROOT / "assets" / "localdesktop-apply-initial-appearance.py"

try:
    import fcntl  # noqa: F401
except ModuleNotFoundError:
    fcntl_stub = types.ModuleType("fcntl")
    fcntl_stub.LOCK_EX = 2
    fcntl_stub.LOCK_NB = 4
    fcntl_stub.flock = lambda *_args: None
    sys.modules["fcntl"] = fcntl_stub

spec = importlib.util.spec_from_file_location("initial_setup_helper", HELPER_PATH)
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)


class LauncherPlanTests(unittest.TestCase):
    def test_native_app_ids_map_to_allowlisted_debian_desktop_entries(self):
        app_ids = ["chatgpt", "claude", "gimp", "inkscape", "krita", "libreoffice", "thunderbird", "vlc"]
        self.assertEqual(
            helper.launcher_urls(app_ids),
            [
                "applications:chatgpt.desktop",
                "applications:com.anthropic.Claude.desktop",
                "applications:gimp.desktop",
                "applications:org.inkscape.Inkscape.desktop",
                "applications:org.kde.krita.desktop",
                "applications:libreoffice-startcenter.desktop",
                "applications:thunderbird.desktop",
                "applications:vlc.desktop",
            ],
        )
        with self.assertRaises(helper.ApplyError):
            helper.launcher_urls(["plasma-shell"])

    def test_desktop_map_covers_exactly_the_native_catalog(self):
        fixture = Path(__file__).with_name("fixtures") / "optional-app-catalog.tsv"
        catalog_ids = {line.split("	")[0] for line in fixture.read_text().splitlines() if line}
        self.assertEqual(set(helper.APP_DESKTOP_FILES), catalog_ids)
        self.assertEqual(helper.launcher_urls(["steam"]), ["applications:portal-steam.desktop"])

    def test_merge_preserves_unrelated_order_and_is_idempotent(self):
        old = [
            "preferred://browser",
            "applications:vlc.desktop",
            "applications:vlc.desktop",
            "applications:other.desktop",
        ]
        selected = ["applications:gimp.desktop", "applications:vlc.desktop"]
        expected = [
            "preferred://browser",
            "applications:vlc.desktop",
            "applications:other.desktop",
            "applications:gimp.desktop",
        ]

        merged = helper.merge_launcher_urls(old, selected)
        self.assertEqual(merged, expected)
        self.assertEqual(helper.merge_launcher_urls(merged, selected), expected)
        self.assertEqual(helper.merge_launcher_urls(old, []), old)
        self.assertIsNone(helper.parse_widget_ids("+3", require_nonempty=True))
        self.assertIsNone(helper.parse_widget_ids("3, 4", require_nonempty=True))

    def test_proof_is_bound_to_plan_and_exact_selected_launcher_set(self):
        plan = {
            "version": "2",
            "fingerprint": "a" * 64,
            "attempt_id": "123-456",
            "appearance": "dark",
            "scale": "1.25",
            "app_ids": "gimp,vlc",
        }
        proof = dict(plan)
        proof.update(
            launcher_urls="applications:gimp.desktop,applications:vlc.desktop",
            widget_ids="2,3",
            output_id="1",
            observed_scale="1.25",
        )
        proof_path = Path("unused-proof-path")
        with mock.patch.object(
            helper,
            "parse_key_values",
            return_value=proof,
        ):
            self.assertTrue(helper.proof_matches(proof_path, plan))

            wrong_launcher_proof = dict(proof, launcher_urls="applications:gimp.desktop")
            with mock.patch.object(
                helper,
                "parse_key_values",
                return_value=wrong_launcher_proof,
            ):
                self.assertFalse(helper.proof_matches(proof_path, plan))

            duplicate_widget_proof = dict(proof, widget_ids="2,2")
            with mock.patch.object(
                helper,
                "parse_key_values",
                return_value=duplicate_widget_proof,
            ):
                self.assertFalse(helper.proof_matches(proof_path, plan))

            minimal_plan = dict(plan, app_ids="")
            minimal_proof = dict(proof, app_ids="", launcher_urls="", widget_ids="")
            with mock.patch.object(helper, "parse_key_values", return_value=minimal_proof):
                self.assertFalse(helper.proof_matches(proof_path, minimal_plan))
                with mock.patch.object(helper, "using_caelestia_shell", return_value=True):
                    self.assertTrue(helper.proof_matches(proof_path, minimal_plan))
                with mock.patch.object(helper, "using_noctalia_shell", return_value=True):
                    self.assertTrue(helper.proof_matches(proof_path, minimal_plan))
                with mock.patch.object(helper, "using_nextkde_shell", return_value=True):
                    self.assertTrue(helper.proof_matches(proof_path, minimal_plan))
                with mock.patch.object(helper, "using_omarchy_shell", return_value=True):
                    self.assertTrue(helper.proof_matches(proof_path, minimal_plan))

    def test_omarchy_is_recognised_by_its_os_release(self):
        with tempfile.TemporaryDirectory() as directory:
            release = Path(directory) / "os-release"
            with mock.patch.object(helper, "OS_RELEASE_PATHS", (release,)):
                self.assertFalse(helper.using_omarchy_shell())
                release.write_text('NAME="Arch Linux"\nID=arch\n', encoding="utf-8")
                self.assertFalse(helper.using_omarchy_shell())
                release.write_text('NAME="Omarchy"\nID=omarchy\nID_LIKE=arch\n', encoding="utf-8")
                self.assertTrue(helper.using_omarchy_shell())

    def test_omarchy_proof_requires_the_direct_output_at_the_requested_scale(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            plan = dict(version="2", fingerprint="c" * 64, attempt_id="77-88",
                        app_ids="", scale="2.1", appearance="dark")
            path = home / "plan"
            path.write_text("".join(f"{k}={v}\n" for k, v in plan.items()), encoding="ascii")
            proof = home / helper.PROOF_RELATIVE_PATH
            with (
                mock.patch.object(Path, "home", return_value=home),
                mock.patch.object(helper, "PLAN_PATH", path),
                mock.patch.object(helper, "runtime_is_committed", return_value=False),
                mock.patch.object(helper, "using_omarchy_shell", return_value=True),
                mock.patch.dict(helper.os.environ, {"XDG_CURRENT_DESKTOP": "Hyprland"}),
                mock.patch.object(helper, "wait_for_process") as wait,
                mock.patch.object(helper, "run_checked") as run,
                mock.patch.object(helper, "write_proof") as write,
            ):
                run.side_effect = helper.ApplyError("shell IPC unavailable")
                with self.assertRaises(helper.ApplyError):
                    helper.apply()
                run.assert_called_once_with(["omarchy-shell", "notifications", "ping"])
                write.assert_not_called()
                run.side_effect = None
                for name, scale in [("WAYLAND-1", 2.1), ("ANLAND-1", 1)]:
                    run.return_value = json.dumps([dict(id=0, name=name, scale=scale)])
                    with self.assertRaises(helper.ApplyError):
                        helper.apply()
                    write.assert_not_called()
                run.return_value = json.dumps([dict(id=0, name="ANLAND-1", scale=2.1)])
                helper.apply()
                wait.assert_any_call("Hyprland", "Omarchy compositor")
                write.assert_called_once_with(proof, plan, 1, 2.1, "")
                run.assert_called_with(["hyprctl", "-j", "monitors"])

    def test_hyprland_waits_for_a_mapped_layer_on_the_pad(self):
        panel = {"w": 1292, "h": 60, "alpha": 1}
        def layers(level, surface, output="ANLAND-1"):
            return json.dumps({output: {"levels": {level: [surface]}}})

        with (
            mock.patch.object(helper, "run_checked") as run,
            mock.patch.object(helper.time, "sleep"),
        ):
            run.side_effect = [
                helper.ApplyError("socket not ready"),
                layers("2", panel, "OTHER"),
                layers("0", panel),
                layers("2", dict(panel, alpha=0)),
                layers("2", dict(panel, w=0)),
                layers("2", panel),
            ]
            helper.wait_for_hyprland_panel()
            self.assertEqual(run.call_count, 6)
            run.assert_called_with(["hyprctl", "-j", "layers"], timeout=3)

    def test_panel_readback_rejects_stale_attempt_result(self):
        plan = {
            "version": "2",
            "fingerprint": "c" * 64,
            "attempt_id": "77-88",
            "app_ids": "gimp",
        }
        values = {
            "version": "2",
            "fingerprint": plan["fingerprint"],
            "attempt_id": "old-attempt",
            "app_ids": plan["app_ids"],
            "launcher_urls": "applications:gimp.desktop",
            "widget_ids": "5",
        }
        path = Path("unused-panel-result")
        with mock.patch.object(
            helper,
            "read_panel_result_value",
            side_effect=lambda _path, key: values.get(key),
        ):
            self.assertIsNone(helper.read_panel_launcher_result(plan, ["gimp"], path))
        values["attempt_id"] = plan["attempt_id"]
        with mock.patch.object(
            helper,
            "read_panel_result_value",
            side_effect=lambda _path, key: values.get(key),
        ):
            self.assertEqual(helper.read_panel_launcher_result(plan, ["gimp"], path), "5")

    def test_completed_modern_and_legacy_install_markers_make_helper_inert(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            marker = Path(temp_dir) / "runtime-complete"
            plan_path = Path(temp_dir) / "plan"
            plan_path.write_text("not parsed after commit", encoding="ascii")
            with mock.patch.object(helper, "PLAN_PATH", plan_path), mock.patch.object(
                helper, "RUNTIME_COMPLETE_MARKER", marker
            ), mock.patch.object(helper, "parse_plan", side_effect=AssertionError("must stay inert")):
                marker.write_text(
                    "runtime-version\n" + "a" * 64 + "\n" + helper.INSTALLATION_MARKER_KIND + "\n",
                    encoding="ascii",
                )
                self.assertTrue(helper.runtime_is_committed())
                self.assertEqual(helper.apply(), None)

                marker.write_text("runtime-version\n" + "b" * 64 + "\n", encoding="ascii")
                self.assertTrue(helper.runtime_is_committed())
                self.assertEqual(helper.apply(), None)

    def test_main_retries_a_failed_apply_until_its_deadline(self):
        clock = [0.0]
        calls = []

        def flaky_apply():
            calls.append(clock[0])
            if len(calls) < 3:
                raise helper.ApplyError("Plasma did not validate the selected taskbar launchers")

        def sleep(seconds):
            clock[0] += seconds

        with mock.patch.object(helper, "apply", side_effect=flaky_apply), mock.patch.object(
            helper.time, "monotonic", side_effect=lambda: clock[0]
        ), mock.patch.object(helper.time, "sleep", side_effect=sleep), mock.patch.object(helper, "log"):
            self.assertEqual(helper.main(), 0)
        self.assertEqual(len(calls), 3)

        clock[0] = 0.0
        calls.clear()
        with mock.patch.object(
            helper, "apply", side_effect=lambda: calls.append(1) or (_ for _ in ()).throw(helper.ApplyError("x"))
        ), mock.patch.object(helper.time, "monotonic", side_effect=lambda: clock[0]), mock.patch.object(
            helper.time, "sleep", side_effect=sleep
        ), mock.patch.object(helper, "log"):
            self.assertEqual(helper.main(), 1)
        self.assertLess(clock[0], helper.MAX_APPLY_SECONDS)
        self.assertGreater(len(calls), 1)

        with mock.patch.object(helper, "apply", side_effect=BlockingIOError("locked")), mock.patch.object(
            helper.time, "sleep", side_effect=AssertionError("a held lock must not retry")
        ), mock.patch.object(helper, "log"):
            self.assertEqual(helper.main(), 1)

    def test_appearance_readback_treats_absent_kdeglobals_keys_as_plasma_defaults(self):
        # Applying Breeze/BreezeLight on a fresh home stores nothing, since
        # KConfig drops values equal to the default; Light setup must still prove.
        def kreadconfig(arguments, timeout=10):
            self.assertIn("--default", arguments)
            return arguments[arguments.index("--default") + 1] + "\n"

        with mock.patch.object(helper, "run_checked", side_effect=kreadconfig):
            self.assertEqual(helper.read_lookandfeel_package(), "org.kde.breeze.desktop")
            self.assertEqual(helper.read_color_scheme(), "BreezeLight")
            helper.wait_for_appearance("org.kde.breeze.desktop", "BreezeLight")

    def test_setup_finishes_without_konsole_and_with_arch_app_names(self):
        # Arch setup offers Konsole as a choice, and names Thunderbird's entry
        # differently. Neither may hold the first desktop at 99%.
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            applications = home / "applications"
            applications.mkdir()
            (applications / "org.mozilla.Thunderbird.desktop").touch()
            plan_path = home / "plan"
            plan_path.write_text(
                f"version=2\nfingerprint={'c' * 64}\nattempt_id=1-2\n"
                "appearance=dark\nscale=1.5\napp_ids=thunderbird\n",
                encoding="ascii",
            )
            with mock.patch.multiple(
                helper,
                PLAN_PATH=plan_path,
                APPLICATIONS_DIR=applications,
                runtime_is_committed=lambda: False,
                using_omarchy_shell=lambda: False,
                arch_hyprland_shell=lambda: None,
                using_caelestia_shell=lambda: True,
                wait_for_quickshell=lambda: None,
                apply_caelestia_scheme=lambda _appearance: None,
                run_checked=lambda *_args, **_kwargs: "",
                wait_for_appearance=lambda *_args: None,
                read_live_output=lambda: (1, "ANLAND-1", 1.5),
                wait_for_scale=lambda *_args: (1, 1.5),
                read_persisted_scale=lambda _name: 1.5,
                read_lookandfeel_package=lambda: "org.kde.breezedark.desktop",
                read_color_scheme=lambda: "BreezeDark",
            ), mock.patch.object(helper.Path, "home", return_value=home), mock.patch.object(
                helper, "write_proof"
            ) as write_proof:
                helper.apply()
            write_proof.assert_called_once()

    @unittest.skipUnless(shutil.which("node"), "Node.js is needed to execute the Plasma script mock")
    def test_generated_plasma_script_updates_only_task_managers_and_retries_cleanly(self):
        plan = {"fingerprint": "b" * 64, "attempt_id": "1-2", "app_ids": "gimp,vlc"}
        app_ids = ["gimp", "vlc"]
        result_path = "/home/portal/.local/state/localdesktop/panel-result"
        with mock.patch.object(helper, "konsole_installed", return_value=True):
            script = helper.build_panel_launcher_script(plan, app_ids, result_path)
            minimal_script = helper.build_panel_launcher_script(
                dict(plan, app_ids=""), [], result_path
            )
        with mock.patch.object(helper, "konsole_installed", return_value=False):
            no_konsole_script = helper.build_panel_launcher_script(
                dict(plan, app_ids=""), [], result_path
            )
        node_source = f"""
const vm = require('vm');
const assert = require('assert');
const script = {json.dumps(script)};
const minimalScript = {json.dumps(minimal_script)};
const noKonsoleScript = {json.dumps(no_konsole_script)};
function widget(id, type, launchers) {{
  return {{
    id, type, currentConfigGroup: [], config: {{launchers}}, writes: 0, reloads: 0,
    readConfig(key, fallback) {{
      const value = this.config[key] === undefined ? fallback : this.config[key];
      if (key !== 'launchers' || !Array.isArray(value)) return value;
      const sequence = {{length: value.length, [Symbol.toStringTag]: 'V4Sequence'}};
      value.forEach((entry, index) => {{ sequence[index] = entry; }});
      return sequence;
    }},
    writeConfig(key, value) {{ this.config[key] = value.slice(); this.writes++; }},
    reloadConfig() {{ this.reloads++; }}
  }};
}}
const taskManager = widget(10, 'org.kde.plasma.taskmanager', [
  'preferred://browser', 'preferred://terminal', 'applications:vlc.desktop',
  'applications:vlc.desktop', 'applications:other.desktop',
  'applications:org.kde.konsole.desktop', 'applications:org.kde.konsole.desktop'
]);
const iconTasks = widget(20, 'org.kde.plasma.icontasks', []);
const launcher = widget(30, 'org.kde.plasma.kickoff', ['applications:old.desktop']);
const defaultTaskManager = widget(40, 'org.kde.plasma.taskmanager', undefined);
const all = [taskManager, iconTasks, launcher, defaultTaskManager];
const containment = {{widgetIds: all.map((entry) => entry.id), widgetById(id) {{ return all.find((entry) => entry.id === id); }}}};
let resultEntries = {{}};
function ConfigFile(path, group) {{
  assert.strictEqual(path, {json.dumps(result_path)});
  assert.strictEqual(group, 'PortalInitialSetup');
  this.writeEntry = (key, value) => {{ resultEntries[key] = value; }};
}}
const context = {{panels: () => [containment], ConfigFile}};
vm.runInNewContext(script, context);
assert.deepStrictEqual(Array.from(taskManager.config.launchers), [
  'applications:org.kde.konsole.desktop', 'preferred://browser', 'applications:vlc.desktop',
  'applications:other.desktop', 'applications:gimp.desktop'
]);
assert.deepStrictEqual(Array.from(iconTasks.config.launchers), [
  'applications:org.kde.konsole.desktop', 'applications:gimp.desktop', 'applications:vlc.desktop'
]);
assert.deepStrictEqual(Array.from(launcher.config.launchers), ['applications:old.desktop']);
assert.strictEqual(resultEntries.widget_ids, '10,20,40');
assert.strictEqual(resultEntries.launcher_urls, 'applications:gimp.desktop,applications:vlc.desktop');
assert.deepStrictEqual(Array.from(defaultTaskManager.config.launchers), [
  'applications:systemsettings.desktop', 'applications:org.kde.konsole.desktop', 'preferred://filemanager',
  'preferred://browser',
  'applications:gimp.desktop', 'applications:vlc.desktop'
]);
assert.strictEqual(defaultTaskManager.writes, 1);
const firstWriteCounts = all.map((entry) => entry.writes);
vm.runInNewContext(script, context);
assert.deepStrictEqual(all.map((entry) => entry.writes), firstWriteCounts);
const minimalTaskManager = widget(50, 'org.kde.plasma.taskmanager', []);
vm.runInNewContext(minimalScript, {{
  panels: () => [{{widgetIds: [50], widgetById: () => minimalTaskManager}}], ConfigFile
}});
assert.deepStrictEqual(Array.from(minimalTaskManager.config.launchers), [
  'applications:org.kde.konsole.desktop'
]);
assert.strictEqual(resultEntries.launcher_urls, '');
assert.strictEqual(resultEntries.widget_ids, '50');
const noKonsoleTaskManager = widget(60, 'org.kde.plasma.taskmanager', undefined);
vm.runInNewContext(noKonsoleScript, {{
  panels: () => [{{widgetIds: [60], widgetById: () => noKonsoleTaskManager}}], ConfigFile
}});
assert.deepStrictEqual(Array.from(noKonsoleTaskManager.config.launchers), [
  'applications:systemsettings.desktop', 'preferred://filemanager', 'preferred://browser'
]);
assert.strictEqual(resultEntries.widget_ids, '60');
let failedResultEntries = {{}};
function FailedConfigFile() {{ this.writeEntry = (key, value) => {{ failedResultEntries[key] = value; }}; }}
assert.throws(
  () => vm.runInNewContext(script, {{panels: () => [], ConfigFile: FailedConfigFile}}),
  /No Task Manager applet exists/
);
assert.deepStrictEqual(failedResultEntries, {{}});
"""
        result = subprocess.run(
            ["node", "-e", node_source],
            check=False,
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
