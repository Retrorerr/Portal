#!/usr/bin/env python3
"""Test the installed Portal Debug's on-screen controller on a device."""
from pathlib import Path
import argparse
import os
import shlex
import shutil
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("serial", help="adb target")
args = parser.parse_args()
root = Path(__file__).resolve().parents[1]

# The installed Gamepad, floating and whole-screen,
# must publish neutral state on every way a touch ends and pass a finger off
# every control to the desktop. This uses a recording PadSink.
home_sdk = Path(os.environ["LOCALAPPDATA"]) / "Android/Sdk" if os.name == "nt" else Path.home() / "Android/Sdk"
sdk = Path(os.environ.get("ANDROID_HOME", os.environ.get("ANDROID_SDK_ROOT", home_sdk)))
platform = sdk / "platforms/android-35/android.jar"
javac = shutil.which("javac")
if not javac and os.environ.get("JAVA_HOME"):
    javac = str(Path(os.environ["JAVA_HOME"]) / "bin/javac")
if not javac or not Path(javac).is_file():
    raise SystemExit("Set JAVA_HOME to a JDK or put javac on PATH for the Android view regression")
versions = sorted((sdk / "build-tools").glob("*/d8.bat" if os.name == "nt" else "*/d8"), key=lambda p: tuple(int(v) for v in p.parent.name.split(".") if v.isdigit()))
if not versions or not platform.is_file():
    raise SystemExit("Android SDK platform 35 and build-tools with d8 are required")
adb = ["adb", "-s", args.serial]
with tempfile.TemporaryDirectory(prefix="portal-controller-view-") as output:
    output = Path(output)
    subprocess.run([javac, "-classpath", str(platform), "-d", str(output),
                    str(root / "tests/android/ControllerInputProbe.java")], check=True)
    archive = output / "controller-probe.jar"
    subprocess.run([str(versions[-1]), "--min-api", "29", "--output", str(archive),
                    str(output / "ControllerInputProbe.class")], check=True)
    remote = "/data/local/tmp/" + output.name + ".jar"
    try:
        subprocess.run(adb + ["push", str(archive), remote], check=True)
        subprocess.run(adb + ["shell", "CLASSPATH=" + shlex.quote(remote) +
                            " app_process /system/bin ControllerInputProbe"], check=True)
    finally:
        subprocess.run(adb + ["shell", "rm", "-f", remote], check=False)
