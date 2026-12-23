#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""docs/status.md: the generated parts (latest release, releases, roadmap) and their check.

    python3 tools/status.py --update   # after the CHANGELOG heading of a release is written
    python3 tools/status.py [X.Y.Z]    # check (check.sh; the release workflow passes the tag)

--update reads the released versions from CHANGELOG.md and the themes and progress of the
releases from the GitHub milestones of OliviaDB/oliviadb (`gh api`, any account: the repository
is public), and rewrites the blocks between `<!-- status:NAME -->` and `<!-- /status:NAME -->`.
The check needs no network: it fails when the page was not regenerated for the release, that
is when `<!-- status-release: X.Y.Z -->` is not the release version (the workspace version in
Cargo.toml, or the argument) or the latest release block does not name it.
"""
import json
import pathlib
import re
import subprocess
import sys
from datetime import date

ROOT = pathlib.Path(__file__).resolve().parent.parent
PAGE = ROOT / "docs" / "status.md"
REPO = "OliviaDB/oliviadb"
MARKER = re.compile(r"<!--\s*status-release:\s*(\d+\.\d+\.\d+)\s*-->")
HEADING = re.compile(r"^## \[(\d+\.\d+\.\d+)\] - (\d{4}-\d{2}-\d{2})", re.M)
RELEASES_SHOWN = 8
BAR = 10


def version_key(v):
    return tuple(int(x) for x in v.split("."))


def released(changelog):
    """[(version, date)] newest first, from the CHANGELOG headings."""
    return [(v, d) for v, d in HEADING.findall(changelog)]


def note(changelog, version):
    """What users got, when the release's CHANGELOG section says it in a `<!-- status: ... -->` line
    under its heading: a milestone title says what was planned."""
    m = re.search(rf"^## \[{re.escape(version)}\][^\n]*\n<!-- status: (.*?) -->$", changelog, re.M)
    return m.group(1).replace("|", "\\|") if m else None


def intro(changelog, version):
    """The first sentence of a release's own paragraph in the CHANGELOG (before its first `###`)."""
    m = re.search(rf"^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^##)", changelog, re.M | re.S)
    text = " ".join(m.group(1).split()) if m else ""
    if not text or text.startswith("#"):
        return None
    first = re.split(r"(?<=\.) ", text, maxsplit=1)[0]
    return first.replace("|", "\\|")


def merged(m):
    return (m.get("description") or "").startswith("Merged into")


def theme(description):
    """A milestone description as a table cell: the part before the first colon in bold."""
    text = " ".join((description or "").split()).replace("|", "\\|")
    head, sep, rest = text.partition(": ")
    if sep and len(head) <= 60:
        return f"**{head}**: {rest}"
    return text


def day(iso):
    d = date.fromisoformat(iso)
    return f"{d.day} {d.strftime('%b')} {d.year}"


def bar(closed, total):
    if total == 0:
        return "not started"
    full = round(BAR * closed / total)
    return f"`{'█' * full}{'░' * (BAR - full)}` {closed} of {total}"


def render_now(versions, milestones):
    latest, when = versions[0]
    ahead = upcoming(versions, milestones)
    rows = [f"* **Latest release:** [{latest}](https://github.com/{REPO}/releases/tag/v{latest}),"
            f" {day(when)} ([release notes](release-notes.md))"]
    if ahead:
        m = ahead[0]
        rows.append(f"* **Next release:** [{m['title']}]({m['html_url']}), {theme(m.get('description'))}")
    return "\n".join(rows)


def render_releases(versions, milestones, changelog=""):
    by_title = {m["title"]: m for m in milestones}
    rows = ["| Version | Date | What it brought |", "| --- | --- | --- |"]
    shown = 0
    for v, d in versions:
        m = by_title.get(v)
        if m is not None and merged(m):
            continue
        what = note(changelog, v) or (theme(m.get("description")) if m else intro(changelog, v))
        if not what:
            what = "See the [release notes](release-notes.md)."
        rows.append(f"| [{v}](https://github.com/{REPO}/releases/tag/v{v}) | {day(d)} | {what} |")
        shown += 1
        if shown == RELEASES_SHOWN:
            break
    return "\n".join(rows)


def upcoming(versions, milestones):
    done = {v for v, _ in versions}
    out = [m for m in milestones
           if m["state"] == "open" and re.fullmatch(r"\d+\.\d+\.\d+", m["title"])
           and m["title"] not in done and not merged(m)]
    return sorted(out, key=lambda m: version_key(m["title"]))


def render_roadmap(versions, milestones):
    rows = ["| Release | What it brings | Progress |", "| --- | --- | --- |"]
    for m in upcoming(versions, milestones):
        total = m["open_issues"] + m["closed_issues"]
        rows.append(f"| [{m['title']}]({m['html_url']}) | {theme(m.get('description'))} |"
                    f" {bar(m['closed_issues'], total)} |")
    return "\n".join(rows)


def replace_block(text, name, body):
    pattern = re.compile(rf"(<!-- status:{name} -->\n).*?(<!-- /status:{name} -->)", re.S)
    if not pattern.search(text):
        raise SystemExit(f"docs/status.md has no <!-- status:{name} --> block")
    return pattern.sub(lambda m: m.group(1) + body + "\n" + m.group(2), text)


def update(text, changelog, milestones):
    versions = released(changelog)
    text = MARKER.sub(f"<!-- status-release: {versions[0][0]} -->", text)
    text = replace_block(text, "now", render_now(versions, milestones))
    text = replace_block(text, "releases", render_releases(versions, milestones, changelog))
    return replace_block(text, "roadmap", render_roadmap(versions, milestones))


def problem(text, version):
    """None when the page was regenerated for `version`, else the message."""
    m = MARKER.search(text)
    if m is None:
        return "docs/status.md has no `<!-- status-release: X.Y.Z -->` marker"
    hint = "run `python3 tools/status.py --update` and commit docs/status.md"
    if m.group(1) != version:
        return f"docs/status.md was generated for {m.group(1)}, release is {version}: {hint}"
    now = re.search(r"<!-- status:now -->(.*?)<!-- /status:now -->", text, re.S)
    if now is None or f"**Latest release:** [{version}]" not in now.group(1):
        return f"docs/status.md does not name {version} as the latest release: {hint}"
    return None


def workspace_version():
    m = re.search(r'^version = "(\d+\.\d+\.\d+)"', (ROOT / "Cargo.toml").read_text(), re.M)
    return m.group(1)


def fetch_milestones():
    out = subprocess.run(["gh", "api", f"repos/{REPO}/milestones?state=all&per_page=100"],
                         check=True, capture_output=True, text=True).stdout
    return json.loads(out)


def main(argv):
    if argv[1:] == ["--update"]:
        text = update(PAGE.read_text(), (ROOT / "CHANGELOG.md").read_text(), fetch_milestones())
        PAGE.write_text(text)
        print("docs/status.md updated")
        return 0
    version = argv[1].lstrip("v") if len(argv) > 1 else workspace_version()
    msg = problem(PAGE.read_text(), version)
    if msg:
        print(msg, file=sys.stderr)
        return 1
    print(f"docs/status.md is current for {version}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
