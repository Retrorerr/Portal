"""Print JSON records. Arguments are trace_processor_shell and one or more capture directories."""
import csv
import io
import json
from pathlib import Path
import subprocess
import sys


def stats(ns):
    xs = sorted(ns)
    return [len(xs)] + ([round(xs[int((len(xs)-1)*p)]/1e6, 4) for p in (.5,.95,.99,1)] if xs else [])


def analyze(path, phase=None):
    data = json.loads((path / "data.json").read_text())
    if data["exit"]:
        return dict(run=path.name, error="probe failed")
    records = [json.loads(s) for s in data["stdout"].splitlines() if s.startswith("{")]
    first, last = records[0], records[-1]
    offset = first["boot"] - first["mono"]
    assert abs(last["boot"] - last["mono"] - offset) < 1000000
    info = records[1] if len(records) > 2 else {}
    # Exclude both edges, including window mapping/unmapping and most IME transitions.
    start = info.get("flow_start_ns", first["mono"]) + 1000000000
    end = info.get("flow_end_ns", last["mono"]) - 1000000000
    if phase:
        # Same 13 s interior of each 17 s colour, leaving room for launch.
        start = info["flow_start_ns"] + (9 if phase=="blue" else 35)*1000000000
        end = start + 13000000000
    lo, hi = start + offset, end + offset
    if info.get("mode") == "move":
        # These short runs have exactly one injected two-swipe sequence.
        bounds = f"""select min(s.ts),max(s.ts) from slice s join thread_track tr on tr.id=s.track_id
        join thread t using(utid) join process p using(upid)
        where p.name='app.polarbear' and t.name='app.polarbear' and (s.name='input' or s.name like 'deliverInputEvent src=%eventTimeNano=%')
        and s.ts between {lo} and {hi}"""
        times = subprocess.run([sys.argv[1], "-Q", bounds, str(path / "flow.pftrace")],
                               capture_output=True, check=True).stdout.decode().splitlines()[-1]
        lo, hi = map(int, times.split(","))
        injected = 2 * data.get("drag_ms", 1700) * 1000000
        assert injected-400000000 < hi-lo < injected+800000000
        start, end = lo-offset, hi-offset
    summary = dict(run=path.parent.name + "/" + path.name, seconds=round((hi-lo)/1e9,3),
                   context=data["context"], frames=info.get("frames"))
    if info.get("mode") == "apps":
        # Attribute scheduler residency per page. The last 5 s leave out
        # navigation, first layout and the JS scroll warm-up.
        for page in info["pages"]:
            finish = page["end"] + offset
            begin = finish-5_000_000_000
            query = f"""SELECT t.name, round(sum(min(s.ts+s.dur,{finish})-max(s.ts,{begin}))/1e6,2)
                FROM thread_state s JOIN thread t USING(utid) JOIN process p USING(upid)
                WHERE s.state='Running' AND s.ts<{finish} AND s.ts+s.dur>{begin}
                AND p.name='firefox' AND t.name IN ('Cache2 I/O','firefox-bin','Renderer','Compositor')
                GROUP BY t.name"""
            result = subprocess.check_output([sys.argv[1], "-Q", query, str(path / "flow.pftrace")],stderr=subprocess.DEVNULL)
            page["running_ms_last_5s"] = {k:float(v) for k,v in list(csv.reader(io.StringIO(result.decode())))[1:]}
        summary["first_request_ms"] = info["first_request_ms"]
        summary["pages"] = info["pages"]
    if phase:
        summary["run"] += "/" + phase
    if "geometry" in info:
        summary["geometry"] = []
        for drag in info["geometry"]:
            changes = [drag[0]]
            for row in drag[1:]:
                if row[1:3] != changes[-1][1:3]:
                    changes.append(row)
            deltas = [b[1]-a[1] for a,b in zip(changes, changes[1:])]
            gaps = [(b[0]-a[0])*1000000 for a,b in zip(changes, changes[1:])]
            summary["geometry"].append(dict(
                positions=len(changes), intervals=stats(gaps),
                distance=round(sum(deltas),3), travel=round(sum(map(abs,deltas)),3),
                width=changes[0][3], max_step=round(max(map(abs,deltas), default=0),3)))
    sql = f"""
    select s.name as metric, s.ts, s.dur from slice s join thread_track tr on tr.id=s.track_id
    join thread t using(utid) join process p using(upid)
    where p.name='app.polarbear' and t.name='anland-render' and s.dur>=0
      and s.depth=0 and s.ts between {lo} and {hi} and s.name in ('anland.composite','anland.waitInput','queueBuffer','dequeueBuffer')
    union all
    select s.name,s.ts,s.dur from slice s join thread_track tr on tr.id=s.track_id
    join thread t using(utid) join process p using(upid)
    where p.name='app.polarbear' and t.name='portal-monitor' and s.dur>=0
      and s.ts between {lo} and {hi} and s.name in ('portal.procfs','portal.sampleProcesses','portal.sampleIdle')
    union all
    select 'input',s.ts,s.dur from slice s join thread_track tr on tr.id=s.track_id
    join thread t using(utid) join process p using(upid)
    where p.name='app.polarbear' and t.name='app.polarbear' and s.name='input'
      and s.ts between {lo} and {hi} and s.dur>=0
    union all
    select 'event_to_dispatch',s.ts,s.ts-{offset}-cast(substr(s.name,instr(s.name,'eventTimeNano=')+14) as integer)
    from slice s join thread_track tr on tr.id=s.track_id join thread t using(utid) join process p using(upid)
    where p.name='app.polarbear' and t.name='app.polarbear' and s.name like 'deliverInputEvent src=%eventTimeNano=%'
      and s.ts between {lo-20000000} and {hi+20000000}
    union all
    select 'sf',ts,dur from slice where name='setBuffer {data["layer"]} - hasBuffer=true' and ts between {lo} and {hi}
    union all
    select name,ts,cast(value*1000 as int) from counter join counter_track on track_id=counter_track.id
    where name in ('portal.threadsSampled','anland.damageHints','anland.damageGrace','anland.deferred','anland.drained','anland.inputAgeUs','anland.damageBatches','anland.selection','anland.flushedBatch','anland.selectedBatch','anland.queuedSelection','anland.skippedSelection') and ts between {lo} and {hi}
    union all
    select 'long:'||t.name||':'||s.state, s.ts, min(s.ts+s.dur,c.ts+c.dur)-max(s.ts,c.ts)
    from thread_state s join thread t using(utid) join slice c on s.ts<c.ts+c.dur and s.ts+s.dur>c.ts
    where c.name='anland.composite' and c.dur>6944444 and c.ts between {lo} and {hi}
    and t.name in ('anland-render','kwin_wayland')
    union all
    select t.name||':'||s.state, s.ts, min(s.ts+s.dur,{hi})-max(s.ts,{lo})
    from thread_state s join thread t using(utid) join process p using(upid)
    where s.ts<{hi} and s.ts+s.dur>{lo} and s.state in ('Running','R','R+')
      and (p.name='app.polarbear' or p.name='/usr/bin/kwin_wayland' or t.name='Xwayland')
      and t.name in ('kwin_wayland','anland-render','anland-vsync','portal-monitor','anland-damage','Xwayland')
    union all
    select 'loss:'||name,0,value from stats where severity='data_loss' and value>0
    union all
    select 'bounds',start_ts,end_ts from trace_bounds
    """
    raw = subprocess.run([sys.argv[1], "-Q", sql, str(path / "flow.pftrace")],
                         capture_output=True, check=True).stdout.decode()
    metrics = {}
    for key, ts, dur in list(csv.reader(io.StringIO(raw)))[1:]:
        metrics.setdefault(key, []).append((int(ts), int(dur)))
    a,b = metrics.pop("bounds")[0]
    assert a <= lo < hi <= b
    summary["trimmed_monotonic_ns"] = [start, end]
    summary["post_1500ms"] = {}
    if info.get("mode") == "move":
        for metric in ("anland.composite", "queueBuffer"):
            query = f"""select count(*) from slice s join thread_track tr on tr.id=s.track_id
                join thread t using(utid) join process p using(upid)
                where s.ts>{hi} and s.ts<{hi+1500000000} and p.name='app.polarbear'
                and t.name='anland-render' and s.name='{metric}' and depth=0"""
            summary["post_1500ms"][metric] = int(subprocess.run(
                [sys.argv[1], "-Q", query, str(path/"flow.pftrace")],
                capture_output=True, check=True).stdout.decode().splitlines()[-1])
    if "event_to_dispatch" in metrics:
        times = sorted(ts for ts, age in metrics["event_to_dispatch"])
        summary["dispatch_intervals"] = stats([b-a for a,b in zip(times,times[1:])])
    # Counter IDs only describe host decisions. SKIPPED can include GPU repairs.
    ids = {k: sorted(metrics.pop("anland."+k, [])) for k in
           ("selection","flushedBatch","selectedBatch","queuedSelection","skippedSelection")}
    if ids["selection"]:
        queued = {v for _,v in ids["queuedSelection"]}
        skipped = {v for _,v in ids["skippedSelection"]}
        # A cut can split a selection's adjacent trace calls. Pair by
        # order on the render thread and drop only incomplete endpoints.
        sels, seen = ids["selection"], ids["selectedBatch"]
        if seen and seen[0][0] < sels[0][0]:
            seen = seen[1:]
        if sels and (not seen or sels[-1][0] > seen[-1][0]):
            sels = sels[:-1]
        selected = dict(sels)
        assert not queued.intersection(skipped)
        batches = [v for _,v in seen]
        assert len(selected) == len(batches)
        assert all(t <= seen[i][0] and (i+1==len(sels) or seen[i][0] <= sels[i+1][0])
                   for i,(t,_) in enumerate(sels))
        changes = [s for i,s in enumerate(selected.values()) if i and batches[i]!=batches[i-1]]
        flushes = {v:t for t,v in ids["flushedBatch"]}
        ages = [t-flushes[batches[i]] for i,(t,s) in enumerate(selected.items())
                if i and batches[i]!=batches[i-1] and batches[i] in flushes and t>=flushes[batches[i]]]
        if info.get("mode") == "move":
            from bisect import bisect_left
            damage = sorted(t for t,_ in metrics.get("anland.damageHints", []))
            candidates, late = [], []
            deliveries = sorted(t for t,_ in metrics.get("event_to_dispatch", []))
            late_after_dispatch = []
            all_dispatch = []
            waits = sorted((t+d,d) for t,d in metrics.get("anland.waitInput", []))
            late_wait = []
            already_selected = 0
            for i,(stamp,identifier) in enumerate(sels):
                if not i:
                    continue
                prev, prev_id = sels[i-1]
                batch = batches[i]
                if batch == batches[i-1] and prev_id in queued and bisect_left(damage,stamp) == bisect_left(damage,prev):
                    candidates.append(identifier)
                if batch != batches[i-1] and batch in flushes:
                    arrival = flushes[batch]
                    j = bisect_left(deliveries, arrival)
                    if j:
                        all_dispatch.append(arrival-deliveries[j-1])
                    if stamp-arrival >= 3_000_000:
                        late.append(arrival-prev)
                        k = bisect_left(waits, (prev+1,0))
                        if k and prev-waits[k-1][0] < 500_000:
                            late_wait.append(waits[k-1][1])
                        if i>1 and batches[i-1] != batches[i-2]:
                            already_selected += 1
                        if j:
                            late_after_dispatch.append(deliveries[j-1]-prev)
            # Nearest preceding delivery only. No Android event identity on the host trace.
            summary["late_previous_wait"] = stats(late_wait)
            summary["late_after_changed_batch"] = already_selected
            summary["preceding_delivery_to_flush"] = stats(all_dispatch)
            summary["late_preceding_delivery_after_select"] = stats(late_after_dispatch)
            summary["late_with_delivery_before_selection"] = sum(x <= 0 for x in late_after_dispatch)
            summary["unchanged_after_queue"] = dict(count=len(candidates), queued=sum(k in queued for k in candidates),
                                                  skipped=sum(k in skipped for k in candidates))
            summary["late_flush_after_previous_select"] = stats(late)
        summary["flush_to_changed_select"] = stats(ages)
        summary["changed_select_after_3ms"] = sum(age >= 3_000_000 for age in ages)
        summary["host"] = dict(flushes=len(ids["flushedBatch"]), changes=len(changes),
                               changed_queued=sum(v in queued for v in changes),
                               changed_skipped=sum(v in skipped for v in changes),
                               skipped=len(skipped), queued=len(queued))
    for key, pairs in metrics.items():
        vals = [x[1] for x in pairs]
        if key == "portal.threadsSampled":
            summary[key] = [v//1000 for _,v in sorted(pairs)]
        elif key == "anland.damageGrace":
            summary[key] = dict(attempts=len(vals), pending=sum(v>0 for v in vals))
        elif key == "anland.damageHints":
            # One trace counter per receive, value is the cumulative datagram count.
            summary[key] = len(vals)
            summary["damage_datagrams_after_first"] = (max(vals)-min(vals))//1000
        elif key in ("anland.damageBatches","anland.deferred","anland.drained"):
            summary[key] = len(vals)
        elif key.startswith("long:"):
            summary[key] = round(sum(vals)/1e6,3)
        elif key.startswith("loss:"):
            summary[key] = sum(vals)
        elif key.endswith(":Running"):
            summary[key] = [len(vals),round(100*sum(vals)/(hi-lo),2)]
        elif key == "sf":
            stamps = sorted(x[0] for x in pairs)
            summary[key] = stats([b-a for a,b in zip(stamps,stamps[1:])])
        else:
            summary[key] = stats(vals)
    latency = path / "latency.txt"
    if latency.exists():
        rows, periods, previous, current = {}, set(), set(), set()
        # The native control uses sample time to final sample + 50 ms.
        # Include the display drain for an equivalent secondary count.
        samples = [ts-offset-age for ts,age in metrics.get("event_to_dispatch", [])]
        motion = set()
        if samples:
            first_sample, last_sample = min(samples), max(samples)
        breaks = []
        for line in latency.read_text().splitlines() + ["0"]:
            fields = list(map(int, line.split()))
            if len(fields) == 1:
                if current:
                    if previous and previous.isdisjoint(current) and max(previous)<end and min(current)>start:
                        breaks.append([max(previous),min(current)])
                    previous, current = current, set()
                if fields[0]:
                    periods.add(fields[0])
            elif len(fields)==3 and 0 < fields[1] < 9e18:
                current.add(fields[1])
                if samples and first_sample <= fields[1] <= last_sample+50000000:
                    motion.add(fields[1])
                if start <= fields[1] <= end:
                    rows[fields[1]] = fields
        if info.get("mode") == "apps":
            for page in summary["pages"]:
                stamps = sorted(t for t in rows if page["end"]-5500000000 <= t <= page["end"]-1250000000)
                page["layer_interior_4250ms"] = stats([b-a for a,b in zip(stamps,stamps[1:])])
        if info.get("mode") == "pulse":
            summary["pulse_gaps_ms"] = [round((b-a)/1e6, 3) for a,b in zip(sorted(rows),sorted(rows)[1:])]
        if samples and info.get("mode") == "move":
            summary["sample_window_presents"] = len(motion)
            # Preserve the complete interval too. The shell launches two
            # gestures. Don't score its up/down turnaround as steady motion.
            leg = data.get("drag_ms", 1700)*1000000
            cuts = [(first_sample+150000000, first_sample+leg-150000000),
                    (last_sample-leg+150000000, last_sample-150000000)]
            ordered = sorted(motion)
            summary["steady_legs"] = stats([y-x for x,y in zip(ordered,ordered[1:])
                if any(a <= x < y <= b for a,b in cuts)])
        ts = sorted(rows)
        gaps = [b-a for a,b in zip(ts,ts[1:])]
        summary.update(periods=sorted(periods), breaks=len(breaks), present=stats(gaps),
                       missed=None if breaks or not gaps or periods != {6944444} else sum(max(0,round(x/6944444)-1) for x in gaps),
                       ready_to_present=stats([p-r for _,p,r in rows.values() if 0<r<9e18]),
                       desired_to_present=stats([p-d for d,p,_ in rows.values() if 0<d<9e18]))
    return summary


for root in sys.argv[2:]:
    for path in sorted(Path(root).glob("*/data.json")):
        for phase in (("blue","green") if path.parent.name.endswith("-finger") else (None,)):
            print(json.dumps(analyze(path.parent, phase)), flush=True)
