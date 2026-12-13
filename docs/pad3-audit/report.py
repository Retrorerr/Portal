"""Join capture data, timing summaries and binary identities. No raw logs or input positions leave target/."""
from pathlib import Path
import hashlib
import json
import sys

root = Path(sys.argv[1])
out = Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
groups = dict(
    baseline=["baseline"],
    ownership=["ownership2"],
    phase=["phase0","nowait","longwait","raw","rawtail","noestimate","human"],
    stream=["recover","recover2","fast","early"],
    fences=["fences"],
    batch=["batch","geometry2"],
    inputwake=["efd1","direct1","efd2","capA","capB","capC"],
    touch=["touch"],
    chat=["apps","revisit"],
    grace=["off1","on1","on2","off2","on3"],
    ticks=["predict1","drain1","drain2","predict2"],
    readers=["readers","speed","slow","est-a","gpu-a","gpu-b","est-b"],
)


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file,"sha256").hexdigest()


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


with (out/"trials.jsonl").open("w",encoding="utf8") as results:
    for binary,tags in groups.items():
        apk = digest(root/(binary+".apk"))
        for tag in tags:
            timing = root/(tag+".jsonl")
            rows = [json.loads(line) for line in timing.read_text(encoding="utf-8-sig").splitlines()]
            assert len(rows) == (2 if tag=="human" else len(list((root/tag).glob("*/data.json")))) > 0
            hashes = {}
            for row in rows:
                run = row["run"]
                directory = root.joinpath(*run.split("/")[:2])
                data = read(directory/"data.json")
                assert data["exit"] == 0 and all(data[k]["visible"] for k in ["before","after"])
                assert data["before"]["surface_bounds"] == data["after"]["surface_bounds"]
                if directory not in hashes:
                    hashes[directory] = digest(directory/"flow.pftrace")
                row.update(apk=binary, apk_sha256=apk, trace_sha256=hashes[directory])
                if directory.name.endswith("-move"):
                    row["drag_ms"] = data.get("drag_ms",1700)
                # Unused slots during sparse input and static scenes are not frame drops.
                row["extra_intervals"] = row.pop("missed")
                if row["breaks"] or any(k.startswith("loss:") for k in row):
                    print("Review coverage",run)
                print(run, row["seconds"],row["present"],row.get("steady_legs",[]))
                print(json.dumps(row,separators=(",",":")), file=results)

checks = {}
for tag in ("checks","verified"):
    for f in (root/tag).glob("*.json"):
        check = read(f)
        checks[tag+"/"+f.stem] = dict(status=check["status"],
            observations=[json.loads(line) for line in check["stdout"].splitlines() if line.startswith("{")])
for tag in ("visual","guarded"):
    report = read(root/tag/"report.json")
    checks[tag] = dict(apk=report["apk_sha256"],valid=report["compatibility_valid"],results=[])
    for result in report["results"]:
        visual = result["visual_check"].copy()
        visual.pop("reason",None)
        checks[tag]["results"].append(dict(case=result["case"],warmup=result["warmup"],
                                           status=result["status"],visual=visual))
for tag in ("control","control2","control3","control4"):
    checks[tag] = [json.loads(line) for line in (root/(tag+".jsonl")).read_text(encoding="utf-8-sig").splitlines()]
(out/"validation.json").write_text(json.dumps(checks,indent=2)+"\n",encoding="utf8")
