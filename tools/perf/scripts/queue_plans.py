#!/usr/bin/env python3
"""Admin-queue plans from queue_explain.sh output: a markdown table on stdout (every
execution: in-DB time, access path on clips, buffers, custom/generic) and the full first and
last plan per filter written to <out file>.

usage: python3 -I tools/perf/scripts/queue_plans.py <OUT>/explain_raw.log <out file>
"""
import re
import sys
from pathlib import Path

raw = Path(sys.argv[1]).read_text().splitlines()
out_full = Path(sys.argv[2])
blocks = []
cur = None
for line in raw:
    if not line.startswith("\t"):
        cur = {"head": line, "body": []}
        blocks.append(cur)
    elif cur is not None:
        cur["body"].append(line[1:])

variant = None
per = {}
for b in blocks:
    text = "\n".join(b["body"])
    m = re.search(r"Query Text: select 'MARK (\S+)'", text)
    if m:
        variant = m[1]
        continue
    if variant is None or "FROM clips c" not in text or "Query Text: SELECT c.id" not in text:
        continue
    per.setdefault(variant, []).append(b)

lines_full = []
print("| filter | exec | in-DB ms | clips access path | rows | buffers (Limit node) | plan |")
print("|---|---|---|---|---|---|---|")
for v, bs in per.items():
    for i, b in enumerate(bs, 1):
        dur = re.search(r"duration: ([\d.]+) ms", b["head"])[1]
        body = b["body"]
        access = []
        for ln in body:
            s = ln.strip()
            mm = re.match(r"->\s+(Bitmap Index Scan on \S+|Index Scan(?: Backward)? using \S+ on clips c|Seq Scan on clips c|Index Only Scan using \S+)", s)
            if mm and ("clips" in mm[1]):
                access.append(mm[1])
        limit_rows = next((re.search(r"rows=(\d+) loops", l)[1] for l in body if l.strip().startswith("Limit")), "?")
        idx = next((k for k, l in enumerate(body) if l.strip().startswith("Limit")), None)
        buf = body[idx + 1].strip().replace("Buffers: ", "") if idx is not None and "Buffers" in body[idx + 1] else "?"
        generic = "generic" if any(re.search(r"~~\* \$\d", l) or re.search(r"= \$\d", l) for l in body if "Cond" in l or "Filter" in l) else "custom"
        print(f"| {v} | {i} | {dur} | {'; '.join(access) or '-'} | {limit_rows} | {buf} | {generic} |")
        if i in (1, len(bs)):
            lines_full.append(f"===== {v}, execution {i} of {len(bs)} ({generic} plan) =====")
            lines_full.append(b["head"])
            lines_full.extend("\t" + l for l in body)
            lines_full.append("")
out_full.write_text("\n".join(lines_full) + "\n")
