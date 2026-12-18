#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Builds the labelled deduplication set (docs/benchmarks-dedup.md): pairs of claims, each pair
written in a fresh tenant, the first claim then the second. Deterministic (seed 209); every
pair carries its label and category. Written by hand-made templates and word lists, not taken
from any other benchmark.

  python3 tools/bench/dedup/make_set.py > bench/dedup/pairs.json
"""
import json, random, sys, unicodedata

R = random.Random(209)
FIRST = "Maria Pedro Anna Lucas Sofia Mateo Elena Hugo Clara Diego Laura Victor Irene Tomas Nora Pablo Alice Bruno Carla Dario Eva Felix Gina Hans Iris Jonas Katia Leon Mona Nils".split()
LAST = "Garcia Martinez Lopez Schmidt Rossi Novak Ivanov Dubois Jensen Silva Costa Ferrari Weber Kowalski Horvat Nielsen Petrov Santos Moreau Fischer Bianchi Larsen Popescu Haas Keller Vogel Brandt Engel Roth Lindqvist".split()
ORG_BASE = "Acme Globex Initech Umbra Vertex Nimbus Helix Quanta Borealis Cobalt Delta Ember Falcon Granite Harbor Ionic Juniper Krypton Lumen Meridian".split()
CITY = "Lisbon Oslo Prague Turin Gdansk Porto Bergen Leeds Lyon Graz Split Cork Bonn Riga Malmo".split()
OTHER_CITY = "Madrid Vienna Dublin Zurich Athens Sofia Tallinn Basel Ghent Seville".split()
NICK = {"Robert": "Bob", "William": "Bill", "Elizabeth": "Liz", "Richard": "Dick", "Margaret": "Peggy", "James": "Jim", "Katherine": "Kate", "Alexander": "Alex", "Thomas": "Tom", "Edward": "Ted"}
FULLN = list(NICK)
pairs = []


def pair(cat, label, a, b):
    if pairs and pairs[-1]["category"] != cat:
        used.clear()   # a name is used once within a category
    pairs.append(dict(id=len(pairs) + 1, category=cat, label=label, a=a, b=b))


def claim(entity, attr, value, verb=None):
    verb = verb or {"employer": "works at", "location": "lives in", "email": "has the email", "role": "is the", "budget": "has a budget of"}.get(attr, "has " + attr)
    return dict(entity=entity, attr=attr, value=value, text=f"{entity} {verb} {value}.")


def person():
    return R.choice(FIRST), R.choice(LAST)


def strip_marks(s):
    return "".join(c for c in unicodedata.normalize("NFD", s) if unicodedata.category(c) != "Mn")


N = 40
used = set()
def uniq(f):
    while True:
        v = f()
        if v not in used:
            used.add(v)
            return v

# ---- entity surface forms (same attribute, same value): duplicates
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    pair("entity: case, spacing, trailing punctuation", "duplicate", claim(f"{f} {l}", "employer", v), claim(f"{f.lower()}  {l.upper()}.", "employer", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    fa, la = f + "é", l + "ñ"
    pair("entity: diacritics", "duplicate", claim(f"{fa} {la}", "location", v), claim(f"{strip_marks(fa)} {strip_marks(la)}", "location", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    pair("entity: family name first", "duplicate", claim(f"{f} {l}", "location", v), claim(f"{l}, {f}", "location", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    pair("entity: initial for the given name", "duplicate", claim(f"{f} {l}", "location", v), claim(f"{f[0]}. {l}", "location", v))
for k in range(N):
    full = FULLN[k % len(FULLN)]
    l = R.choice(LAST); v = R.choice(CITY)
    pair("entity: nickname", "duplicate", claim(f"{full} {l}", "location", v), claim(f"{NICK[full]} {l}", "location", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    pair("entity: title or suffix added", "duplicate", claim(f"{f} {l}", "employer", v), claim(R.choice(["Dr.", "Prof.", "Mr.", "Ms."]) + f" {f} {l}", "employer", v))
for _ in range(N):
    b = uniq(lambda: R.choice(ORG_BASE) + R.choice(["", " Systems", " Labs", " Group"])); v = R.choice(CITY)
    pair("entity: company form (Corp, Corporation, Inc.)", "duplicate", claim(f"{b} Corp", "location", v), claim(R.choice([f"{b} Corporation", f"{b}, Inc."]), "location", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    i = R.choice([j for j in range(1, len(l) - 1) if l[j] != l[j + 1]])   # two equal letters swapped change nothing
    typo = l[:i] + l[i + 1] + l[i] + l[i + 2:]
    pair("entity: one-letter misspelling", "duplicate", claim(f"{f} {l}", "location", v), claim(f"{f} {typo}", "location", v))
# ---- entity pairs that are different entities: distinct
for _ in range(N):
    l = R.choice(LAST); f1, f2 = R.sample(FIRST, 2); v = R.choice(CITY)
    pair("different entity: same family name", "distinct", claim(f"{f1} {l}", "location", v), claim(f"{f2} {l}", "location", v))
for _ in range(N):
    f = R.choice(FIRST); l1, l2 = R.sample(LAST, 2); v = R.choice(CITY)
    pair("different entity: same given name", "distinct", claim(f"{f} {l1}", "location", v), claim(f"{f} {l2}", "location", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    a, b = R.choice([("John", "Jon"), ("Mario", "Maria"), ("Anna", "Anne"), ("Elena", "Helena"), ("Lucas", "Lukas"), ("Pablo", "Pavel")])
    pair("different entity: names one letter apart", "distinct", claim(f"{a} {l}", "location", v), claim(f"{b} {l}", "location", v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    pair("different entity: generational suffix", "distinct", claim(f"{f} {l} Sr.", "location", v), claim(f"{f} {l} Jr.", "location", v))
for _ in range(N):
    f, l = uniq(person); v1, v2 = R.sample(CITY, 2)
    pair("different entity: same full name, other person (the text says so)", "distinct",
         claim(f"{f} {l}", "location", v1, f"(the engineer) lives in"), claim(f"{f} {l}", "location", v2, f"(the pianist, not the engineer) lives in"))
for _ in range(N):
    b = R.choice(ORG_BASE); v = R.choice(CITY)
    pair("different entity: companies sharing a first word", "distinct", claim(f"{b} Corp", "location", v), claim(f"{b} Labs", "location", v))
# ---- attribute forms (same entity, same value)
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    a1, a2 = R.choice([("employer", "Employer"), ("employer", "EMPLOYER"), ("employer", "Employer "), ("job title", "job_title"), ("home address", "Home-Address")])
    pair("attribute: case, spacing, separators", "duplicate", claim(f"{f} {l}", a1, v), claim(f"{f} {l}", a2, v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    a1, a2 = R.choice([("employer", "works_at"), ("employer", "company"), ("works_at", "workplace"), ("location", "lives_in"), ("location", "city"), ("location", "residence")])
    pair("attribute: synonym in the built-in table", "duplicate", claim(f"{f} {l}", a1, v), claim(f"{f} {l}", a2, v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    a1, a2 = R.choice([("employer", "employed_by"), ("employer", "works_for"), ("employer", "current_employer"), ("location", "based_in"), ("location", "current_city"), ("location", "home_city")])
    pair("attribute: synonym not in the table", "duplicate", claim(f"{f} {l}", a1, v), claim(f"{f} {l}", a2, v))
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    a1, a2 = R.choice([("employer", "previous_employer"), ("location", "birthplace"), ("email", "work_email"), ("role", "previous_role"), ("budget", "spent")])
    pair("different attribute: related but not the same", "distinct", claim(f"{f} {l}", a1, v), claim(f"{f} {l}", a2, v))
# ---- values (same entity, same attribute)
for _ in range(N):
    f, l = uniq(person); v = R.choice(ORG_BASE) + " Corp"
    pair("value: case and punctuation", "duplicate", claim(f"{f} {l}", "employer", v), claim(f"{f} {l}", "employer", v.lower() + "."))
FORMS = [("30 seconds", "30s"), ("5,000 USD", "5000 USD"), ("March 3, 2026", "3 March 2026"), ("New York", "New York City"), ("two weeks", "14 days"),
         ("20 percent", "20%"), ("Dr. Garcia", "Garcia"), ("the blue model", "blue model"), ("1.5 GB", "1.5 gigabytes"), ("10 km", "10 kilometres")]
for k in range(N):
    f, l = uniq(person); a, b = FORMS[k % len(FORMS)]
    pair("value: same fact, another notation", "duplicate", claim(f"{f} {l}", "budget", a, "has a budget of"), claim(f"{f} {l}", "budget", b, "has a budget of"))
for _ in range(N):
    f, l = uniq(person); v1, v2 = R.sample([b + " Corp" for b in ORG_BASE], 2)
    pair("value: a new value (an update)", "update", claim(f"{f} {l}", "employer", v1), claim(f"{f} {l}", "employer", v2))
for _ in range(N):
    f, l = uniq(person); n = R.choice([30, 45, 60, 90, 120]); 
    pair("value: update that differs by one digit or word", "update", claim(f"{f} {l}", "budget", f"{n} seconds", "has a budget of"), claim(f"{f} {l}", "budget", f"{n * 10} seconds", "has a budget of"))
# ---- exact repeats
for _ in range(N):
    f, l = uniq(person); v = R.choice(CITY)
    pair("exact repeat", "duplicate", claim(f"{f} {l}", "location", v), claim(f"{f} {l}", "location", v))
json.dump(dict(seed=209, labels="duplicate: the same fact (expected decision Reinforce); update: same entity and attribute, another value (Supersede); distinct: another entity or attribute (New)", pairs=pairs), sys.stdout, indent=0, ensure_ascii=False)
