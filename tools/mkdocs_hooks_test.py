#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of mkdocs_hooks.link_issues: plain issue references of the release notes become links."""
from mkdocs_hooks import link_issues

URL = "https://github.com/OliviaDB/oliviadb/issues/"
CASES = [
    ("Refs OliviaDB/oliviadb#911", f"Refs [OliviaDB/oliviadb#911]({URL}911)"),
    ("Refs OliviaDB/oliviadb#1, OliviaDB/oliviadb#22.", f"Refs [OliviaDB/oliviadb#1]({URL}1), [OliviaDB/oliviadb#22]({URL}22)."),
    ("(OliviaDB/oliviadb#7)", f"([OliviaDB/oliviadb#7]({URL}7))"),
    # Already a link, or inside a URL: unchanged.
    (f"[OliviaDB/oliviadb#911]({URL}911)", f"[OliviaDB/oliviadb#911]({URL}911)"),
    ("https://github.com/OliviaDB/oliviadb/issues/5 and OliviaDB/oliviadb/pull/6", "https://github.com/OliviaDB/oliviadb/issues/5 and OliviaDB/oliviadb/pull/6"),
    ("no reference here: #911", "no reference here: #911"),
]
for text, want in CASES:
    got = link_issues(text)
    assert got == want, (text, got)
assert link_issues(link_issues("Refs OliviaDB/oliviadb#911")) == link_issues("Refs OliviaDB/oliviadb#911")
print("mkdocs_hooks_test: ok")
