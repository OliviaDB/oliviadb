# SPDX-License-Identifier: Apache-2.0
# docs/assets/diagrams/dli-jdbc.svg from a run's results: operations a second per workload at
# 16 programs (batch-update: 1), round 1, on a logarithmic axis, one bar per target.
#   python3 bench/dli-jdbc/chart.py results/<run>.jsonl > docs/assets/diagrams/dli-jdbc.svg
import json, math, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
round_ = sys.argv[2] if len(sys.argv) > 2 else "1"
W = [("gu", 16, "GU by key"), ("gnp-dossier", 16, "Dossier: GU + GNP"), ("gn-sweep", 16, "GN sweep (per call)"),
     ("online-mix", 16, "Online mix"), ("batch-update", 1, "Batch update (1 program)")]
T = [("olivia-local", "d-c-o", "OliviaDB in process"), ("olivia-server", "d-c-s", "OliviaDB DL/I server"), ("pg", "d-c-p", "JDBC adapter on PostgreSQL 16")]
val = {(r["workload"], r["programs"], r["target"]): r["ops_per_s"] for r in rows if r["round"] == round_}
x0, x1, lo, hi = 270, 860, 2, 7  # 10^2 .. 10^7 operations a second
X = lambda v: x0 + (x1 - x0) * (math.log10(max(v, 10 ** lo)) - lo) / (hi - lo)
h = 60 + len(W) * 72 + 40
out = [f'<svg xmlns="http://www.w3.org/2000/svg" class="olv-diagram-svg" viewBox="0 0 900 {h}" role="img" aria-label="DL/I programs: operations per second by target"><title>DL/I programs: operations per second by target, round {round_}</title>']
lx = 270
for t, c, name in T:
    out.append(f'<rect class="{c}" x="{lx}" y="14" width="14" height="14" rx="3"/><text class="d-h" x="{lx + 20}" y="26" font-size="14">{name}</text>')
    lx += 30 + 8 * len(name)
for e in range(lo, hi + 1):
    x = X(10 ** e)
    out.append(f'<line class="d-grid" x1="{x:.1f}" y1="44" x2="{x:.1f}" y2="{h - 36}"/><text class="d-n" x="{x:.1f}" y="{h - 20}" font-size="12" text-anchor="middle">{["100", "1k", "10k", "100k", "1M", "10M"][e - 2]}</text>')
out.append(f'<text class="d-n" x="{x1}" y="{h - 4}" font-size="12" text-anchor="end">operations per second (log scale)</text>')
for i, (w, n, label) in enumerate(W):
    y = 56 + i * 72
    out.append(f'<text class="d-h" x="258" y="{y + 24}" font-size="14" text-anchor="end">{label}</text>')
    for j, (t, c, _) in enumerate(T):
        v = val.get((w, n, t))
        if v is None:
            continue
        yy = y + j * 18
        out.append(f'<rect class="{c}" x="{x0}" y="{yy}" width="{X(v) - x0:.1f}" height="14" rx="3"><title>{label}, {t}: {v:,.0f}/s</title></rect>')
        out.append(f'<text class="d-n" x="{X(v) + 6:.1f}" y="{yy + 12}" font-size="12">{v:,.0f}</text>')
out.append("</svg>")
print("\n".join(out))
