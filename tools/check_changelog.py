#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""CHANGELOG.md headings (OliviaDB/oliviadb#1185): no empty section, no heading with an open
parenthesis (a cut or interleaved line), none that begins with a list mark.

    python3 tools/check_changelog.py [FILE]
"""
import pathlib
import re
import sys

HEADING = re.compile(r"(#{1,6})\s+(.*)")
LIST_MARK = re.compile(r"(^|\()\s*[-*+]\s")


def problems(text):
    lines = re.sub(r"<!--.*?-->", "", text, flags=re.S).split("\n")
    out = []
    in_code = False
    headings = []  # (line number, level, title, has text before the next heading)
    for number, line in enumerate(lines, 1):
        if line.lstrip().startswith("```"):
            in_code = not in_code
        m = None if in_code else HEADING.fullmatch(line)
        if m:
            headings.append([number, len(m[1]), m[2], False])
        elif line.strip() and headings:
            headings[-1][3] = True
    for i, (number, level, title, has_text) in enumerate(headings):
        deeper = i + 1 < len(headings) and headings[i + 1][1] > level
        if not has_text and not deeper and title != "[Unreleased]":
            out.append(f"line {number}: empty section: {title}")
        bare = re.sub(r"`[^`]*`", "", title)
        if bare.count("(") != bare.count(")"):
            out.append(f"line {number}: open parenthesis in a heading: {title}")
        if LIST_MARK.search(bare):
            out.append(f"line {number}: heading begins with a list mark: {title}")
    return out


def main(argv):
    root = pathlib.Path(__file__).resolve().parent.parent
    path = pathlib.Path(argv[0]) if argv else root / "CHANGELOG.md"
    found = problems(path.read_text(encoding="utf-8"))
    for problem in found:
        print(f"{path.name}: {problem}")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
