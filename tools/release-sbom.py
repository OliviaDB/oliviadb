#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The release SBOM: an SPDX 2.3 JSON document of what the release archives ship.

It is built from the dependency graph of the packages each archive's binaries are built from
(`cargo tree -p ... --target T -e normal,build`: the same package selection and feature
unification as `cargo build -p ...`, with no dev-dependencies and nothing of the fuzz
workspace, which has its own lock file), the registry checksums of `Cargo.lock`, and the
SHA-256 and SHA-1 of every file inside each archive. It does not scan the source tree
(OliviaDB/oliviadb#281).

  python3 tools/release-sbom.py --dist dist --tag v0.7.1 --output dist/oliviadb-v0.7.1.spdx.json
      # one entry per oliviadb-<tag>-<target>.tar.gz in dist
  python3 tools/release-sbom.py --check
      # no archives: the graph of this host's target, and the invariants of the document
      # (every registry crate has its checksum, every declared licence is an SPDX expression, no
      # dev-only crate, no fuzz crate)

Needs `cargo` and the repository's Cargo.lock.
"""
import argparse, datetime, hashlib, json, pathlib, re, subprocess, sys, tarfile, tomllib, uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
# The packages each archive is built from (.github/workflows/release.yml, Build).
BASE = ["oliviadb-ops", "oliviadb-server", "oliviadb-sql", "oliviadb-lsp", "oliviadb-mcp", "oliviadb-dlipp"]
DLI = ["oliviadb-dlirun", "oliviadb-dli-lib", "oliviadb-dli-region", "oliviadb-dli-jni", "oliviadb-embedded-ffi", "oliviadb-embedded-jni", "oliviadb-embedded-node"]
# The packages, features and targets the Linux container images are built from (docker/*.Dockerfile).
IMAGE = ["oliviadb-server", "oliviadb-ops", "oliviadb-sql", "oliviadb-mcp"]
IMAGE_FEATURES = "oliviadb-server/models,oliviadb-mcp/models"
IMAGE_TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"]
# The package each shipped file is built from.
FILE_PKG = {
    "oliviadb": "oliviadb-ops", "oliviadb-server": "oliviadb-server", "oliviadb-sql-server": "oliviadb-sql",
    "oliviadb-lsp": "oliviadb-lsp", "oliviadb-mcp": "oliviadb-mcp",
    "oliviadb-dlipp": "oliviadb-dlipp", "oliviadb-cobc": "oliviadb-dlipp", "oliviadb-dlirun": "oliviadb-dlirun",
    "liboliviadb_dli": "oliviadb-dli-lib", "liboliviadb_dli_region": "oliviadb-dli-region", "liboliviadb_dli_jni": "oliviadb-dli-jni",
    "liboliviadb_embedded_ffi": "oliviadb-embedded-ffi", "liboliviadb_embedded_jni": "oliviadb-embedded-jni",
    "liboliviadb_embedded_node": "oliviadb-embedded-node",
}
NODE = re.compile(r"^(\d+)(\S+) v(\S+)(?: \((?!\*|proc-macro)([^)]*)\))?.*?\|(.*)$")


def creator():
    """SPDX 2.3, 6.8 Creator: a tool is named "Tool: identifier-version"; ours has the workspace's."""
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    return f"Tool: oliviadb-release-sbom-{version}"


def lock_index():
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    return {(p["name"], p["version"]): p for p in lock["package"]}


def parse_line(line):
    """(depth, name, version, licence text) of a `cargo tree --prefix depth --format {p}|{l}`
    line, or None. A package listed before is marked " (*)" at the end of its line, after the
    licence: the mark is not part of it (OliviaDB/oliviadb#1093)."""
    m = NODE.match(line.removesuffix(" (*)"))
    if not m:
        return None
    depth, name, ver, _, lic = m.groups()
    return int(depth), name, ver, lic.strip()


# The SPDX licence and exception identifiers a dependency may declare. A crate with another one
# stops the release until it is looked up on https://spdx.org/licenses/ and added here.
LICENSES = {
    "0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "BUSL-1.1", "CC0-1.0", "CDLA-Permissive-2.0",
    "ISC", "MIT", "MIT-0", "MPL-2.0", "OpenSSL", "Unicode-3.0", "Unicode-DFS-2016", "Unlicense", "Zlib",
}
EXCEPTIONS = {"LLVM-exception"}
TOKEN = re.compile(r"\s*(\(|\)|[A-Za-z0-9.+-]+)")


def is_spdx(text):
    """Whether `text` is an SPDX licence expression (SPDX 2.3, annex D) over the identifiers above."""
    tokens, at = [], 0
    while at < len(text):
        m = TOKEN.match(text, at)
        if not m:
            return False
        tokens.append(m.group(1))
        at = m.end()

    def expr(i):
        i = factor(i)
        while i is not None and i < len(tokens) and tokens[i] in ("AND", "OR"):
            i = factor(i + 1)
        return i

    def factor(i):
        if i >= len(tokens):
            return None
        if tokens[i] == "(":
            i = expr(i + 1)
            return i + 1 if i is not None and i < len(tokens) and tokens[i] == ")" else None
        if tokens[i].removesuffix("+") not in LICENSES:
            return None
        if i + 1 < len(tokens) and tokens[i + 1] == "WITH":
            return i + 3 if i + 2 < len(tokens) and tokens[i + 2] in EXCEPTIONS else None
        return i + 1

    return expr(0) == len(tokens)


def tree(roots, target, features=None):
    """(nodes, edges) of the graph under `roots` for `target`: nodes `(name, version)` with
    their licence text, edges `(parent, child)`."""
    cmd = ["cargo", "tree", "--color", "never", "--locked", "--target", target, "-e", "normal,build", "--prefix", "depth", "--format", "{p}|{l}"]
    for r in roots:
        cmd += ["-p", r]
    if features:
        cmd += ["--features", features]
    out = subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, text=True).stdout
    nodes, edges, stack = {}, set(), []
    for line in out.splitlines():
        if not line.strip():
            continue
        parsed = parse_line(line)
        if not parsed:
            sys.exit(f"release-sbom: cannot read the cargo tree line: {line!r}")
        depth, name, ver, lic = parsed
        key = (name, ver)
        nodes[key] = lic
        del stack[depth:]
        if stack:
            edges.add((stack[-1], key))
        stack.append(key)
    return nodes, edges


