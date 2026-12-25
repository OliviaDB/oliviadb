# SPDX-License-Identifier: Apache-2.0
"""MkDocs hooks of the documentation site (mkdocs.yml, `hooks:`).

The specification pages are the pinned copy in spec/ (docs/spec links to it). In the core
repository they link to the core's documentation as ../docs/<page>; on the site that page is
one level up from spec/, so the link is rewritten to ../<page>. Likewise, docs/release-notes.md
includes the repo-root CHANGELOG.md, whose links to docs/<page> become <page> on the site and whose
issue references (`OliviaDB/oliviadb#N`, `#N`) become links to the issue.
"""


import re
from pathlib import Path

# An issue reference in plain text: `OliviaDB/oliviadb#123`, a sibling repository's, or a bare `#123`
# (this repository's). The release notes of GitHub link them, so the site does too
# (OliviaDB/oliviadb#987). Code, comments, links and URLs are matched first and left as they are.
ISSUE_REF = re.compile(
    r"(?P<skip>```.*?```|<!--.*?-->|\[[^\[\]]*\]\([^()\s]*\)|`[^`]*`|https?://\S+)"
    r"|(?<![\w/\[&#-])(?P<repo>OliviaDB/oliviadb(?:-[a-z]+)?)?#(?P<n>\d+)\b",
    re.S,
)


def link_issues(text):
    def link(m):
        if m["skip"]:
            return m[0]
        repo = m["repo"] or "OliviaDB/oliviadb"
        return f"[{m[0]}](https://github.com/{repo}/issues/{m['n']})"

    return ISSUE_REF.sub(link, text)


def on_page_markdown(markdown, page, config, files):  # noqa: ARG001 (the hook's signature)
    if page.file.src_uri.startswith("spec/"):
        return markdown.replace("](../docs/", "](../")
    if page.file.src_uri == "release-notes.md" and '--8<-- "CHANGELOG.md"' in markdown:
        changelog = (Path(config.config_file_path).parent / "CHANGELOG.md").read_text(encoding="utf-8")
        return markdown.replace('--8<-- "CHANGELOG.md"', link_issues(changelog.replace("](docs/", "](")))
    return markdown
