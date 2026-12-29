#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Checks that a built documentation site is found by search engines and AI crawlers (issue #433).

    MIKE_DOCS_VERSION=0.0.0 mkdocs build -d site     # as `mike deploy` builds a version
    python3 tools/check_docs_site.py site
    MIKE_DOCS_VERSION=dev mkdocs build -d site-dev
    python3 tools/check_docs_site.py --dev site-dev

Checks, on the built directory: every canonical link and every sitemap entry names
https://docs.olivia-db.com/latest/ and never the version number; the sitemap lists pages; and the
files under docs-root/ (robots.txt, llms.txt, which the docs workflow puts at the root of
gh-pages and never removes) are well formed: robots.txt names the sitemap, llms.txt links only to
/latest/ pages that exist in the built site. No page of a release build asks robots not to index
it (/latest/ is that build); every page of the development build (--dev) does (issue #882).
Every page has a title and a description of its own, so that two search results can be told
apart.
Exit status 1 on any failure.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
LATEST = "https://docs.olivia-db.com/latest/"


NOINDEX = re.compile(r'<meta\s[^>]*name="robots"[^>]*noindex|<meta\s[^>]*noindex[^>]*name="robots"', re.I)


def check(site, dev=False):
    errors = []
    site = pathlib.Path(site)
    sm = site / "sitemap.xml"
    if not sm.is_file():
        return ["sitemap.xml: missing from the built site"]
    locs = re.findall(r"<loc>([^<]+)</loc>", sm.read_text(encoding="utf-8"))
    if len(locs) < 20:
        errors.append(f"sitemap.xml: only {len(locs)} entries")
    errors += [f"sitemap.xml: {u} does not start with {LATEST}" for u in locs if not u.startswith(LATEST)]
    pages = sorted(site.rglob("index.html"))
    seen = 0
    said = {"title": {}, "description": {}}
    for p in pages:
        html = p.read_text(encoding="utf-8")
        m = re.search(r'<link rel="canonical" href="([^"]*)"', html)
        if not m:
            continue  # redirect pages and the like carry none
        seen += 1
        if 'http-equiv="refresh"' not in html:
            for what, pattern in (("title", r"<title>(.*?)</title>"), ("description", r'<meta name="description" content="([^"]*)"')):
                found = re.search(pattern, html, re.S)
                said[what].setdefault(found.group(1) if found else "", []).append(str(p.relative_to(site)))
        # A hand-written redirect stub of docs/ does not go through the theme.
        if bool(NOINDEX.search(html)) != (dev and 'http-equiv="refresh"' not in html):
            why = "the development build must carry noindex" if dev else "a release build must not carry noindex"
            errors.append(f"{p.relative_to(site)}: {why}")
        if not m.group(1).startswith(LATEST):
            errors.append(f"{p.relative_to(site)}: canonical {m.group(1)} does not start with {LATEST}")
    for what, values in said.items():
        for value, where in values.items():
            if not value:
                errors.append(f"no {what}: {', '.join(where)}")
            elif len(where) > 1:
                errors.append(f"one {what} for {len(where)} pages ({value[:60]!r}): {', '.join(where[:5])}")
    if seen < 20:
        errors.append(f"only {seen} pages carry a canonical link")
    robots = (ROOT / "docs-root" / "robots.txt").read_text(encoding="utf-8")
    if f"Sitemap: {LATEST}sitemap.xml" not in robots:
        errors.append("docs-root/robots.txt: no Sitemap line for /latest/sitemap.xml")
    if not re.search(r"^User-agent: \*\nAllow: /$", robots, re.M):
        errors.append("docs-root/robots.txt: no allow-all rule")
    llms = (ROOT / "docs-root" / "llms.txt").read_text(encoding="utf-8")
    if not llms.startswith("# "):
        errors.append("docs-root/llms.txt: must start with a # title")
    for url in re.findall(r"\]\((https://docs\.olivia-db\.com/[^)]*)\)", llms):
        if not url.startswith(LATEST):
            errors.append(f"docs-root/llms.txt: {url} is not under /latest/")
            continue
        rel = url[len(LATEST):]
        if rel != "sitemap.xml" and not (site / rel / "index.html").is_file():
            errors.append(f"docs-root/llms.txt: {url} is not a page of the built site")
    return errors


if __name__ == "__main__":
    import argparse

    ap = argparse.ArgumentParser(description="Check a built MkDocs documentation site for canonical links, sitemap, robots.txt and llms.txt.")
    ap.add_argument("--dev", action="store_true", help="expect noindex on every page (development build)")
    ap.add_argument("site", help="path to the built site directory")
    a = ap.parse_args()
    errs = check(a.site, dev=a.dev)
    for e in errs:
        print("FAIL", e)
    print("docs site check:", "failed" if errs else "ok")
    sys.exit(1 if errs else 0)
