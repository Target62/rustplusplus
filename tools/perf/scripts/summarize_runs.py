#!/usr/bin/env python3
"""Summarise api_cycle.sh outputs (run1.txt, run2.txt, ...): per-run values, median, range.

usage: python3 -I tools/perf/scripts/summarize_runs.py <OUT dir>
"""
import re
import statistics
import sys
from pathlib import Path

d = Path(sys.argv[1])
runs = sorted(d.glob("run[0-9].txt"))
tele = {}
queue = {}
cpu = {}
loads = {}
for f in runs:
    r = f.stem[-1]
    section = None
    for line in f.read_text().splitlines():
        if line.startswith("## telemetry"):
            section = "telemetry"
        elif line.startswith("## admin queue"):
            section = "queue"
        m = re.match(r"(\d+ servers, \d+ in flight, \d+ events/batch): .* \| (\d+) events/s \| latency n=\d+ p50=([\d.]+) p95=([\d.]+) p99=([\d.]+)", line)
        if m:
            tele.setdefault(m[1], {})[r] = tuple(float(x) for x in m.groups()[1:])
        m = re.match(r"(.{24,26}?)\s*(\d) in flight: .* latency n=\d+ p50=([\d.]+) p95=([\d.]+) p99=([\d.]+)", line)
        if m and section == "queue":
            queue.setdefault((m[1].strip(), m[2]), {})[r] = tuple(float(x) for x in m.groups()[2:])
        m = re.match(r"keyset pagination.*p50=([\d.]+) p95=([\d.]+) p99=([\d.]+)", line)
        if m:
            queue.setdefault(("keyset 100 pages", "1"), {})[r] = tuple(float(x) for x in m.groups())
        m = re.match(r"# CPU during run: csl-api ([\d.]+) s .* db \S+ ([\d.]+) s \((\d+) backends, (\d+) exited.*all postgres processes ([\d.]+) s, wall ([\d.]+) s", line)
        if m:
            cpu.setdefault(section, {})[r] = m.groups()
        m = re.match(r"# loadavg ([\d.]+) ([\d.]+) ([\d.]+) at (\S+) UTC \((.*)\)", line)
        if m:
            loads.setdefault(r, []).append(f"{m[5]} {m[4]}: {m[1]}/{m[2]}/{m[3]}")


def ms(vals):
    v = sorted(vals)
    med = statistics.median(v)
    spread = (v[-1] - v[0]) / med * 100 if med else 0
    return med, v[0], v[-1], spread


print("## telemetry (events/s; p50 ms; p95 ms; p99 ms)")
for k, per in tele.items():
    rs = sorted(per)
    for i, name in enumerate(["ev/s", "p50", "p95", "p99"]):
        vals = [per[r][i] for r in rs]
        med, lo, hi, sp = ms(vals)
        print(f"{k:42} {name:5} runs {' / '.join(f'{x:g}' for x in vals):30} median {med:g} range {lo:g}-{hi:g} (spread {sp:.0f} %)")
print("\n## queue (p50 / p95 ms)")
for k, per in queue.items():
    rs = sorted(per)
    p50 = [per[r][0] for r in rs]
    p95 = [per[r][1] for r in rs]
    a, b = ms(p50), ms(p95)
    print(f"{k[0]:26} {k[1]} | p50 {' / '.join(map(str, p50)):18} med {a[0]:g} ({a[1]:g}-{a[2]:g}) | p95 {' / '.join(map(str, p95)):18} med {b[0]:g} ({b[1]:g}-{b[2]:g})")
print("\n## cpusplit")
for sec, per in cpu.items():
    for r, g in sorted(per.items()):
        print(sec, r, "api", g[0], "db", g[1], "backends", g[2], "exited", g[3], "allpg", g[4], "wall", g[5])
print("\n## loadavg")
for r, ls in sorted(loads.items()):
    print(r, "; ".join(ls))
