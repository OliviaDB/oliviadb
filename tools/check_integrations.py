#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""docs/integrations.md names every package: tools/integrations.txt lists the package directories of
the client repositories, one `repository:directory package` per line (`-` for a directory that is no
product). Each listed package is on the page. When the repositories are found (OLIVIADB_REPOS, default
the parent of this one; OLIVIADB_REPOS_REF for a ref), every directory with a manifest is in the list,
so a new adapter cannot be forgotten. Every tile's title and "Guide" link lead to the same page, a tile
has at most one more link and names no version a package came with, and the embedded packages are under
"Embedded database". No network, except with --links: every external link of the page answers 200
(a package page is asked through its registry's interface, which says whether the package exists;
the pages themselves answer scripts 200 or 403 for any name). A site that answers 403 or 429 to the
check is printed as not verified."""

from __future__ import annotations

import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPOS = ("python", "js", "java", "rust")
MANIFESTS = ("pyproject.toml", "package.json", "pom.xml", "Cargo.toml")
SKIP = ("examples/", "samples/", "node_modules/", "fuzz/")


def find_repo(base: str, suffix: str) -> str | None:
    if not os.path.isdir(base):
        return None
    direct = os.path.join(base, f"oliviadb-{suffix}")
    if os.path.isdir(direct) and os.path.exists(os.path.join(direct, ".git")):
        return direct
    for name in sorted(os.listdir(base)):
        if name.endswith(f"-{suffix}"):
            cand = os.path.join(base, name)
            if os.path.isdir(cand) and os.path.exists(os.path.join(cand, ".git")):
                return cand
    return None


def listed() -> dict[str, str]:
    out = {}
    with open(os.path.join(ROOT, "tools", "integrations.txt"), encoding="utf-8") as f:
        for line in f:
            if line.strip() and not line.startswith("#"):
                key, name = line.split()
                out[key] = name
    return out


def missing_from_page(names: dict[str, str], page: str) -> list[str]:
    return [n for n in names.values() if n != "-" and not re.search(rf"(?<![\w@-]){re.escape(n)}(?![\w-])", page)]


# a registry's page -> the address that answers 404 for a package it does not have
PAGE_APIS = (
    (r"https://pypi\.org/project/(.+?)/", r"https://pypi.org/pypi/\1/json"),
    (r"https://www\.npmjs\.com/package/(.+)", r"https://registry.npmjs.org/\1"),
    (r"https://central\.sonatype\.com/artifact/com\.olivia-db/(.+)", r"https://repo1.maven.org/maven2/com/olivia-db/\1/maven-metadata.xml"),
    (r"https://crates\.io/crates/(.+)", r"https://crates.io/api/v1/crates/\1"),
    (r"https://hub\.docker\.com/r/(.+)", r"https://hub.docker.com/v2/repositories/\1/"),
)


def tile_errors(page: str) -> list[str]:
    errors = []
    for tile in re.findall(r'(?ms)^<div class="olv-tile[^"]*" markdown>\n(.*?)\n^</div>$', page):
        title = re.search(r"(?m)^\[(.*?)\]\(([^)]*)\)\{ \.olv-tile__link \}$", tile)
        if not title:
            errors.append(f"a tile without a title link: {tile[:60]!r}")
            continue
        name, target = title.groups()
        links = re.search(r"(?m)^(.*)\n\{ \.olv-tile__links \}$", tile)
        found = re.findall(r"\[([^\]]+)\]\(([^)]*)\)", links.group(1)) if links else []
        if not found or found[0] != ("Guide", target):
            errors.append(f"{name}: the first link at the foot is Guide, to the page of the title")
        if len(found) > 2:
            errors.append(f"{name}: more than two links")
        if re.search(r"\b(since|from) \d+\.\d+", tile, re.I):
            errors.append(f"{name}: a tile names no version a package came with")
    return errors


def embedded_errors(names: dict[str, str], page: str) -> list[str]:
    section = re.search(r"(?ms)^## [^\n]*\{ #embedded-database \}$(.*?)(?=^## )", page)
    if not section:
        return ["no group Embedded database"]
    embedded = [n for k, n in names.items() if k.endswith("oliviadb-embedded")]
    return [f"{n} is not under Embedded database" for n in missing_from_page(dict(enumerate(embedded)), section.group(1))]


def status(url: str) -> int | str:
    for pattern, api in PAGE_APIS:
        if re.fullmatch(pattern, url):
            url = re.sub(pattern, api, url)
    request = urllib.request.Request(url, headers={"User-Agent": "docs-link-check", "Accept": "text/html,application/json"})
    result: int | str = "not asked"
    for attempt in range(3):
        try:
            with urllib.request.urlopen(request, timeout=30) as answer:
                return answer.status
        except urllib.error.HTTPError as e:
            result = e.code
        except OSError as e:
            result = str(e)
        time.sleep(2 * attempt + 1)
    return result


def dead_links(page: str) -> list[str]:
    urls = sorted(set(re.findall(r"\]\((https?://[^)\s]+)\)", page)))
    answers = {u: status(u) for u in urls}
    print(f"check_integrations: {len(urls)} external links asked")
    # A site that refuses or limits scripts says nothing about the page: named, not failed.
    for u, a in answers.items():
        if a in (403, 429):
            print(f"check_integrations: not verified, {u} answers {a}")
    return [f"{u} answers {a}" for u, a in answers.items() if a not in (200, 403, 429)]


def directories(repo: str, ref: str) -> list[str]:
    files = subprocess.run(["git", "-C", repo, "ls-tree", "-r", "--name-only", ref], capture_output=True, text=True, check=True).stdout.split()
    return sorted(
        {os.path.dirname(f) for f in files if "/" in f and os.path.basename(f) in MANIFESTS and not any(s in f for s in SKIP)}
    )


def main() -> int:
    names = listed()
    with open(os.path.join(ROOT, "docs", "integrations.md"), encoding="utf-8") as f:
        page = f.read()
    errors = [f"docs/integrations.md does not name {n} (tools/integrations.txt)" for n in missing_from_page(names, page)]
    errors += tile_errors(page) + embedded_errors(names, page)
    if "--links" in sys.argv[1:]:
        errors += dead_links(page)
    base = os.environ.get("OLIVIADB_REPOS", os.path.dirname(ROOT))
    ref = os.environ.get("OLIVIADB_REPOS_REF", "HEAD")
    unread = []
    for lang in REPOS:
        repo = find_repo(base, lang)
        if repo is None:
            unread.append(lang)
            continue
        errors += [f"tools/integrations.txt lacks {lang}:{d}" for d in directories(repo, ref) if f"{lang}:{d}" not in names]
    for e in errors:
        print(e)
    if unread:
        print(f"check_integrations: repositories not found, their directories not checked: {', '.join(unread)}")
    if not errors:
        print("check_integrations: ok")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
