#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Citation lint for DL/I behaviour rules.

Every comment in the DL/I crates that states a DL/I behaviour rule (a status code, an
abend code, positioning, key feedback, PROCOPT, command codes, insert/delete/replace
rules) must cite the public manual that
gives the rule: a URL of the manual (ibm.com), its form number (SC19-..., GC19-...), or
its title with the section in quotes (Application Programming APIs, "GN call").

A rule comment without a citation fails, unless it is listed in the allowlist
`tools/dli-citations-allow.txt`, one line per comment:

    <crate-relative path>  <fingerprint>  <class>  <provenance row ids>  # first words

class is `no-source` (no manual found yet; an OliviaDB choice where the manuals are
silent). The
fingerprint is a hash of the comment's words, so it survives moved lines but not an
edited comment: when a comment is rewritten with a citation, its line goes away.

  python3 tools/dli-citations.py               # check (exit 1 on uncited rule comments)
  python3 tools/dli-citations.py --list        # print every uncited rule comment
  python3 tools/dli-citations.py --stale       # also fail on allowlist lines no comment matches
  python3 tools/dli-citations.py --write-allowlist CLASS
      # append the uncited comments to the allowlist with CLASS (for a first run)
"""
import hashlib, pathlib, re, sys

import os

ROOT = pathlib.Path(os.environ.get("OLIVIADB_CITATIONS_ROOT") or pathlib.Path(__file__).resolve().parent.parent)
ALLOW = ROOT / "tools" / "dli-citations-allow.txt"
# The crates whose sources state DL/I behaviour.
CRATES = ["oliviadb-dli", "oliviadb-dli-ffi", "oliviadb-dli-jni"]

# DL/I status codes (two characters) as rule markers. Common English words are left out.
STATUS = (
    "AA AB AC AD AF AH AI AJ AK AL AM AO AP AT AU AY AZ BA BB BC CA CB CC CD CE CF CG CH CI "
    "CJ CK CL CM CN CO CP CR CS DA DJ DX FA FC FD FE FF FG FH FI FM FN FP FR FS FT FV FW GA "
    "GB GC GD GE GG GK GL GP HT II IX LB LC LD LE LF NA NE NI NO RA RC RX SA SB TG UC UR US "
    "UX VI XA XB XC XD XE XF XG XH XI XR XX"
).split()
STATUS_RE = re.compile(r"(?<![A-Za-z0-9_'.-])(" + "|".join(STATUS) + r")(?![A-Za-z0-9_'-])")
MARKERS = [
    STATUS_RE,
    re.compile(r"\bU[0-9]{4}\b"),
    re.compile(r"\bIMS (returns|gives|sets|keeps|leaves|answers|requires|does|ends|refuses|"
               r"rejects|reports|writes|reads|moves|stores|treats|counts|uses|takes|accepts|"
               r"inserts|deletes|replaces|positions|puts|orders)\b"),
    re.compile(r"no manual (states|gives)|OliviaDB's (behaviour|choice|rule|layout)", re.I),
    re.compile(r"\bkey feedback\b", re.I),
    re.compile(r"\bparentage\b", re.I),
    re.compile(r"\bcommand codes?\b", re.I),
    re.compile(r"\b(insert|delete|replace) rules?\b", re.I),
    re.compile(r"\bPROCOPT\b"),
    re.compile(r"\bstatus codes?\b", re.I),
]
MANUALS = (
    "Application Programming APIs|Application Programming|Database Administration|"
    "Database Utilities|System Utilities|System Definition|Messages and Codes|Diagnosis|"
    "Communications and Connections|Operations and Automation|Exit Routines|"
    "High Performance Fast Path Utilities|Fast Path Basic Tools|HP Unload|"
    "System Administration|Commands"
)
CITATION = [
    re.compile(r"ibm\.com/", re.I),
    re.compile(r"\b[SG]C[0-9]{2}-[0-9]{4}"),
    re.compile(r"(" + MANUALS + r")[^\n]{0,80}?[\"“][^\"”]{2,}[\"”]"),
]


def comment_blocks(path):
    """(first line, text) of each comment block: consecutive comment lines, or a comment
    after code on one line. Blocks inside string literals are not told apart (none in
    practice)."""
    lines = path.read_text(encoding="utf-8").splitlines()
    out, cur, start = [], [], 0
    for i, line in enumerate(lines, 1):
        s = line.strip()
        m = re.match(r"^(//[/!]?)(.*)$", s)
        if m:
            if not cur:
                start = i
            cur.append(m.group(2).strip())
            continue
        if cur:
            out.append((start, " ".join(cur)))
            cur = []
        j = line.find("// ")
        if j > 0 and line[:j].count('"') % 2 == 0:
            out.append((i, line[j + 3 :].strip()))
    if cur:
        out.append((start, " ".join(cur)))
    return out


def fingerprint(text):
    words = re.sub(r"[^A-Za-z0-9]+", " ", text).lower().split()
    return hashlib.sha1(" ".join(words).encode()).hexdigest()[:12]


def is_rule(text):
    return any(r.search(text) for r in MARKERS)


def cited(text):
    return any(r.search(text) for r in CITATION)


def sources():
    for base in ("open/crates", "enterprise/crates", "crates"):
        for c in CRATES:
            d = ROOT / base / c / "src"
            if d.is_dir():
                for p in sorted(d.rglob("*.rs")):
                    yield p, f"{c}/{p.relative_to(d.parent).as_posix()}"


def uncited():
    for p, rel in sources():
        for line, text in comment_blocks(p):
            if is_rule(text) and not cited(text):
                yield rel, line, fingerprint(text), text


def allowlist():
    allow = {}
    if ALLOW.exists():
        for n, l in enumerate(ALLOW.read_text(encoding="utf-8").splitlines(), 1):
            l = l.split("#", 1)[0].strip()
            if not l:
                continue
            f = l.split()
            if len(f) < 3 or f[2] != "no-source":
                sys.exit(f"{ALLOW.name}:{n}: expected `path fingerprint class [rows]`")
            allow[(f[0], f[1])] = f[2]
    return allow


def main(argv):
    allow = allowlist()
    found = list(uncited())
    if "--write-allowlist" in argv:
        cls = argv[argv.index("--write-allowlist") + 1]
        new = [(r, l, fp, t) for r, l, fp, t in found if (r, fp) not in allow]
        with ALLOW.open("a", encoding="utf-8") as f:
            for rel, line, fp, text in new:
                f.write(f"{rel}  {fp}  {cls}  -  # {text[:70]}\n")
        print(f"{len(new)} lines added to {ALLOW.relative_to(ROOT)}")
        return 0
    bad = [(r, l, fp, t) for r, l, fp, t in found if (r, fp) not in allow]
    if "--list" in argv:
        for rel, line, fp, text in found:
            print(f"{rel}:{line} {fp} {allow.get((rel, fp), 'UNCITED')}: {text[:150]}")
    for rel, line, fp, text in bad:
        print(f"{rel}:{line}: DL/I rule comment without a manual citation ({fp}): {text[:120]}")
    seen = {(r, fp) for r, _, fp, _ in found}
    stale = [k for k in allow if k not in seen]
    if "--stale" in argv:
        for rel, fp in stale:
            print(f"{ALLOW.name}: {rel} {fp}: no such uncited comment any more (remove the line)")
    n_none = sum(1 for k, v in allow.items() if v == "no-source" and k in seen)
    print(f"dli-citations: {len(found)} uncited rule comments, {n_none} allowed as no-source, "
          f"{len(bad)} failing, {len(stale)} stale allowlist lines")
    return 1 if bad or ("--stale" in argv and stale) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
