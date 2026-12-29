# SPDX-License-Identifier: Apache-2.0
"""MkDocs hooks of the documentation site (mkdocs.yml, `hooks:`).

The specification pages are the pinned copy in spec/ (docs/spec links to it). In the core
repository they link to the core's documentation as ../docs/<page>; on the site that page is
one level up from spec/, so the link is rewritten to ../<page>. Likewise, docs/release-notes.md
includes the repo-root CHANGELOG.md, whose links to docs/<page> become <page> on the site and whose
issue references (`OliviaDB/oliviadb#N`, `#N`) become links to the issue.

Every page gets a description of its own for search results (its `description:` front matter, or
the first sentences of its text), and a page whose title names no topic outside the navigation
tree ("Overview", "7. Cut over") gets its section's name in the `<title>` (OliviaDB/oliviadb#882).
"""


import html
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


# A description is cut at a word near this length (search engines show about that much).
DESCRIPTION = 200
# Blocks that are not prose: fenced code, comments, headings, quotes, tables, HTML, snippet and
# admonition or tab markers with their indented bodies, rules, images.
NOT_PROSE = ("#", ">", "|", "<", "--8<--", "!!!", "???", "===", "---", "![", "    ", "\t")
SENTENCE_END = re.compile(r"(?<!e\.g)(?<!i\.e)(?<!\bvs)[.!?](?=\s|$)")


def prose(markdown):
    """The paragraphs of the page's text, in order, as plain text."""
    markdown = re.sub(r"(?ms)\A---\n.*?\n---\n", "", markdown)
    markdown = re.sub(r"(?s)<!--.*?-->", "", markdown)
    markdown = re.sub(r"(?ms)^\s*(```|~~~).*?^\s*\1\s*$", "", markdown)
    for block in re.split(r"\n\s*\n", markdown):
        lines = block.strip("\n").split("\n")
        while lines and lines[0].startswith("#"):
            lines = lines[1:]
        if not lines or lines[0].startswith(NOT_PROSE):
            continue
        # A list: its first item's text, when the page has no paragraph before it.
        text = " ".join(line.strip() for line in lines)
        text = re.sub(r"^([*+-]|\d+\.) ", "", text)
        text = re.sub(r"!\[[^\]]*\]\([^)]*\)", "", text)
        text = re.sub(r"\[([^\]]*)\](\([^)]*\)|\[[^\]]*\])", r"\1", text)
        text = re.sub(r"<[a-zA-Z/][^>]*>|\{[:#.][^}]*\}", "", text)
        text = re.sub(r"(\*\*|\*|`|\b_|_\b)", "", text)
        text = " ".join(text.split())
        if text:
            yield text


def describe(markdown):
    """The first sentences of the page, at least 60 characters where it has them."""
    said = ""
    for text in prose(markdown):
        said = f"{said} {text}".strip()
        if len(said) >= 60:
            break
    for end in SENTENCE_END.finditer(said):
        if end.end() >= 60:
            said = said[: end.end()]
            break
    # A label that opens the page says nothing in a search result.
    said = re.sub(r"^(In short|What it (is|does))[.:] *", "", said)
    said = said[:1].upper() + said[1:] if said.split(" ", 1)[0].isalpha() and not said.startswith("oliviadb") else said
    if len(said) > DESCRIPTION:
        said = said[:DESCRIPTION].rsplit(" ", 1)[0].rstrip(",;:(") + " ..."
    return said


def title_of(page):
    """The `<title>` of a page whose own title names no topic, else None."""
    title = str(page.title or "")
    if not page.ancestors or not (title == "Overview" or re.match(r"\d+\. ", title)):
        return None
    return f"{page.ancestors[0].title}: {title}"


# The same page is written for each language of the SDK, often with the same first sentence.
LANGUAGES = {"python": "Python", "typescript": "TypeScript", "java": "Java", "rust": "Rust"}


def on_page_markdown(markdown, page, config, files):  # noqa: ARG001 (the hook's signature)
    meta = page.meta
    if "title" not in meta and (title := title_of(page)):
        meta["title"] = html.escape(title, quote=False)
    if "description" not in meta:
        source = markdown
        if page.file.src_uri == "release-notes.md":
            source = "# Release notes\n\nWhat changed in each release of OliviaDB, newest first, with the changes to make when upgrading."
        if said := describe(source):
            language = re.match(r"sdk2/([a-z]+)/", page.file.src_uri)
            if language and language[1] in LANGUAGES:
                said = f"{LANGUAGES[language[1]]}: {said}"
            meta["description"] = html.escape(said)
    if page.file.src_uri.startswith("spec/"):
        return markdown.replace("](../docs/", "](../")
    if page.file.src_uri == "release-notes.md" and '--8<-- "CHANGELOG.md"' in markdown:
        changelog = (Path(config.config_file_path).parent / "CHANGELOG.md").read_text(encoding="utf-8")
        return markdown.replace('--8<-- "CHANGELOG.md"', link_issues(changelog.replace("](docs/", "](")))
    return markdown
