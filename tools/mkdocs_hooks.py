# SPDX-License-Identifier: Apache-2.0
"""MkDocs hooks of the documentation site (mkdocs.yml, `hooks:`).

The specification pages are the pinned copy in spec/ (docs/spec links to it). In the core
repository they link to the core's documentation as ../docs/<page>; on the site that page is
one level up from spec/, so the link is rewritten to ../<page>. Likewise, docs/release-notes.md
includes the repo-root CHANGELOG.md, whose links to docs/<page> become <page> on the site and whose
issue references (`OliviaDB/oliviadb#N`) become links to the issue.
"""


import re
from pathlib import Path

# `OliviaDB/oliviadb#123` in plain text (not already inside a link, not part of a URL or a longer
# name): the release notes of GitHub link them, so the site does too (OliviaDB/oliviadb#987).
ISSUE_REF = re.compile(r"(?<![\w/\[])OliviaDB/oliviadb#(\d+)\b(?!\])")


def link_issues(text):
    return ISSUE_REF.sub(lambda m: f"[OliviaDB/oliviadb#{m[1]}](https://github.com/OliviaDB/oliviadb/issues/{m[1]})", text)


def on_page_markdown(markdown, page, config, files):  # noqa: ARG001 (the hook's signature)
    if page.file.src_uri.startswith("spec/"):
        return markdown.replace("](../docs/", "](../")
    if page.file.src_uri == "release-notes.md" and '--8<-- "CHANGELOG.md"' in markdown:
        changelog = (Path(config.config_file_path).parent / "CHANGELOG.md").read_text(encoding="utf-8")
        return markdown.replace('--8<-- "CHANGELOG.md"', link_issues(changelog.replace("](docs/", "](")))
    return markdown
