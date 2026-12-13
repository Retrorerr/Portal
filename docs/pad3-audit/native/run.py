"""Physical Pad 3, landscape, no concurrent input. Pass serial and output directory."""
import concurrent.futures
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time

serial, out = sys.argv[1:]
package = "app.polarbear.motioncontrol"
dest = Path(out)
dest.mkdir(parents=True, exist_ok=True)


def shell(command):
    return subprocess.check_output(["adb", "-s", serial, "shell", "-T", command], text=True).strip()


def stats(values):
    x = sorted(values)
    return [len(x)] + ([round(x[int(p*(len(x)-1))]/1e6, 4) for p in (.5,.95,.99,1)] if x else [])


for mode in ("canvas", "layer", "raw", "pool", "pool6"):
    shell(f"run-as {package} rm -f files/motion.txt")
    shell(f"am start -S -W -n {package}/.MotionControl --ei slots {6 if mode=='pool6' else 4} --ez pool {str(mode.startswith('pool')).lower()} --ez layer {str(mode=='layer').lower()} --ez raw {str(mode=='raw').lower()}")
    time.sleep(1.5)
    pid = int(shell("pidof " + package))
    assert package in shell("dumpsys window | grep mCurrentFocus")
    layer = re.search(r'([^{} ]+ SurfaceView\[app\.polarbear\.motioncontrol[^ ]+\(BLAST\)#\d+)', shell("dumpsys SurfaceFlinger --list"))[1]
    with concurrent.futures.ThreadPoolExecutor(1) as workers:
        poll = workers.submit(shell, f"for i in $(seq 1 25); do dumpsys SurfaceFlinger --latency {shlex.quote(layer)}; sleep .15; done")
        shell("input swipe 1320 1200 2072 1200 1700; input swipe 2072 1200 1320 1200 1700")
        latency = poll.result()
    time.sleep(.8)
    lines = shell(f"run-as {package} cat files/motion.txt")
    (dest / (mode+".log")).write_text(lines)
    (dest / (mode+".latency")).write_text(latency)
    def rows(key):
        return [list(map(int,line.split()[1:])) for line in lines.splitlines() if line.startswith(key+" ")]
    events, frames = rows("input"), rows("submit")
    assert [row[0] for row in events] == list(range(1,len(events)+1))
    sent = {r[0]:r[1] for r in frames}
    assert len(sent) == len(frames)
    assert all(i in sent for i,t in rows("present"))
    feedback = [(i,t) for i,t in rows("present") if 0 < t < 9e18 and i in sent]
    sf = sorted(set(int(line.split()[1]) for line in latency.splitlines() if len(line.split())==3
                    and events[0][1] <= int(line.split()[1]) <= events[-1][1]+50000000))
    times = sorted(set(t for _,t in feedback)) if mode in ("layer","pool","pool6") else sf
    print(json.dumps(dict(mode=mode, dispatch=stats([d-t for _,t,d,x in events]),
                          submitted=len(frames), unique=len(times), releases=len(rows("release")),
                          starved=len(rows("starved")), drops=len(rows("drop")), completion=len(rows("present")),
                          intervals=stats([b-a for a,b in zip(times,times[1:])]),
                          periods=sorted(set(line for line in latency.splitlines() if line.isdigit())),
                          event_to_signal=stats([t-sent[i] for i,t in feedback]))), flush=True)
shell("am start -W -n app.polarbear/.PortalActivity")
