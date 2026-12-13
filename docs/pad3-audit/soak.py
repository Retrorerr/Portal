"""Bounded parallel Wayland workload with local SurfaceFlinger sampling. Run from repo root."""
import json
from pathlib import Path
import shlex
import sys
import concurrent.futures
import time

sys.path.insert(0, str(Path("scripts").resolve()))
import app_compat as compat

s = compat.Session.connect(sys.argv[1])
out = Path(sys.argv[2])
seconds = int(sys.argv[3])
assert 30 <= seconds <= 1800
out.mkdir(parents=True, exist_ok=False)
with compat.device_lock(s.serial):
    before = compat.visible_desktop(s, dismiss_veil=True)
    layer = compat.surface_layer(s)
    assert layer
    (out / "before.png").write_bytes(s.adb("exec-out", "screencap", "-p", capture_output=True, check=True).stdout)
    length = str(seconds)
    qml = Path(__file__).with_name("motion.py").read_text()
    sdl = Path("tests/compat/sdl_probe.py").read_text(encoding="utf8")
    cmd = (shlex.join(["python3", "-c", sdl, "--seconds", length]) + " & p=$!; sleep 1; "
           + shlex.join(["python3", "-c", qml, "scroll", "--seconds", length]) + "; wait $p")
    probe = ("end=$((SECONDS+" + str(seconds+6) + ")); next=0; while [ $SECONDS -lt $end ]; do "
             "if [ $SECONDS -ge $next ]; then echo checkpoint $SECONDS; "
             "dumpsys thermalservice | grep 'Thermal Status'; dumpsys battery | grep -E 'temperature:|level:|powered:|Charge counter:'; "
             "next=$((SECONDS+15)); fi; dumpsys SurfaceFlinger --latency " + shlex.quote(layer) + "; sleep .18; done")
    # Keep checkpoints even if a long wireless session disconnects. A partial
    # file alone never certifies a run (data.json and overlapping samples required).
    with (out / "latency.txt").open("wb") as checkpoints, concurrent.futures.ThreadPoolExecutor(2) as pool:
        f = pool.submit(s.run_desktop, cmd, environment=dict(SDL_VIDEODRIVER="wayland", IBUS_ADDRESS="/dev/null"),
                        timeout=seconds+25, capture_output=True, text=True)
        sample = pool.submit(s.adb, "shell", "-T", probe, stdout=checkpoints, check=True, timeout=seconds+45)
        time.sleep(6)
        (out / "active.png").write_bytes(s.adb("exec-out", "screencap", "-p", capture_output=True, check=True).stdout)
        result = f.result()
        (out / "data.json").write_text(json.dumps(dict(stdout=result.stdout, stderr=result.stderr,
                                                       exit=result.returncode, layer=layer)))
        sample.result()
    assert compat.visible_desktop(s)["surface_bounds"] == before["surface_bounds"] and layer == compat.surface_layer(s)
    print(result.stdout, result.stderr[-300:])