def host_target():
    out = subprocess.run(["rustc", "-vV"], check=True, capture_output=True, text=True).stdout
    return re.search(r"^host: (\S+)", out, re.M).group(1)


def digests(data):
    return [{"algorithm": "SHA256", "checksumValue": hashlib.sha256(data).hexdigest()}, {"algorithm": "SHA1", "checksumValue": hashlib.sha1(data).hexdigest()}]


def source_of(p):
    src = p.get("source", "")
    if src.startswith("registry+"):
        return f"https://crates.io/api/v1/crates/{p['name']}/{p['version']}/download"
    if src.startswith("git+"):
        return src[4:]
    return "NOASSERTION"


def build_image(targets=IMAGE_TARGETS):
    """The SPDX document of the Rust crates compiled into the container images
    (`docker/*.Dockerfile`, built with `--features oliviadb-server/models,oliviadb-mcp/models`)."""
    runs = [(f"image {t}", t, IMAGE, None, IMAGE_FEATURES) for t in targets]
    return _build_runs(runs, None, doc_name="oliviadb container image")


def build(archives, check_target=None):
    """The SPDX document. `archives`: {archive name: {file name: bytes}}; with none,
    `check_target` is the one target whose graph is described."""
    runs = []  # (label, target, roots, archive or None, features or None)
    if archives:
        for name in sorted(archives):
            m = re.fullmatch(r"oliviadb-(v?[0-9][^-]*(?:-[A-Za-z0-9.]+)*?)-((?:x86_64|aarch64)-[a-z0-9_-]+)\.tar\.gz", name)
            if not m:
                sys.exit(f"release-sbom: cannot read the target from the archive name {name}")
            files = archives[name]
            has_dli = any(f.startswith("liboliviadb_dli") for f in files)
            runs.append((name, m.group(2), BASE + (DLI if has_dli else []), name, None))
    else:
        runs.append((f"host {check_target}", check_target, BASE + DLI, None, None))
    return _build_runs(runs, archives, doc_name="oliviadb release")


