#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of mkdocs_hooks.link_issues: plain issue references of the release notes become links."""
from mkdocs_hooks import describe, link_issues

URL = "https://github.com/OliviaDB/oliviadb/issues/"
CASES = [
    ("Refs OliviaDB/oliviadb#911", f"Refs [OliviaDB/oliviadb#911]({URL}911)"),
    ("Refs OliviaDB/oliviadb#1, OliviaDB/oliviadb#22.", f"Refs [OliviaDB/oliviadb#1]({URL}1), [OliviaDB/oliviadb#22]({URL}22)."),
    ("(OliviaDB/oliviadb#7)", f"([OliviaDB/oliviadb#7]({URL}7))"),
    # Already a link, or inside a URL: unchanged.
    (f"[OliviaDB/oliviadb#911]({URL}911)", f"[OliviaDB/oliviadb#911]({URL}911)"),
    ("https://github.com/OliviaDB/oliviadb/issues/5 and OliviaDB/oliviadb/pull/6", "https://github.com/OliviaDB/oliviadb/issues/5 and OliviaDB/oliviadb/pull/6"),
    # Every other reference outside code: bare, in a heading, later in a list (OliviaDB/oliviadb#987).
    ("a reference: #911", f"a reference: [#911]({URL}911)"),
    ("#### Damaged data, OliviaDB/oliviadb#1077", f"#### Damaged data, [OliviaDB/oliviadb#1077]({URL}1077)"),
    ("Refs OliviaDB/oliviadb#5, #655 (#694,\n#599)", f"Refs [OliviaDB/oliviadb#5]({URL}5), [#655]({URL}655) ([#694]({URL}694),\n[#599]({URL}599))"),
    ("OliviaDB/oliviadb-enterprise#20", "[OliviaDB/oliviadb-enterprise#20](https://github.com/OliviaDB/oliviadb-enterprise/issues/20)"),
    # Code, link targets and names with a number are left alone.
    ("`#911` and\n```\nx #5\n```\nPKCS#8 [a `b` #3](docs/x.md#4-y) <!-- #7 -->", "`#911` and\n```\nx #5\n```\nPKCS#8 [a `b` #3](docs/x.md#4-y) <!-- #7 -->"),
]
for text, want in CASES:
    got = link_issues(text)
    assert got == want, (text, got)
assert link_issues(link_issues("Refs OliviaDB/oliviadb#911")) == link_issues("Refs OliviaDB/oliviadb#911")
DESCRIPTIONS = [
    ("# Backup\n\n!!! tip\n    Read this.\n\n```sh\nls\n```\n\nA backup is a **copy** of the [store](store.md), e.g. a `tar` file. Restore it with `restore`. More.",
     "A backup is a copy of the store, e.g. a tar file. Restore it with restore."),
    ("<!-- SPDX -->\n# T\n\n| a |\n|---|\n\n* One item of a list that is long enough to stand as the description of a page.",
     "One item of a list that is long enough to stand as the description of a page."),
    ("# Only a title", ""),
]
for text, want in DESCRIPTIONS:
    assert describe(text) == want, (text, describe(text))
assert len(describe("word " * 100)) <= 204
print("mkdocs_hooks_test: ok")
