#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The release lines the support policy covers, and the oldest release of each (docs/support-policy.md).

Policy: a minor line (X.Y) is supported until the next minor release plus 3 months; the newest
line is supported. The policy applies to release lines from 0.6 on; earlier lines were
pre-releases and are not supported. The dates are the headings of CHANGELOG.md (`## [X.Y.Z] -
YYYY-MM-DD`; an `[Unreleased]` section is not a release). The upgrade test starts from the oldest
release of each supported line, so a store written by any supported release is shown to upgrade
in place. `--extra X.Y.Z` adds a release that is not a supported line but whose upgrade path is
still tested (the CI job passes the pre-policy 0.5.0). `--unpublished X.Y.Z` leaves a release out
that has its heading but no archive yet: the commit that is about to be tagged.

    tools/supported_lines.py                 # the matrix for the CI `upgrade` job, as JSON
    tools/supported_lines.py --text          # one line per supported line: line, oldest release, supported until
    tools/supported_lines.py --today DATE    # as of DATE (YYYY-MM-DD; default: today, UTC)

Nothing is kept by hand: a new minor release in the changelog adds its line, and a line drops out
three months after its successor's first release.
"""
import argparse
import calendar
import datetime
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
GRACE_MONTHS = 3
# docs/support-policy.md: "The policy applies to release lines from 0.6 on; earlier lines were
# pre-releases and are not supported."
POLICY_FROM = (0, 6)


def add_months(d, n):
    m = d.month - 1 + n
    y, m = d.year + m // 12, m % 12 + 1
    return datetime.date(y, m, min(d.day, calendar.monthrange(y, m)[1]))


def releases(text):
    """[(version tuple, date)] for every dated release heading, oldest first."""
    out = []
    for m in re.finditer(r"^## \[(\d+)\.(\d+)\.(\d+)\] - (\d{4}-\d{2}-\d{2})\s*$", text, re.M):
        out.append(((int(m[1]), int(m[2]), int(m[3])), datetime.date.fromisoformat(m[4])))
    return sorted(out)


def supported(text, today, unpublished=()):
    """[(line, oldest release, supported until or None)] of the lines supported on `today`."""
    rel = [(v, d) for v, d in releases(text) if ".".join(map(str, v)) not in unpublished]
    lines = {}
    for v, d in rel:
        lines.setdefault(v[:2], []).append((v, d))
    keys = sorted(lines)
    out = []
    for i, k in enumerate(keys):
        if k < POLICY_FROM:
            continue
        until = add_months(lines[keys[i + 1]][0][1], GRACE_MONTHS) if i + 1 < len(keys) else None
        if until is None or today <= until:
            out.append((k, lines[k][0][0], until))
    return out


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--today", default=None)
    ap.add_argument("--text", action="store_true")
    ap.add_argument("--extra", action="append", default=[], help="a release to start from although its line is not supported")
    ap.add_argument("--unpublished", action="append", default=[], help="a release that has no archive to start from yet")
    ap.add_argument("--changelog", default=str(ROOT / "CHANGELOG.md"))
    a = ap.parse_args(argv)
    today = datetime.date.fromisoformat(a.today) if a.today else datetime.datetime.now(datetime.timezone.utc).date()
    found = supported(pathlib.Path(a.changelog).read_text(), today, a.unpublished)
    if not found:
        print("no release in the changelog", file=sys.stderr)
        return 1
    if a.text:
        for e in a.extra:
            print(f"extra {e} (not a supported line)")
        for k, v, until in found:
            print(f"{k[0]}.{k[1]} oldest {'.'.join(map(str, v))} supported until {until or 'the next minor release plus 3 months'}")
    else:
        starts = [".".join(map(str, v)) for _, v, _ in found]
        starts = [e for e in a.extra if e not in starts] + starts
        print(json.dumps({"include": [{"from": f} for f in starts]}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
