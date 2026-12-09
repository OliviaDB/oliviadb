# SPDX-License-Identifier: Apache-2.0
# docs/assets/diagrams/protocols.svg from run.sh's JSON lines (rounds averaged): operations a
# second for a get by key and a page of 50, one bar per protocol, in the project's order
# (native protocol and MCP first), on a logarithmic axis.
#   python3 bench/protocols/chart.py results/X.jsonl results/Y.jsonl > docs/assets/diagrams/protocols.svg
import json, math, sys
G = [("native", "Native protocol", "d-c-o"), ("mcp", "MCP", "d-c-o"), ("dli-tcp", "DL/I, TCP", "d-c-s"), ("dli-unix", "DL/I, Unix socket", "d-c-s"),
     ("sql", "SQL, OliviaDB schema", "d-c-s"), ("sql-dli", "SQL, DBD/PSB", "d-c-s"), ("http", "HTTP", "d-c-s"), ("redis", "Redis facade", "d-c-p")]
W = [("get", "Get a customer by key"), ("page", "Page of 50 customers")]
acc = {}
for p in sys.argv[1:]:
    for l in open(p):
        v = json.loads(l)
        acc.setdefault((v["group"], v["workload"]), []).append(v["throughput"])
val = {k: sum(x) / len(x) for k, x in acc.items()}
x0, x1, lo, hi = 270, 860, 2, 6
X = lambda v: x0 + (x1 - x0) * (math.log10(max(v, 10 ** lo)) - lo) / (hi - lo)
bh = 17
h = 50 + len(W) * (len(G) * bh + 26) + 36
out = [f'<svg xmlns="http://www.w3.org/2000/svg" class="olv-diagram-svg" viewBox="0 0 900 {h}" role="img" aria-label="Operations per second by protocol"><title>Operations per second by protocol, 16 clients</title>']
for e in range(lo, hi + 1):
    x = X(10 ** e)
    out.append(f'<line class="d-grid" x1="{x:.1f}" y1="30" x2="{x:.1f}" y2="{h - 36}"/><text class="d-n" x="{x:.1f}" y="{h - 20}" font-size="12" text-anchor="middle">{["100", "1k", "10k", "100k", "1M"][e - 2]}</text>')
out.append(f'<text class="d-n" x="{x1}" y="{h - 4}" font-size="12" text-anchor="end">operations per second (log scale)</text>')
y = 40
for w, label in W:
    out.append(f'<text class="d-h" x="20" y="{y + 12}" font-size="14" font-weight="bold">{label}</text>')
    y += 22
    for g, name, c in G:
        v = val.get((g, w))
        if v is not None:
            out.append(f'<rect class="{c}" x="{x0}" y="{y}" width="{X(v) - x0:.1f}" height="{bh - 4}" rx="3"><title>{name}: {v:,.0f}/s</title></rect><text class="d-n" x="{X(v) + 6:.1f}" y="{y + 11}" font-size="12">{v:,.0f}</text>')
        out.append(f'<text class="d-h" x="258" y="{y + 11}" font-size="13" text-anchor="end">{name}</text>')
        y += bh
    y += 4
out.append("</svg>")
print("\n".join(out))
