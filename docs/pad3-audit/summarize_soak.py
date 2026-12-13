"""Require overlapping dumps for every reported continuous interval."""
from pathlib import Path
import sys
import json
import re

path = Path(sys.argv[1])
data = json.loads((path / "data.json").read_text())
assert not data["exit"]
records = [json.loads(line) for line in data["stdout"].splitlines() if line.startswith("{")]
assert len(records) == 2
print(records)
lo = max(row["flow_start_ns"] for row in records) + 5*10**9
hi = min(row["flow_end_ns"] for row in records) - 2*10**9
samples = (path / "latency.txt").read_text().splitlines()
for key in ("temperature", "Thermal Status", "level", "Charge counter"):
    xs = [int(m[1]) for line in samples if (m := re.fullmatch(r"\s*"+key+r":\s*(-?\d+)\s*",line))]
    if xs:
        print(key,"n first last min max",len(xs),xs[0],xs[-1],min(xs),max(xs))
previous, current, all_ts, periods = set(), set(), set(), set()
bad = []
for line in samples + ["0"]:
    if not re.fullmatch(r"[0-9\s]+", line.strip()):
        continue
    nums = list(map(int, line.split()))
    if len(nums) == 1:
        if current:
            if previous and previous.isdisjoint(current) and max(previous)<hi and min(current)>lo:
                bad.append((max(previous), min(current)))
            if min(current)<hi and max(current)>lo:
                periods.add(period)
            all_ts.update(current)
            previous, current = current, set()
        period = nums[0]
    if len(nums) == 3 and 0 < nums[1] < 9e18:
        current.add(nums[1])
print("periods", periods, "breaks", len(bad))
for a,b in [(lo,hi),(lo,lo+30*10**9),(hi-30*10**9,hi)]:
    stamps = sorted(t for t in all_ts if a<=t<=b)
    intervals = sorted(y-x for x,y in zip(stamps,stamps[1:]))
    print("seconds", (b-a)/1e9, "presents", len(stamps))
    if any(x<b and y>a for x,y in bad) or not intervals:
        print("unreliable")
        continue
    if stamps[0]-a > 1e9 or b-stamps[-1] > 1e9:
        print("unreliable endpoints")
        continue
    print("layer presents/s", round(len(stamps)*1e9/(b-a),4))
    print("p50 p95 p99 max", [round(intervals[int((len(intervals)-1)*p)]/1e6,4) for p in (.5,.95,.99,1)])
    if periods == {6944444}:
        print("extra refresh slots", sum(max(0,round(t/6944444)-1) for t in intervals))
