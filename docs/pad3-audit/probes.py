"""Run short, isolated guest probes with no installation. Run at repository root."""
from pathlib import Path
import json
import shlex
import sys

sys.path.insert(0, str(Path("scripts").resolve()))
import app_compat as compat

session = compat.Session.connect(sys.argv[1])
out = Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
ipc = r"""
import json, os, socket, statistics, time
for kind in (socket.SOCK_DGRAM, socket.SOCK_STREAM):
    a,b = socket.socketpair(type=kind)
    data = b'X'
    methods = dict(write=lambda:os.write(a.fileno(),data), send=lambda:a.send(data), sendmsg=lambda:a.sendmsg([data]))
    rows = {name:[] for name in methods}
    for i in range(10):
        order = list(methods)
        for name in order[i%3:]+order[:i%3]:
            f = methods[name]
            start=time.perf_counter_ns()
            for j in range(4000):
                f()
                b.recv(1)
            rows[name].append(round((time.perf_counter_ns()-start)/4000))
    print(json.dumps(dict(kind=kind.name, ns_per_pair=rows)))
    a.close()
    b.close()
"""
media = Path("tests/compat/media_probe.py").read_text(encoding="utf8")
vulkan = Path("tests/compat/vulkan_probe.py").read_text(encoding="utf8")
with compat.device_lock(session.serial):
    before = compat.visible_desktop(session, dismiss_veil=True)
    (out / "before.png").write_bytes(session.adb("exec-out", "screencap", "-p", check=True, capture_output=True).stdout)
    commands = {"ipc": shlex.join(["python3", "-c", ipc])}
    for backend in ("wayland", "xcb"):
        commands[backend] = shlex.join(["python3", "-c", vulkan, backend, "--seconds", "4"])
    for codec, encoder in [("h264","libx264 -preset ultrafast"),("hevc","libx265 -preset ultrafast"),
                           ("vp9","libvpx-vp9 -deadline realtime -cpu-used 8"),
                           ("av1","libaom-av1 -usage realtime -cpu-used 8")]:
        commands[codec] = (
            'd=$(mktemp -d) || exit 1; trap \'rm -f "$d/test.mkv"; rmdir "$d"\' EXIT; '
            'ffmpeg -nostdin -v error -f lavfi -i testsrc2=size=640x360:rate=30 -frames:v 60 '
            f'-threads 3 -c:v {encoder} -pix_fmt yuv420p "$d/test.mkv" && '
            'python3 -c ' + shlex.quote(media) + ' "$d/test.mkv"')
    for name, cmd in commands.items():
        r = session.run_desktop(cmd, capture_output=True, text=True, timeout=90)
        assert compat.visible_desktop(session)["surface_bounds"] == before["surface_bounds"]
        print(name, r.returncode, r.stdout, r.stderr[-320:] if r.returncode else "", flush=True)
        (out / (name+".json")).write_text(json.dumps(dict(status=r.returncode, stdout=r.stdout, stderr=r.stderr)))
