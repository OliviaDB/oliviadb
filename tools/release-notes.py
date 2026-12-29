#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The body of a GitHub Release: the CHANGELOG section of the version.

    python3 tools/release-notes.py X.Y.Z [CHANGELOG.md]

GitHub refuses a release body of more than 125,000 characters. A section that is longer is given
without some of its parts (`###` and `####`), in the order of the file, and ends with a link to the
whole file at the tag; the parts under a Security heading or that speak of security are kept before
any other. release.yml writes
the body with this script and the `notes` step of the release smoke test compares with it.
"""
import pathlib
import re
import sys

LIMIT = 125_000
URL = "https://github.com/OliviaDB/oliviadb/blob/v{}/CHANGELOG.md"


def section(changelog, version):
    m = re.search(rf"^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|\Z)", changelog, re.M | re.S)
    if not m or not m.group(1).strip():
        raise SystemExit(f"CHANGELOG.md has no section [{version}]")
    return m.group(1)


def body(changelog, version, limit=LIMIT):
    text = section(changelog, version)
    if len(text) <= limit:
        return text
    footer = f"The other changes of this release are in [CHANGELOG.md]({URL.format(version)}).\n"
    parts = re.split(r"^(?=###{1,2} )", text, flags=re.M)
    room = limit - len(footer) - len(parts[0])
    first, group = [], False
    for i in range(1, len(parts)):
        if not parts[i].startswith("####"):
            group = bool(re.match(r"(?i)###.*security", parts[i]))
        if group or re.search(r"(?i)\A###.*security|\*\*security", parts[i]):
            first.append(i)
    kept = {0}
    for i in first + [i for i in range(1, len(parts)) if i not in first]:
        if len(parts[i]) <= room:
            kept.add(i)
            room -= len(parts[i])
    return "".join(parts[i] for i in sorted(kept)) + footer


if __name__ == "__main__":
    log = pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else "CHANGELOG.md").read_text(encoding="utf-8")
    sys.stdout.write(body(log, sys.argv[1]))
