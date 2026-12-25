#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Every published package of a release resolves at that version on its registry.

usage: packages.py VERSION [--repos DIR] [--ref REF] [--wait MINUTES] [--interval SECONDS]
                           [--list]

The lists come from the client repositories' manifests and release workflows (read with
`git show REF:path`, REF default origin/main of each repository under DIR, default
$OLIVIADB_REPOS or the parent directory of this checkout, matching `oliviadb-<lang>` or
`*-<lang>`), not from a list kept here:
  Maven   every module the Java release workflow deploys (mvn -f X/pom.xml ... deploy, with -pl
          the modules it names), as groupId:artifactId of its pom, its .pom and (for jar and
          maven-plugin packaging) its .jar on repo1.maven.org
  npm     every non-private workspace of the JS repository's package.json
  PyPI    every project the Python release workflow publishes (matrix entries with publish: true)
  crates  every `cargo publish -p X` of the Rust release workflow
A package that is not there yet is retried every --interval seconds (default 60) for up to
--wait minutes (default $OLIVIADB_SMOKE_WAIT_MIN or 60: Central syncs late). The exit status is 1
with the exact missing coordinates, one per line, when any is still missing at the end.
"""
import argparse, json, os, re, subprocess, sys, time, urllib.error, urllib.request
import xml.etree.ElementTree as ET

# Coordinates that are expected missing at one release, never for another: "kind:coordinate".
# Each entry names why. Keep it short and delete an entry when its release is behind us.
KNOWN_MISSING = {
    "0.5.1": {
        # OliviaDB/oliviadb#237: oliviadb-otel was added to the Java release workflow after
        # 0.5.1 was tagged, so Central has no 0.5.1 of it.
        "maven:com.olivia-db:oliviadb-otel:0.5.1": "OliviaDB/oliviadb#237",
    },
}

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def find_repo(base, suffix):
    direct = os.path.join(base, f"oliviadb-{suffix}")
    if os.path.exists(os.path.join(direct, ".git")):
        return direct
    if os.path.isdir(base):
        for name in sorted(os.listdir(base)):
            if name.endswith(f"-{suffix}"):
                cand = os.path.join(base, name)
                if os.path.exists(os.path.join(cand, ".git")):
                    return cand
    sys.exit(f"packages: client repository oliviadb-{suffix} not found in {base} (set OLIVIADB_REPOS or --repos)")


def show(repo, ref, path):
    r = subprocess.run(["git", "-C", repo, "show", f"{ref}:{path}"], capture_output=True, text=True)
    if r.returncode:
        sys.exit(f"packages: cannot read {path} at {ref} of {repo}: {r.stderr.strip()}")
    return r.stdout


def pom_info(text):
    root = ET.fromstring(text)
    ns = root.tag[: root.tag.index("}") + 1] if root.tag.startswith("{") else ""

    def child(el, name):
        e = el.find(ns + name)
        return e.text.strip() if e is not None and e.text else None

    parent = root.find(ns + "parent")
    group = child(root, "groupId") or (child(parent, "groupId") if parent is not None else None)
    return group, child(root, "artifactId"), child(root, "packaging") or "jar"


def maven(repo, ref):
    wf = show(repo, ref, ".github/workflows/release.yml")
    poms = []
    # Join continuation lines, then read each mvn command that ends in deploy.
    flat = re.sub(r"\\\n\s*", " ", wf)
    for line in flat.splitlines():
        if not re.match(r"\s*mvn\b", line) or not re.search(r"\bdeploy\b", line):
            continue
        # The workflow's manual single-module job deploys `-f "$MODULE/pom.xml"`: the module is a
        # run-time input, not a fixed artifact of the release; skip it.
        if re.search(r"-f\s+\"?\$", line):
            continue
        f = re.search(r"-f\s+(\S+)/pom\.xml", line)
        if not f:
            sys.exit(f"packages: a deploy command without -f DIR/pom.xml: {line.strip()}")
        pl = re.search(r"-pl\s+(\S+)", line)
        if pl:
            poms += [f"{f.group(1)}/{m}/pom.xml" for m in pl.group(1).split(",")]
        else:
            poms.append(f"{f.group(1)}/pom.xml")
    if not poms:
        sys.exit("packages: no `mvn ... deploy` command in the Java release workflow")
    out = []
    for p in poms:
        group, art, pack = pom_info(show(repo, ref, p))
        if not group or not art:
            sys.exit(f"packages: no groupId/artifactId in {p}")
        out.append((group, art, pack))
    return out


def npm(repo, ref):
    pkg = json.loads(show(repo, ref, "package.json"))
    names = []
    for w in pkg.get("workspaces", []):
        j = json.loads(show(repo, ref, f"{w}/package.json"))
        if not j.get("private"):
            names.append(j["name"])
    if not names:
        sys.exit("packages: no public workspace in the JS repository's package.json")
    return names


def pypi(repo, ref):
    wf = show(repo, ref, ".github/workflows/release.yml")
    names = re.findall(r"\{project:\s*([\w.-]+),[^}]*publish:\s*true\s*\}", wf)
    if not names:
        sys.exit("packages: no `publish: true` project in the Python release workflow")
    return names


def crates(repo, ref):
    wf = show(repo, ref, ".github/workflows/release.yml")
    names = re.findall(r"cargo publish\b[^\n]*?-p\s+(\S+)", wf)
    if not names:
        sys.exit("packages: no `cargo publish -p` in the Rust release workflow")
    return names


def present(url):
    """True, False (404), or None (could not tell: retried like a missing one)."""
    req = urllib.request.Request(url, headers={"User-Agent": "release-smoke"})
    try:
        with urllib.request.urlopen(req, timeout=30):
            return True
    except urllib.error.HTTPError as e:
        return False if e.code in (404, 410) else None
    except (urllib.error.URLError, TimeoutError, OSError):
        return None


def coordinates(version, base, ref):
    """[(coordinate, [urls])] for every published package."""
    c = []
    for g, a, pack in maven(find_repo(base, "java"), ref):
        d = f"https://repo1.maven.org/maven2/{g.replace('.', '/')}/{a}/{version}/{a}-{version}"
        urls = [d + ".pom"] + ([d + ".jar"] if pack in ("jar", "maven-plugin") else [])
        c.append((f"maven:{g}:{a}:{version}", urls))
    for n in npm(find_repo(base, "js"), ref):
        c.append((f"npm:{n}@{version}", [f"https://registry.npmjs.org/{n.replace('/', '%2F')}/{version}"]))
    for n in pypi(find_repo(base, "python"), ref):
        c.append((f"pypi:{n}=={version}", [f"https://pypi.org/pypi/{n}/{version}/json"]))
    for n in crates(find_repo(base, "rust"), ref):
        c.append((f"crates:{n}@{version}", [f"https://crates.io/api/v1/crates/{n}/{version}"]))
    return c


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("version")
    ap.add_argument("--repos", default=os.environ.get("OLIVIADB_REPOS", os.path.dirname(ROOT)))
    ap.add_argument("--ref", default=os.environ.get("OLIVIADB_REPOS_REF", "origin/main"))
    ap.add_argument("--wait", type=float, default=float(os.environ.get("OLIVIADB_SMOKE_WAIT_MIN", "60")))
    ap.add_argument("--interval", type=float, default=float(os.environ.get("OLIVIADB_SMOKE_WAIT_INTERVAL", "60")))
    ap.add_argument("--list", action="store_true", help="print the coordinates and stop")
    a = ap.parse_args()
    coords = coordinates(a.version, a.repos, a.ref)
    if a.list:
        for c, _ in coords:
            print(c)
        return 0
    known = KNOWN_MISSING.get(a.version, {})
    pending = []
    for c, urls in coords:
        if c in known:
            print(f"skip {c}: expected missing at {a.version} ({known[c]})")
        else:
            pending.append((c, urls))
    deadline = time.time() + a.wait * 60
    while True:
        missing = []
        for c, urls in pending:
            bad = [u for u in urls if present(u) is not True]
            if bad:
                missing.append((c, bad))
        if not missing or time.time() >= deadline:
            break
        print(f"waiting: {len(missing)} of {len(pending)} not on the registries yet, retry in {a.interval:.0f}s", flush=True)
        pending = [(c, [u for u in urls]) for c, urls in pending if c in {m[0] for m in missing}]
        time.sleep(a.interval)
    for c, urls in coords:
        if c not in known and c not in {m[0] for m in missing}:
            print(f"ok   {c}")
    for c, bad in missing:
        print(f"FAIL missing {c}  ({' '.join(bad)})")
    return 1 if missing else 0


sys.exit(main())
