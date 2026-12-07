#!/usr/bin/env python3
"""T2.81: summarize ring_overhead_runs.sh outputs.

usage: python3 -I tools/perf/scripts/ring_overhead_summary.py <OUT dir> [<OUT dir> ...]

Writes <first OUT>/summary.txt (one line per run: the run's RESULT line plus the 1-min load
average logged before it) and <first OUT>/summary_table.md (min-max over runs per profile and
mode, a single value when all runs agree to 3 decimals).
"""
import collections
import pathlib
import re
import sys

ORDER = [
    "t32-60fps-60M",
    "t32-144fps-60M",
    "t32-240fps-60M",
    "1080p60-40M",
    "1440p144-170.667M",
    "4K60-160M",
    "4K60-P-near-256KiB-102.4M",
    "synthetic-worst-P-233110B",
]
KEYS = ["rss_end_ratio", "rss_steady_min", "rss_steady_p50", "rss_steady_max", "held_ratio"]


def main(dirs):
    first = pathlib.Path(dirs[0])
    lines, table = [], []
    for d in map(pathlib.Path, dirs):
        rows = collections.defaultdict(list)
        lines.append(f"### {d.name}")
        for f in sorted(d.glob("*_run*.txt")):
            text = f.read_text()
            res = re.search(r"^RESULT (.*)$", text, re.M)
            load = re.search(r"^# loadavg (\S+)", text, re.M)
            if not res:
                continue
            lines.append(f"{f.stem} load1_before={load.group(1) if load else '?'} {res.group(1)}")
            prof, mode, _ = f.stem.rsplit("_", 2)
            kv = {k: float(v) for k, v in re.findall(r"(\w+)=([\d.]+)", res.group(1))}
            kv["load1_before"] = float(load.group(1)) if load else float("nan")
            rows[(prof, mode)].append(kv)
        table.append(f"## {d.name}")
        table.append(
            "| profile | mode | n | payload MiB | RSS/payload end | steady min | steady p50 "
            "| steady max | held/payload | load1 before |"
        )
        table.append("|---|---|---|---|---|---|---|---|---|---|")
        for p in ORDER:
            for m in ("arena", "vec"):
                r = rows.get((p, m))
                if not r:
                    continue

                def rng(k, fmt="{:.3f}"):
                    v = [x[k] for x in r]
                    a, b = fmt.format(min(v)), fmt.format(max(v))
                    return a if a == b else f"{a}-{b}"

                cells = [rng(k) for k in KEYS]
                table.append(
                    f"| {p} | {m} | {len(r)} | {rng('payload_mib', '{:.1f}')} | "
                    + " | ".join(cells)
                    + f" | {rng('load1_before', '{:.2f}')} |"
                )
    (first / "summary.txt").write_text("\n".join(lines) + "\n")
    (first / "summary_table.md").write_text("\n".join(table) + "\n")
    print("\n".join(table))


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    main(sys.argv[1:])
