"""Run the Kotlin tests in tests/kotlin with the compiler the Android build left in Gradle's cache."""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "src/android/kotlin/app/polarbear"
CACHE = Path.home() / ".gradle/caches/modules-2/files-2.1"
# Each test's main class and the app sources it needs.
TESTS = {
    "app.polarbear.CapsulePositionTestKt": (
        "CapsulePosition.kt", "UtilityMenuGeometry.kt", "UtilitySuggestion.kt"),
    "app.polarbear.DesktopKeyboardTestKt": ("DesktopKeyboardState.kt",),
    "app.polarbear.DesktopMemoryTestKt": ("DesktopMemory.kt",),
    "app.polarbear.keyboard.KeyboardLayoutsTestKt": ("keyboard/KeyboardLayouts.kt",),
    "app.polarbear.keyboard.KeyboardTouchTestKt": (
        "keyboard/KeyboardPlan.kt", "keyboard/KeyboardTouch.kt"),
    "app.polarbear.SessionEndTestKt": ("SessionEnd.kt",),
    "app.polarbear.SessionServiceTestKt": (
        "SessionServiceOwnership.kt", "SessionMemoryPressure.kt"),
    "app.polarbear.TouchpadGesturesTestKt": ("TouchpadGestures.kt",),
    "app.polarbear.gaming.GamepadTestKt": (
        "gaming/Control.kt", "gaming/PadLayout.kt", "gaming/PadInput.kt"),
    "app.polarbear.setup.SetupModelsTestKt": ("setup/SetupModels.kt", "setup/InstallSteps.kt"),
}


def jar(group, name, version="*"):
    found = sorted((CACHE / group / name).glob(f"{version}/*/{name}-*.jar"))
    if not found:
        raise unittest.SkipTest(f"{name} is not in Gradle's cache; build the app first")
    return str(found[-1])


class KotlinTests(unittest.TestCase):
    def test_kotlin(self):
        java = shutil.which("java")
        if not java:
            self.skipTest("no java on PATH")
        kotlin = "org.jetbrains.kotlin"
        stdlib = jar(kotlin, "kotlin-stdlib", "2.0.21")
        compiler = os.pathsep.join([
            jar(kotlin, "kotlin-compiler-embeddable", "2.0.21"), stdlib,
            jar(kotlin, "kotlin-script-runtime", "2.0.21"),
            jar(kotlin, "kotlin-reflect"),
            jar("org.jetbrains.intellij.deps", "trove4j"),
            jar("org.jetbrains", "annotations"),
            jar("org.jetbrains.kotlinx", "kotlinx-coroutines-core-jvm"),
        ])
        sources = [APP / name for names in TESTS.values() for name in names]
        sources += sorted((ROOT / "tests/kotlin").glob("*.kt"))
        self.assertEqual(len(TESTS), len(list((ROOT / "tests/kotlin").glob("*.kt"))),
                         "every Kotlin test needs an entry in TESTS")
        with tempfile.TemporaryDirectory(prefix="portal-kotlin-") as output:
            build = subprocess.run([
                java, "-cp", compiler, "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler",
                "-no-stdlib", "-no-reflect", "-nowarn", "-classpath", stdlib, "-d", output,
                *map(str, sources),
            ], capture_output=True, text=True)
            self.assertEqual(build.returncode, 0, build.stderr)
            for main in TESTS:
                with self.subTest(main):
                    ran = subprocess.run(
                        [java, "-cp", output + os.pathsep + stdlib, main], cwd=ROOT,
                        capture_output=True, text=True)
                    self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)


if __name__ == "__main__":
    unittest.main()
