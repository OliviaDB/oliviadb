# SPDX-License-Identifier: Apache-2.0
"""MkDocs hooks of the documentation site (mkdocs.yml, `hooks:`).

The specification pages are the pinned copy in spec/ (docs/spec links to it). In the core
repository they link to the core's documentation as ../docs/<page>; on the site that page is
one level up from spec/, so the link is rewritten to ../<page>.
"""


def on_page_markdown(markdown, page, config, files):  # noqa: ARG001 (the hook's signature)
    if page.file.src_uri.startswith("spec/"):
        return markdown.replace("](../docs/", "](../")
    return markdown