def _build_runs(runs, archives, doc_name):
    lock = lock_index()
    ids, packages, rels, shipped = {}, [], [], 0

    def pkg_id(key):
        if key not in ids:
            ids[key] = f"SPDXRef-Package-{len(ids) + 1}"
        return ids[key]

    seen_nodes, seen_edges, used_in = {}, set(), {}
    for label, target, roots, _, features in runs:
        nodes, edges = tree(roots, target, features=features)
        for k, lic in nodes.items():
            seen_nodes[k] = lic
            used_in.setdefault(k, set()).add(target)
        seen_edges |= edges
    for key in sorted(seen_nodes):
        name, ver = key
        lp = lock.get(key)
        if lp is None:
            sys.exit(f"release-sbom: {name} {ver} is in the dependency graph but not in Cargo.lock")
        p = {
            "name": name, "SPDXID": pkg_id(key), "versionInfo": ver, "downloadLocation": source_of(lp), "filesAnalyzed": False,
            "licenseConcluded": "NOASSERTION", "licenseDeclared": seen_nodes[key].replace("/", " OR ") or "NOASSERTION",
            "copyrightText": "NOASSERTION",
            "comment": "in the binaries built for: " + ", ".join(sorted(used_in[key])),
        }
        if "checksum" in lp:
            p["checksums"] = [{"algorithm": "SHA256", "checksumValue": lp["checksum"]}]
            p["externalRefs"] = [{"referenceCategory": "PACKAGE-MANAGER", "referenceType": "purl", "referenceLocator": f"pkg:cargo/{name}@{ver}"}]
        packages.append(p)
    for a, b in sorted(seen_edges):
        rels.append({"spdxElementId": ids[a], "relationshipType": "DEPENDS_ON", "relatedSpdxElement": ids[b]})
    describes = []
    byname = {k[0]: k for k in seen_nodes if k[0].startswith("oliviadb-")}
    n = 0
    for label, target, roots, arch, _ in runs:
        if arch is None:
            for r in roots:
                if r in byname and ids[byname[r]] not in describes:
                    describes.append(ids[byname[r]])
            continue
        n += 1
        aid = f"SPDXRef-Archive-{n}"
        blob = archives[arch]["__bytes__"]
        packages.append({
            "name": arch, "SPDXID": aid, "versionInfo": "", "downloadLocation": "NOASSERTION", "filesAnalyzed": False, "licenseConcluded": "NOASSERTION",
            "licenseDeclared": "Apache-2.0", "copyrightText": "NOASSERTION", "checksums": digests(blob), "comment": f"release archive for {target}",
        })
        describes.append(aid)
        for fname, data in sorted(archives[arch].items()):
            if fname == "__bytes__":
                continue
            stem = fname.split(".")[0] if fname.startswith("lib") else fname
            src = FILE_PKG.get(stem)
            if src is None:
                continue  # licences, header, README: not built from a crate
            # A package of its own, not a file: SPDX 2.3 lets a package contain files only when
            # its files are analyzed (filesAnalyzed; 7.8), and pyspdxtools refuses the document.
            shipped += 1
            fid = f"SPDXRef-Shipped-{n}-{shipped}"
            packages.append({
                "name": fname, "SPDXID": fid, "packageFileName": f"{arch}/{fname}", "downloadLocation": "NOASSERTION", "filesAnalyzed": False,
                "licenseConcluded": "NOASSERTION", "licenseDeclared": "Apache-2.0", "copyrightText": "NOASSERTION", "checksums": digests(data),
                "comment": f"a file of the release archive, built from {src}",
            })
            rels.append({"spdxElementId": aid, "relationshipType": "CONTAINS", "relatedSpdxElement": fid})
            rels.append({"spdxElementId": fid, "relationshipType": "GENERATED_FROM", "relatedSpdxElement": ids[byname[src]]})
    doc = {
        "spdxVersion": "SPDX-2.3", "dataLicense": "CC0-1.0", "SPDXID": "SPDXRef-DOCUMENT", "name": doc_name,
        "documentNamespace": f"https://olivia-db.com/spdx/oliviadb-{uuid.uuid4()}",
        "creationInfo": {"created": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), "creators": [creator()]},
        "documentDescribes": describes, "packages": packages, "relationships": rels,
    }
    return doc


def read_archives(dist):
    out = {}
    for f in sorted(pathlib.Path(dist).glob("oliviadb-*.tar.gz")):
        members = {"__bytes__": f.read_bytes()}
        with tarfile.open(f) as t:
            for m in t.getmembers():
                if m.isfile():
                    members[pathlib.PurePosixPath(m.name).name] = t.extractfile(m).read()
        out[f.name] = members
    if not out:
        sys.exit(f"release-sbom: no oliviadb-*.tar.gz in {dist}")
    return out


def check(doc):
    """Invariants of a document of this repository's shipped packages."""
    names = {p["name"] for p in doc["packages"]}
    bad = []
    if not doc["packages"] or "oliviadb-server" not in names:
        bad.append("the document has no oliviadb-server package")
    for p in doc["packages"]:
        if p["downloadLocation"].startswith("https://crates.io/") and not p.get("checksums"):
            bad.append(f"{p['name']} {p['versionInfo']} has no checksum")
        if p["licenseDeclared"] != "NOASSERTION" and not is_spdx(p["licenseDeclared"]):
            bad.append(f"{p['name']} {p['versionInfo']}: licenseDeclared {p['licenseDeclared']!r} is not an SPDX expression")
    # A crate only the tests use, and the crates of the fuzz workspace, are not shipped.
    for dev in ("oliviadb-testkit", "oliviadb-fuzzing", "libfuzzer-sys", "arbitrary"):
        if dev in names:
            bad.append(f"{dev} is not part of the binaries")
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dist")
    ap.add_argument("--tag")
    ap.add_argument("--output")
    ap.add_argument("--image", action="store_true")
    ap.add_argument("--check", action="store_true")
    a = ap.parse_args()
    if a.check:
        doc = build(None, host_target())
        img = build_image()
        bad = check(doc) + check(img)
        if bad:
            sys.exit("release-sbom: " + "; ".join(bad))
        print(f"release-sbom: {len(doc['packages'])} archive packages, {len(img['packages'])} image packages, every registry crate with its checksum")
        return
    if a.image:
        if not a.output:
            ap.error("--image needs --output")
        doc = build_image()
    else:
        if not (a.dist and a.output):
            ap.error("--dist and --output (or --image --output, or --check)")
        doc = build(read_archives(a.dist))
    bad = check(doc)
    if bad:
        sys.exit("release-sbom: " + "; ".join(bad))
    pathlib.Path(a.output).write_text(json.dumps(doc, indent=1) + "\n")
    print(f"release-sbom: {a.output}: {len(doc['packages'])} packages")


if __name__ == "__main__":
    main()
