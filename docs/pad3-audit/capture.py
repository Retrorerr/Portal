"""Capture a focused, temporary Portal Debug workload. Run from the repo root."""
import argparse
import concurrent.futures
import json
from pathlib import Path
import shlex
import sys
import time
import uuid

sys.path.insert(0, str(Path("scripts").resolve()))
import app_compat as compat

parser = argparse.ArgumentParser()
parser.add_argument("serial")
parser.add_argument("output", type=Path)
parser.add_argument("cases", nargs="+", choices=["revisit", "apps", "wayland", "x11", "quick6", "quickpyside6", "pulse", "cpu-reader", "idle", "finger", "fullscreen", "scroll", "move"])
parser.add_argument("--seconds", type=int, default=8)
parser.add_argument("--latency", action="store_true")
parser.add_argument("--interior", action="store_true", help="Use a 600 logical pixel window for the same drags, clear of the Pad's snap zone.")
parser.add_argument("--drag-ms", type=int, default=1700, help="Duration per leg in ms, 600 to 2500.")
parser.add_argument("--geometry", action="store_true", help="Record KWin geometry during the move, using a temporary script.")
parser.add_argument("--mouse", action="store_true", help="Inject mouse instead of finger for the move probe.")
parser.add_argument("--verify-move", action="store_true", help="Diagnostic run only. Capture the fixture's Wayland requests and screenshots.")
args = parser.parse_args()
assert 3 <= args.seconds <= 60
assert 600 <= args.drag_ms <= 2500
session = compat.Session.connect(args.serial)
args.output.mkdir(parents=True, exist_ok=True)


def shell(cmd, **kwargs):
    return session.adb("shell", "-T", cmd, capture_output=True, check=True, **kwargs).stdout.decode().strip()


