"""Measure only our hidden child probe. Run from a Windows x64 build with psutil and pywin32."""
import json
import sys
from pathlib import Path
import statistics
import subprocess
import time
import uuid
import psutil
import win32pdh as pdh

root = Path(__file__).resolve().parents[1]
work = root / "out" / "checks" / ("perf-" + uuid.uuid4().hex)
work.mkdir(parents=True)
child = subprocess.Popen([root / "target/release/shanhe-preview.exe", "--check-perf",
                         *(["--with-diagnostics"] if "--with-diagnostics" in sys.argv else [])],
                         cwd=work, creationflags=subprocess.CREATE_NO_WINDOW)
print(work, flush=True)
proc = psutil.Process(child.pid)
cores = psutil.cpu_count()
query = pdh.OpenQuery()
counters = []
samples = []
def phase():
    try:
        lines=(work / "phase.log").read_text().splitlines()
        return lines[-1].split()[1] if lines and lines[-1].startswith("start ") else ""
    except (FileNotFoundError, IndexError):
        return ""

def register(obj, counter, key):
    _, instances = pdh.EnumObjectItems(None, None, obj, pdh.PERF_DETAIL_WIZARD)
    for instance in set(instances):
        if instance.startswith(f"pid_{child.pid}_"):
            path = pdh.MakeCounterPath((None,obj,instance,None,0,counter))
            counters.append((key,pdh.AddEnglishCounter(query,path)))

try:
    deadline=time.monotonic()+90
    while not phase() and child.poll() is None and time.monotonic()<deadline:
        time.sleep(.1)
    try:
        register("GPU Engine","Utilization Percentage","gpu")
        for name,key in [("Shared Usage","shared"),("Dedicated Usage","dedicated")]:
            register("GPU Process Memory", name, key)
        if counters:
            pdh.CollectQueryData(query)
    except Exception as e:
        print("GPU counters unavailable",e,flush=True)
        counters.clear()
    proc.cpu_percent()
    while child.poll() is None and time.monotonic()<deadline:
        mode=phase()
        time.sleep(1)
        if child.poll() is not None: break
        values={"gpu":[],"shared":[],"dedicated":[]}
        if counters:
            pdh.CollectQueryData(query)
            for name,counter in counters:
                try:
                    values[name].append(pdh.GetFormattedCounterValue(counter,pdh.PDH_FMT_DOUBLE)[1])
                except Exception:
                    continue
        mem=proc.memory_full_info()
        sample=dict(mode=mode, cpu=proc.cpu_percent()/cores, uss=mem.uss/2**20,
                    commit=mem.private/2**20, rss=mem.rss/2**20)
        for name,vals in values.items():
            sample[name]=(max(vals) if name=="gpu" else sum(vals)/2**20) if vals else None
        if mode and mode==phase() and mode!="warm":
            samples.append(sample)
    if child.wait(timeout=5):
        raise RuntimeError((work/"preview-error.log").read_text())
finally:
    pdh.CloseQuery(query)
report={}
for mode in ("idle","work","covered","restore","battery","rain"):
    rows=[s for s in samples if s["mode"]==mode]
    assert len(rows)>=3,mode
    report[mode]={"n":len(rows)}
    for k in ("cpu","gpu","uss","commit","rss","shared","dedicated"):
        data=[r[k] for r in rows if r[k] is not None]
        report[mode][k]=round(statistics.mean(data),3) if data else None
    print(mode,report[mode])
print((work/"phase.log").read_text())
(work/"perf.json").write_text(json.dumps(dict(cores=cores,report=report,samples=samples),indent=2))
