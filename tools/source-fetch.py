#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Fetches the sources that the SOURCES.txt files of the images name, for the source archive
published next to the images. Any source that cannot be fetched fails the run.

  python3 tools/source-fetch.py deb LISTS OUT   # Debian packages, from snapshot.debian.org
  python3 tools/source-fetch.py rpm LISTS OUT   # UBI packages, the source RPMs
LISTS is a directory of SOURCES.txt files of one kind (any names). OUT gets the files and a
MANIFEST with their SHA-256.
"""
import hashlib, json, pathlib, re, shutil, sys, time, urllib.error, urllib.parse, urllib.request

SNAPSHOT = "https://snapshot.debian.org"
LINE = {"deb": re.compile(r"\(source (\S+) (\S+)\)  https://snapshot\.debian\.org/\S+$"),
        "rpm": re.compile(r"\(source (\S+\.src\.rpm)\)  (https://cdn-ubi\.redhat\.com/\S+)$")}


def wanted(kind, lists):
    """The distinct sources of all lists: the same package of several images or architectures once."""
    found = {}
    for f in sorted(pathlib.Path(lists).iterdir()):
        for line in f.read_text(encoding="utf-8").splitlines():
            m = LINE[kind].search(line)
            if m:
                found.setdefault(m[1] if kind == "rpm" else (m[1], m[2]), m[2])
    if not found:
        raise SystemExit(f"source-fetch: no {kind} source in {lists}")
    return found


def get(url, tries=6):
    for attempt in range(1, tries + 1):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "source-fetch"}),
                                        timeout=600) as r:
                return r.read()
        except urllib.error.HTTPError as e:
            if e.code == 404 or attempt == tries:
                raise SystemExit(f"source-fetch: {url}: {e}")
        except OSError as e:
            if attempt == tries:
                raise SystemExit(f"source-fetch: {url}: {e}")
        time.sleep(min(60, 5 * 2 ** (attempt - 1)))


def deb(source, version, out):
    url = (f"{SNAPSHOT}/mr/package/{urllib.parse.quote(source, safe='+~')}/"
           f"{urllib.parse.quote(version, safe=':+~')}/srcfiles?fileinfo=1")
    info = json.loads(get(url))["fileinfo"]
    directory = out / f"{source}_{version.replace(':', '%3a')}"
    directory.mkdir(parents=True)
    for sha1, entries in sorted(info.items()):
        data = get(f"{SNAPSHOT}/file/{sha1}")
        if hashlib.sha1(data).hexdigest() != sha1:
            raise SystemExit(f"source-fetch: {source} {version}: {sha1} came back different")
        (directory / pathlib.Path(entries[0]["name"]).name).write_bytes(data)
    if not list(directory.glob("*.dsc")):
        raise SystemExit(f"source-fetch: {source} {version}: no .dsc among the files")


def rpm(name, url, out):
    (out / pathlib.Path(name).name).write_bytes(get(url))


def main():
    kind, lists, out = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
    found = wanted(kind, lists)
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    start = time.time()
    for key, value in sorted(found.items()):
        deb(*key, out) if kind == "deb" else rpm(key, value, out)
        print(f"fetched {key if kind == 'rpm' else ' '.join(key)}", flush=True)
    files = sorted(p for p in out.rglob("*") if p.is_file())
    (out / "MANIFEST").write_text("".join(
        f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(out)}\n" for p in files), encoding="utf-8")
    size = sum(p.stat().st_size for p in files)
    print(f"source-fetch: {len(found)} sources, {len(files)} files, {size / 1e6:.0f} MB, {time.time() - start:.0f} s")


if __name__ == "__main__":
    main()
