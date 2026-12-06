# SPDX-License-Identifier: Apache-2.0
# Checks that every target made the same calls with the same results (the CRC of each
# program's status codes, segment names and I/O areas) and prints the table of a run.
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
crc, bad = {}, []
for r in rows:
    k = (r["round"], r["workload"], r["programs"])
    want = crc.setdefault(k, (r["target"], r["crc"], r["calls"]))
    if (want[1], want[2]) != (r["crc"], r["calls"]):
        bad.append(f"round {k[0]} {k[1]} x{k[2]}: {r['target']} differs from {want[0]}")
print("| round | workload | programs | target | ops/s | p50 µs | p99 µs | p99.9 µs | server CPU µs/op | process CPU µs/op | calls/op |")
print("|---|---|---|---|---|---|---|---|---|---|---|")
for r in sorted(rows, key=lambda r: (r["round"], r["workload"], r["programs"], r["target"])):
    s = r["server_cpu_us_per_op"]
    print(f"| {r['round']} | {r['workload']} | {r['programs']} | {r['target']} | {r['ops_per_s']:.0f} | {r['p50_us']} | {r['p99_us']} | {r['p999_us']} | {'' if s is None else s} | {r['process_cpu_us_per_op']} | {r['calls'] / r['ops']:.1f} |")
for b in bad:
    print("DIFFERENCE:", b, file=sys.stderr)
sys.exit(1 if bad else 0)
