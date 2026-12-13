"""Identify long render-start intervals inside a capture, without assuming a present/queue mapping."""
from pathlib import Path
import sys
import json
import csv
import subprocess
import io

def inspect(where):
    data = json.loads((where/"data.json").read_text())
    marks = [json.loads(s) for s in data["stdout"].splitlines() if s.startswith("{")]
    info = marks[1]
    offset = marks[0]["boot"] - marks[0]["mono"]
    start = info["flow_start_ns"] + offset + 10**9
    end = info["flow_end_ns"] + offset - 10**9
    sql = f"""
    SELECT s.ts, s.dur, s.name
    FROM slice s JOIN thread_track tr ON tr.id = s.track_id JOIN thread t USING(utid)
    JOIN process p USING(upid)
    WHERE p.name = 'app.polarbear' AND t.name = 'anland-render' AND s.depth = 0
      AND s.ts BETWEEN {start} AND {end} AND s.dur >= 0
      AND s.name IN ('dequeueBuffer','anland.composite','queueBuffer')
    UNION ALL
    SELECT s.ts, s.dur, 'tick_wake'
    FROM thread_state s JOIN thread t USING(utid) JOIN process p USING(upid)
    JOIN thread w ON w.utid=s.waker_utid
    WHERE p.name = 'app.polarbear' AND t.name = 'anland-render' AND w.name = 'anland-vsync'
      AND s.ts BETWEEN {start} AND {end} AND s.state='R'
    UNION ALL
    SELECT ts,0,name FROM counter JOIN counter_track ON track_id=counter_track.id
    WHERE name IN ('anland.damageBatches','anland.damageGrace','anland.deferred','anland.drained')
      AND ts BETWEEN {start} AND {end}
    ORDER BY 1"""
    result = subprocess.check_output([sys.argv[1],"-Q",sql,str(where/"flow.pftrace")],stderr=subprocess.DEVNULL)
    starts = []
    for ts, dur, key in list(csv.reader(io.StringIO(result.decode())))[1:]:
        if key == "dequeueBuffer":
            starts.append(dict(start=int(ts),wakes=[]))
        if starts and key=='tick_wake':
            starts[-1]['wakes'].append((int(ts),int(dur)))
            continue
        if starts:
            starts[-1][key] = (int(ts),int(dur))

    grace_events = []
    def ms(ns):
        return round(ns / 1000000,3)
    gaps = []
    for a,b in zip(starts,starts[1:]):
        gap = b["start"] - a["start"]
        if 'anland.damageGrace' in a:
            t = a['anland.damageGrace'][0]
            grace_events.append(dict(sec=round((t-start)/1e9,3),gap=ms(gap),
                                     to_dequeue=ms(b['start']-t),
                                     deferred='anland.deferred' in a))
        if gap < 10416666:
            continue
        q,d = a.get("queueBuffer",(0,0))
        gaps.append(dict(sec=round((a["start"]-start)/1e9,3),gap=ms(gap),
                         damage_ms=ms(a["anland.damageBatches"][0]-a["start"]) if "anland.damageBatches" in a else None,
                         grace='anland.damageGrace' in a,
                         deferred="anland.deferred" in a,
                         wakes_ms=[[ms(t-a['start']),ms(dur)] for t,dur in a['wakes']],
                         composite=ms(a.get("anland.composite",(0,0))[1]),
                         submit=ms(d),after_queue=ms(b["start"]-q-d) if q else None))
    print(json.dumps(dict(run=where.parent.name+"/"+where.name,starts=len(starts),
                          long_starts=len(gaps),multiple_tick_wakes=sum(len(x['wakes_ms'])>=2 for x in gaps),queue_finished_within_period=sum(
                              x["after_queue"] is not None and x["gap"]-x["after_queue"]<6.944 for x in gaps),
                          grace_events=grace_events, gaps=gaps)),flush=True)

for root in sys.argv[2:]:
    for path in sorted(Path(root).glob("*/data.json")):
        if path.parent.name.endswith(("-fullscreen","-scroll")):
            inspect(path.parent)
