#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Markdown tables from results/<run>.json: per operation, the median over rounds of each round's
median latency in ms, with the lowest and highest round median in brackets; sizes; loads."""
import json, statistics, sys, collections

d = json.load(open(sys.argv[1]))
cells = collections.defaultdict(list)
order, notes = [], {}
for r in d["results"]:
    if "op" not in r:
        continue
    k = (r["tree"], r["op"])
    if k not in order:
        order.append(k)
    cells[(k, r["system"])].append(r["median_ms"])
    if r.get("note"):
        notes[(k, r["system"])] = r["note"]
systems = ["olivia", "adj", "clo", "ltree", "ns"]
names = {"olivia": "OliviaDB", "adj": "adjacency + CTE", "clo": "closure table", "ltree": "ltree", "ns": "nested sets"}
for tree in ("deep", "wide"):
    print(f"\n### {tree} tree (median ms of the round medians [lowest, highest round])\n")
    print("| operation | " + " | ".join(names[s] for s in systems) + " |")
    print("|---|" + "---|" * len(systems))
    for k in order:
        if k[0] != tree:
            continue
        row = []
        for s in systems:
            v = cells.get((k, s))
            if not v:
                row.append("-")
                continue
            m = statistics.median(v)
            fmt = (lambda x: f"{x:.2f}") if m < 10 else (lambda x: f"{x:.1f}")
            row.append(f"{fmt(m)} [{fmt(min(v))}, {fmt(max(v))}]")
        best = min((statistics.median(cells[(k, s)]), s) for s in systems if cells.get((k, s)))[1]
        row = [("**" + c + "**") if systems[i] == best and c != "-" else c for i, c in enumerate(row)]
        print(f"| {k[1]} | " + " | ".join(row) + " |")
print("\n### notes\n")
for (k, s), n in sorted(notes.items()):
    print(f"* {k[0]} {k[1]} ({names[s]}): {n}")
print("\n### sizes (bytes, tables and indexes)\n")
print(json.dumps(d["sizes"], indent=1))
print("\n### host load (1-minute average at the start and end of each round)\n")
print([ (r.get("round"), r.get("load1"), r.get("load1_end")) for r in d["results"] if "op" not in r])
