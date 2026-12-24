#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Smoke test of olivia-db.com: every link and asset on the page answers, links into the docs land
on an existing page (and anchor), and the install command names a published image.

    site.py                          # the live site
    site.py --version 0.6.11          # also: every image tag on the page is 0.6.11
    site.py --base file:public/      # a local tree of the site before a deploy (links resolved on the live hosts)
    site.py --base file:public/ --docs-local http://127.0.0.1:8000 --local-images --version 0.6.11
                                     # before a release (smoke.sh --local): links into the docs resolve on the
                                     # local docs build; an image tag is checked for the version, not on a registry

Our own hosts (olivia-db.com, docs.olivia-db.com, github.com/OliviaDB, the image registries) must
answer 2xx. Third-party pages that refuse automated clients (401/403/429) are reported as warnings,
any other failure of theirs as an error. Exit status 1 when anything failed.
"""
import argparse
import html.parser
import json
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

UA = "oliviadb-site-smoke/1 (+https://olivia-db.com)"
OURS = ("olivia-db.com", "docs.olivia-db.com", "github.com/OliviaDB", "oliviadb-site.web.app")
SKIP_REL = {"preconnect", "dns-prefetch"}


class Links(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.refs, self.ids, self.codes, self._code = [], set(), [], None

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if "id" in a:
            self.ids.add(a["id"])
        if tag == "a" and a.get("name"):
            self.ids.add(a["name"])
        rel = set((a.get("rel") or "").split())
        for k in ("href", "src"):
            v = a.get(k)
            if v and not (rel & SKIP_REL):
                self.refs.append(v)
        if tag == "code":
            self._code = []

    def handle_data(self, d):
        if self._code is not None:
            self._code.append(d)

    def handle_endtag(self, tag):
        if tag == "code" and self._code is not None:
            self.codes.append("".join(self._code))
            self._code = None


def fetch(url, method="GET"):
    req = urllib.request.Request(url, method=method, headers={"User-Agent": UA, "Accept": "*/*"})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.geturl(), r.read() if method == "GET" else b""
    except urllib.error.HTTPError as e:
        return e.code, url, b""
    except Exception as e:  # DNS, TLS, timeout
        return 0, url, str(e).encode()


def ours(url):
    u = urllib.parse.urlsplit(url)
    hostpath = u.netloc + u.path
    return any(hostpath == o or hostpath.startswith(o + "/") or u.netloc == o for o in OURS)


def image_exists(ref):
    """docker.io / ghcr.io manifest of repo:tag, anonymously."""
    m = re.fullmatch(r"(?:(ghcr\.io|docker\.io)/)?([a-z0-9._/-]+):([A-Za-z0-9._-]+)", ref)
    if not m:
        return False, f"cannot parse image {ref}"
    reg, repo, tag = m.group(1) or "docker.io", m.group(2), m.group(3)
    if reg == "docker.io":
        if "/" not in repo:
            repo = "library/" + repo
        tok_url = f"https://auth.docker.io/token?service=registry.docker.io&scope=repository:{repo}:pull"
        api = "https://registry-1.docker.io"
    else:
        tok_url = f"https://ghcr.io/token?scope=repository:{repo}:pull"
        api = "https://ghcr.io"
    st, _, body = fetch(tok_url)
    if st != 200:
        return False, f"token {st}"
    tok = json.loads(body).get("token") or json.loads(body).get("access_token")
    req = urllib.request.Request(f"{api}/v2/{repo}/manifests/{tag}", method="HEAD", headers={
        "Authorization": f"Bearer {tok}", "User-Agent": UA,
        "Accept": "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json"})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status == 200, f"{reg}/{repo}:{tag} {r.status}"
    except urllib.error.HTTPError as e:
        return False, f"{reg}/{repo}:{tag} {e.code}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", default="https://olivia-db.com/")
    ap.add_argument("--version", help="the release every image tag on the page must name")
    ap.add_argument("--docs-local", metavar="URL", help="resolve https://docs.olivia-db.com/<latest|version>/... on this local docs server")
    ap.add_argument("--local-images", action="store_true", help="do not ask the registries whether an image tag exists (it does not before the release)")
    args = ap.parse_args()

    errors, warnings, ok = [], [], 0
    if args.base.startswith("file:"):
        path = args.base[5:]
        page = open(path.rstrip("/") + "/index.html", encoding="utf-8").read()
        base = "https://olivia-db.com/"
    else:
        st, _, body = fetch(args.base)
        if st != 200:
            print(f"FAIL {args.base}: {st}")
            return 1
        page, base = body.decode("utf-8", "replace"), args.base

    p = Links()
    p.feed(page)
    seen, pages = set(), {}
    for ref in p.refs:
        if ref.startswith(("mailto:", "tel:", "data:", "javascript:")) or ref.startswith("#"):
            if ref.startswith("#") and len(ref) > 1 and ref[1:] not in p.ids:
                errors.append(f"in-page anchor {ref} has no target")
            continue
        url = urllib.parse.urljoin(base, ref)
        if args.docs_local:
            url = re.sub(r"^https://docs\.olivia-db\.com/(?:latest|[0-9][0-9.]*)/", args.docs_local.rstrip("/") + "/", url)
        if url in seen:
            continue
        seen.add(url)
        target, frag = urllib.parse.urldefrag(url)
        st, final, body = fetch(target)
        if 200 <= st < 300:
            if frag:
                if target not in pages:
                    q = Links()
                    q.feed(body.decode("utf-8", "replace"))
                    pages[target] = q.ids
                if frag not in pages[target]:
                    errors.append(f"{url}: anchor #{frag} not on the page")
                    continue
            ok += 1
        elif ours(target) or st not in (401, 403, 405, 429):
            errors.append(f"{url}: {st or body.decode()[:120]}")
        else:
            warnings.append(f"{url}: {st} (third-party site refuses automated clients)")

    images = sorted(set(m for c in p.codes for m in re.findall(r"\b((?:ghcr\.io/|docker\.io/)?oliviadb/oliviadb:[A-Za-z0-9._-]+)", c)))
    if not images:
        errors.append("no install command naming the oliviadb image on the page")
    for img in images:
        good, why = (True, "") if args.local_images else image_exists(img)
        (ok := ok + 1) if good else errors.append(f"image {img}: {why}")
        if args.version and not img.endswith(":" + args.version):
            errors.append(f"image {img}: the page should name release {args.version}")

    for w in warnings:
        print(f"warn {w}")
    for e in errors:
        print(f"FAIL {e}")
    print(f"site smoke: {ok} ok, {len(warnings)} warnings, {len(errors)} failed")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
