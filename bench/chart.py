# SPDX-License-Identifier: Apache-2.0
# docs/assets/diagrams/performance.svg from the two rounds of bench/run.sh (TARGETS="pg olivia
# olivia-native"): operations a second per workload with 16 clients, mean of the rounds, one bar
# per target (native protocol first), on a logarithmic axis.
#   python3 bench/chart.py results/r1.jsonl results/r2.jsonl > docs/assets/diagrams/performance.svg
import json, math, sys
W = [("dossier", "Customer with its tree"), ("payment", "Payment, committed"), ("page", "Page of 50 customers"), ("lookup", "Customer by card number"),
     ("range", "One week of transactions"), ("counter", "Shared counter"), ("recall", "Agent memory: recall"), ("remember", "Agent memory: remember")]
T = [("olivia-native", "d-c-o", "OliviaDB, native protocol"), ("olivia", "d-c-s", "OliviaDB, HTTP"), ("pg", "d-c-p", "PostgreSQL 16")]
acc = {}
for p in sys.argv[1:]:
    seen = set()
    for l in open(p):
        v = json.loads(l)
        k = (v.get("workload"), v.get("target"))
        if "closed_throughput" in v or v.get("workload") == "cdc" or k in seen or "throughput" not in v:
            continue
        seen.add(k)
        acc.setdefault(k, []).append(v["throughput"])
val = {k: sum(x) / len(x) for k, x in acc.items()}
x0, x1, lo, hi = 270, 860, 2, 5
X = lambda v: x0 + (x1 - x0) * (math.log10(max(v, 10 ** lo)) - lo) / (hi - lo)
h = 60 + len(W) * 64 + 40
out = [f'<svg xmlns="http://www.w3.org/2000/svg" class="olv-diagram-svg" viewBox="0 0 900 {h}" role="img" aria-label="OliviaDB against PostgreSQL: operations per second, 16 clients, mean of two rounds"><title>OliviaDB against PostgreSQL: operations per second, 16 clients, mean of two rounds</title>']
lx = 270
for t, c, name in T:
    out.append(f'<rect class="{c}" x="{lx}" y="14" width="14" height="14" rx="3"/><text class="d-h" x="{lx + 20}" y="26" font-size="14">{name}</text>')
    lx += 40 + 8 * len(name)
for e in range(lo, hi + 1):
    x = X(10 ** e)
    out.append(f'<line class="d-grid" x1="{x:.1f}" y1="44" x2="{x:.1f}" y2="{h - 36}"/><text class="d-n" x="{x:.1f}" y="{h - 20}" font-size="12" text-anchor="middle">{["100", "1k", "10k", "100k"][e - 2]}</text>')
out.append(f'<text class="d-n" x="{x1}" y="{h - 4}" font-size="12" text-anchor="end">operations per second (log scale)</text>')
for i, (w, label) in enumerate(W):
    y = 56 + i * 64
    out.append(f'<text class="d-h" x="258" y="{y + 22}" font-size="14" text-anchor="end">{label}</text>')
    for j, (t, c, _) in enumerate(T):
        v = val.get((w, t))
        if v is None:
            continue
        yy = y + j * 18
        out.append(f'<rect class="{c}" x="{x0}" y="{yy}" width="{X(v) - x0:.1f}" height="14" rx="3"><title>{label}, {t}: {v:,.0f}/s</title></rect><text class="d-n" x="{X(v) + 6:.1f}" y="{yy + 12}" font-size="12">{v:,.0f}</text>')
out.append("</svg>")
print("\n".join(out))
