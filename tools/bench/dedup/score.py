#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Scores the decisions of dedup_bench against the labels of the set (docs/benchmarks-dedup.md).

  python3 tools/bench/dedup/score.py bench/dedup/pairs.json decisions.jsonl

Labels: duplicate (the same fact; the right decision of the second call is Reinforce), update (same
entity and attribute, another value; Supersede), distinct (another entity or attribute; New).
Missed duplicate: a duplicate pair whose second call is not Reinforce (the fact is kept twice).
False merge: a distinct pair whose second call is not New (two entities or attributes became one
slot), or an update pair whose second call is Reinforce (two values became one).
"""
import collections, json, sys

pairs = {p["id"]: p for p in json.load(open(sys.argv[1]))["pairs"]}
rows = [json.loads(l) for l in open(sys.argv[2])]
assert len(rows) == len(pairs) and all(r["a"] == "New" for r in rows), "the first call of every pair must be New"
cat = collections.OrderedDict()
tot = collections.Counter()
for r in rows:
    p = pairs[r["id"]]
    b = r["b"].split(":")[0]
    lab = p["label"]
    miss = lab == "duplicate" and b != "Reinforce"
    fm = (lab == "distinct" and b != "New") or (lab == "update" and b == "Reinforce")
    c = cat.setdefault((p["category"], lab), collections.Counter())
    c["n"] += 1
    c["wrong"] += miss or fm
    c["decision " + b] += 1
    tot[lab] += 1
    tot["miss"] += miss
    tot["fm"] += fm
print("| category | label | pairs | second call: decisions | wrong |")
print("|---|---|---|---|---|")
for (name, lab), c in cat.items():
    dec = ", ".join(f"{k[9:]} {v}" for k, v in sorted(c.items()) if k.startswith("decision "))
    kind = "missed duplicate" if lab == "duplicate" else "false merge"
    print(f"| {name} | {lab} | {c['n']} | {dec} | {c['wrong']} ({kind}) |")
nd, nn = tot["duplicate"], tot["distinct"] + tot["update"]
print()
print(f"missed-duplicate rate: {tot['miss']} of {nd} duplicate pairs = {100 * tot['miss'] / nd:.1f}%")
print(f"false-merge rate: {tot['fm']} of {nn} different pairs (distinct {tot['distinct']}, update {tot['update']}) = {100 * tot['fm'] / nn:.1f}%")