def capture(case, index):
    name = f"{index}-{case}"
    dest = args.output / name
    dest.mkdir()
    before = compat.visible_desktop(session, dismiss_veil=True)
    layer = compat.surface_layer(session)
    assert layer
    (dest / "before.png").write_bytes(session.adb("exec-out", "screencap", "-p",
                                                   check=True, capture_output=True).stdout)
    env = {}
    if case in ("apps", "revisit"):
        assert args.seconds >= (50 if case == "revisit" else 36)
        source = Path(__file__).with_name("apps.py").read_text(encoding="utf8")
    elif case == "idle":
        source = "import time; time.sleep(%d)" % args.seconds
    elif case == "pulse":
        source = Path(__file__).with_name("motion.py").read_text()
        qml = Path(__file__).with_name("pulse.qml").read_text()
        source = source[:source.index('scene = """')] + "scene = " + repr(qml) + "\n" + source[source.index("with tempfile."):]
    elif case == "cpu-reader":
        source = """import time,json
samples=[]
with open('/proc/stat') as stat, open('/proc/uptime') as uptime:
    for _ in range(%d * 2):
        stat.seek(0)
        uptime.seek(0)
        first = stat.readline().split()
        assert first[0]=='cpu'
        samples.append((float(uptime.readline().split()[0]),sum(map(int,first[1:]))))
        time.sleep(.5)
assert all(a<=c and b<=d for (a,b),(c,d) in zip(samples,samples[1:]))
assert samples[-1][0]-samples[0][0] >= %d - 2
print(json.dumps(dict(samples=len(samples), changes=len(set(samples)))))
""" % (args.seconds,args.seconds)
    elif case == "finger":
        assert args.seconds == 54
        source = Path(__file__).with_name("motion.py").read_text()
        qml = Path(__file__).with_name("finger.qml").read_text()
        source = source[:source.index('scene = """')] + "scene = " + repr(qml) + "\n" + source[source.index("with tempfile."):]
    elif case in ("move", "scroll"):
        source = Path(__file__).with_name("motion.py").read_text()
        if case == "move" and args.interior:
            source = source.replace("width: 820", "width: 600")
        if case == "move" and args.geometry:
            source = source[:source.index("with tempfile.")] + Path(__file__).with_name("geometry.py").read_text()
        if case == "move" and args.verify_move:
            env.update(WAYLAND_DEBUG="client", QT_FORCE_STDERR_LOGGING="1", QT_LOGGING_RULES="qml.warning=true")
    else:
        qt = case.startswith("quick")
        source = Path("tests/compat", "toolkit_probe.py" if qt else "sdl_probe.py").read_text(encoding="utf8")
        if not qt:
            env.update(SDL_VIDEODRIVER="x11" if case == "x11" else "wayland", IBUS_ADDRESS="/dev/null")
        if case == "fullscreen":
            source = source.replace("flags = 0x26", "flags = 0x26 | 0x1001 | 0x2000")
    argv = [case] if case.startswith("quick") or case in ("move", "scroll", "finger", "pulse") else []
    if case == "revisit":
        argv.append("--revisit")
    body = """import time, json
def mark():
    print(json.dumps(dict(boot=time.clock_gettime_ns(time.CLOCK_BOOTTIME), mono=time.monotonic_ns())), flush=True)
mark()
exec(compile(%r, 'probe.py', 'exec'))
mark()
""" % source
    command = shlex.join(["python3", "-c", body, *argv, "--seconds", str(args.seconds)])
    duration = args.seconds + 6
    config = """
buffers { size_kb: 98304 fill_policy: RING_BUFFER }
data_sources { config { name: "android.surfaceflinger.frametimeline" } }
data_sources { config { name: "linux.process_stats" process_stats_config { scan_all_processes_on_start: true } } }
data_sources { config { name: "linux.ftrace" ftrace_config {
  ftrace_events: "sched/sched_switch" ftrace_events: "sched/sched_waking"
  ftrace_events: "power/cpu_frequency" atrace_apps: "app.polarbear"
  atrace_categories: "gfx" atrace_categories: "view"
} } }
duration_ms: %d
""" % (1000 * duration)
    if case == "revisit":
        config = config.replace("98304", "155648")
    if case == "finger":
        config = config.replace('ftrace_events: "sched/sched_switch" ftrace_events: "sched/sched_waking"', '')
    (dest / "config.txt").write_text(config)
    remote = "/data/misc/perfetto-traces/pad-audit-" + uuid.uuid4().hex + ".pftrace"
    print(name, before, layer, flush=True)
    start = time.monotonic()
    shell(f"perfetto --background-wait --txt -c - -o {remote}", input=config.encode())
    with concurrent.futures.ThreadPoolExecutor(2) as workers:
        future = workers.submit(session.run_desktop, command, environment=env, timeout=duration+10,
                                capture_output=True, text=True)
        if args.latency:
            poll = "dumpsys SurfaceFlinger --latency " + shlex.quote(layer)
            sample = workers.submit(shell, f"end=$((SECONDS+{duration})); while [ $SECONDS -lt $end ]; do {poll}; sleep .15; done",
                                    timeout=duration+30)
        if case == "move":
            time.sleep(3)
            if future.done():
                raise RuntimeError(f"Fixture exited before input: {future.result().stderr[-1200:]}")
            def snapshot(label):
                (dest / (label+".png")).write_bytes(session.adb("exec-out", "screencap", "-p", check=True, capture_output=True).stdout)
            if args.verify_move:
                snapshot("original")
            x0, y0, x1, y1 = before["surface_bounds"]
            x, y = (x0+x1)//2, (y0+y1)//2
            assert "app.polarbear/app.polarbear.PortalActivity" in shell("dumpsys window | grep mCurrentFocus")
            dx = (x1-x0)//9
            swipe = "input mouse swipe" if args.mouse else "input swipe"
            if args.verify_move:
                shell(f"{swipe} {x-dx} {y} {x+dx} {y} {args.drag_ms}")
                snapshot("moved")
            else:
                shell(f"{swipe} {x-dx} {y} {x+dx} {y} {args.drag_ms}; {swipe} {x+dx} {y} {x-dx} {y} {args.drag_ms}")
        if case == "finger":
            time.sleep(27)
            if future.done():
                raise RuntimeError(f"Fixture exited before input: {future.result().stderr[-1200:]}")
            assert "app.polarbear/app.polarbear.PortalActivity" in shell("dumpsys window | grep mCurrentFocus")
            try:
                shell("am start --activity-single-top -n app.polarbear/.PortalActivity --ez portal_raw_finger true")
                result = future.result()
            finally:
                shell("am start --activity-single-top -n app.polarbear/.PortalActivity --ez portal_raw_finger false")
        else:
            result = future.result()
        if args.latency:
            (dest / "latency.txt").write_text(sample.result())
    print(result.returncode, result.stdout, result.stderr[-500:], flush=True)
    time.sleep(max(0, duration+2-(time.monotonic()-start)))
    session.adb("pull", remote, str(dest / "flow.pftrace"), check=True)
    shell(f"rm -f {remote}")
    after = compat.visible_desktop(session)
    assert before["surface_bounds"] == after["surface_bounds"] and layer == compat.surface_layer(session)
    (dest / "data.json").write_text(json.dumps(dict(layer=layer, drag_ms=args.drag_ms, stdout=result.stdout,
        stderr=result.stderr, exit=result.returncode, context=result.portal_launch_context, before=before, after=after)))


with compat.device_lock(session.serial):
    for index, case in enumerate(args.cases):
        capture(case, index)
