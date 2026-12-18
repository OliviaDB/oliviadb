# SPDX-License-Identifier: Apache-2.0
"""MkDocs hooks of the documentation site (mkdocs.yml, `hooks:`).

The specification pages are the pinned copy in spec/ (docs/spec links to it). In the core
repository they link to the core's documentation as ../docs/<page>; on the site that page is
one level up from spec/, so the link is rewritten to ../<page>. Likewise, docs/release-notes.md
includes the repo-root CHANGELOG.md, whose links to docs/<page> become <page> on the site.
"""


from pathlib import Path


def on_page_markdown(markdown, page, config, files):  # noqa: ARG001 (the hook's signature)
    if page.file.src_uri.startswith("spec/"):
        return markdown.replace("](../docs/", "](../")
    if page.file.src_uri == "release-notes.md" and '--8<-- "CHANGELOG.md"' in markdown:
        changelog = (Path(config.config_file_path).parent / "CHANGELOG.md").read_text(encoding="utf-8")
        return markdown.replace('--8<-- "CHANGELOG.md"', changelog.replace("](docs/", "]("))
    return markdown
