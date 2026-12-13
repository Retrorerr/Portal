"""Debug-only repeated A/B on an already running Portal desktop, using its tuning file."""
from pathlib import Path
import argparse
import subprocess
import sys
import time

cli = argparse.ArgumentParser()
cli.add_argument("serial")
cli.add_argument("out",type=Path)
cli.add_argument("cases", nargs="+", help="label,wait_us,hinted_ms,release_estimate,raw,[predict|drain|off,][grace=us,][futex=0|1,]move[,scroll,...]")
args = cli.parse_args()
path = "files/anland-tuning"


def adb(command, **kwargs):
    return subprocess.run(["adb","-s",args.serial,"shell","-T",command],check=True, **kwargs)


def raw(on):
    adb("am start --activity-single-top -n app.polarbear/.PortalActivity --ez portal_raw_finger " + ("true" if on else "false"))


adb(f"run-as app.polarbear test ! -e {path}")
try:
    for spec in args.cases:
        label, wait, hinted, release, finger, *scenes = spec.split(",")
        config = f"input_wait_us={int(wait)}\nhinted_input_ms={int(hinted)}\nrelease_estimate={int(release)}\n"
        if scenes and scenes[0] in ("predict", "drain", "off"):
            gate = scenes.pop(0)
            config += f"latch_pacing={int(gate != 'off')}\npredict_defer={int(gate == 'predict')}\n"
        if scenes and scenes[0].startswith("grace="):
            config += f"damage_grace_us={int(scenes.pop(0).split('=')[1])}\n"
        if scenes and scenes[0].startswith("futex="):
            config += f"input_futex={int(scenes.pop(0).split('=')[1])}\n"
        print(spec,flush=True)
        adb(f"run-as app.polarbear sh -c 'cat > {path}'", input=config.encode())
        raw(int(finger))
        time.sleep(2)
        subprocess.run([sys.executable,str(Path(__file__).with_name('capture.py')),args.serial,
                        str(args.out/label),*scenes,"--seconds","10","--latency","--interior"],check=True)
finally:
    adb(f"run-as app.polarbear rm -f {path}")
    raw(False)
