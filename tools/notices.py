#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The licence texts and copyright notices of what OliviaDB's artifacts link in.

Reads `cargo tree` for the packages of an artifact (normal dependencies, without procedural
macros, so only what ends up in the file) and takes every licence, notice and copyright file
from each crate's own sources, C libraries vendored in a crate included. A component with no
text fails the run.

  python3 tools/notices.py          # write THIRD_PARTY_LICENSES.txt (all core artifacts)
  python3 tools/notices.py --check  # fail if it is stale
  python3 tools/notices.py --package oliviadb-dli-jni [--package ...] [--features F] --out FILE
"""
import argparse, json, pathlib, re, subprocess, sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import licenses  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent
# The packages whose programs and libraries are in the release archives and images.
PACKAGES = """oliviadb-server oliviadb-ops oliviadb-sql oliviadb-mcp oliviadb-lsp oliviadb-dlipp
    oliviadb-dli-lib oliviadb-dli-jni oliviadb-embedded-ffi oliviadb-embedded-jni
    oliviadb-embedded-node oliviadb-dli-node""".split()
FEATURES = "oliviadb-server/models,oliviadb-mcp/models"
# The targets of release.yml.
TARGETS = """x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-unknown-linux-musl
    aarch64-unknown-linux-musl aarch64-apple-darwin x86_64-apple-darwin""".split()
NOTICE_FILE = re.compile(r"^(un)?(licen[cs]e|copying|notice|copyright|patents)([-_. ].*)?$", re.I)
CODE = {".rs", ".py", ".sh", ".h", ".c", ".go", ".js"}
# Files left out: texts of a licence alternative that OliviaDB does not take.
SKIP = {("zstd-sys", "zstd/COPYING")}  # zstd is BSD-3-Clause OR GPL-2.0; taken under BSD
# Crates published without a licence file, reviewed one by one. They get the SPDX standard text
# of a licence their manifest names, with the manifest's authors, and are marked as such. A crate
# that is not here and has no file fails the run.
NO_FILE = """candle-nn candle-transformers jni opentelemetry opentelemetry-http opentelemetry-otlp
    opentelemetry-proto opentelemetry_sdk pulp-wasm-simd-flag tonic-prost""".split()


def standard_text(name, manifest_licence, authors):
    who = ", ".join(authors or [])
    spdx = "Apache-2.0" if "Apache-2.0" in manifest_licence else "MIT"
    text = (ROOT / f"LICENSES/{spdx}.txt").read_text(encoding="utf-8")
    if spdx == "MIT":
        assert "Copyright (c) The OliviaDB Authors" in text
        text = text.replace("Copyright (c) The OliviaDB Authors",
                            f"Copyright (c) {who or f'the authors of {name}'}")
    head = (f"The crate ships no licence file. This is the standard SPDX text of {spdx}.\n"
            f"Licence in its manifest: {manifest_licence}. Authors in its manifest: {who or 'none given'}.\n\n")
    return f"{spdx} (standard text)", head + text

def tree(packages, features, targets):
    names = set()
    for target in targets:
        cmd = ["cargo", "tree", "--locked", "--prefix", "none", "-e", "normal,no-proc-macro",
               "--target", target, "-f", "{p}"]
        for p in packages:
            cmd += ["-p", p]
        if features:
            cmd += ["--features", features]
        for line in subprocess.check_output(cmd, cwd=ROOT, text=True).splitlines():
            m = re.match(r"(\S+) v(\S+)", line.strip())
            if m:
                names.add((m[1], m[2]))
    return names


def notice_files(name, directory):
    out = []
    for f in sorted(directory.rglob("*")):
        rel = f.relative_to(directory).as_posix()
        if f.is_file() and NOTICE_FILE.match(f.name) and f.suffix not in CODE and (name, rel) not in SKIP:
            out.append((rel, f.read_text(encoding="utf-8", errors="replace")))
    return out


def collect(packages, features, targets):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked"], cwd=ROOT))
    by = {(p["name"], p["version"]): p for p in meta["packages"]}
    components, bad = [], []
    for name, version in sorted(tree(packages, features, targets)):
        p = by[(name, version)]
        if p["source"] is None:
            continue
        lic = p.get("license") or "NONE"
        if lic == "NONE" or not licenses.satisfiable(lic):
            bad.append(f"crate {name} {version}: licence {lic}")
        directory = pathlib.Path(p["manifest_path"]).parent
        files = notice_files(name, directory)
        if not any("/" not in rel for rel, _ in files):
            if name in NO_FILE:
                files.append(standard_text(name, lic, p.get("authors")))
            else:
                bad.append(f"crate {name} {version}: no licence text")
        components.append((f"{name} {version}", lic, f"https://crates.io/crates/{name}/{version}", files))
    if any("-musl" in t for t in targets):
        components.append(("musl 1.2.5 (C library, static builds)", "MIT", "https://musl.libc.org",
                           [("COPYRIGHT", (ROOT / "tools/licence-texts/musl.txt").read_text(encoding="utf-8"))]))
    return components, bad


def render(components):
    texts, numbers = [], {}
    lines = ["Third-party software in OliviaDB: licences and copyright notices.",
             "Generated by tools/notices.py; do not edit.", "",
             "The Rust standard library is linked into every program and library; its notices are in",
             "COPYRIGHT-rust-std.html next to this file.", "",
             "The sources of the GPL and LGPL packages in the container images are published with each",
             "release as ghcr.io/oliviadb/oliviadb-sources:VERSION-debian and VERSION-ubi; SOURCES.txt",
             "in an image lists them.", "",
             f"Components ({len(components)}), each with the numbers of its texts below:", ""]
    for title, lic, source, files in components:
        refs = []
        for rel, text in files:
            key = "\n".join(l.rstrip() for l in text.strip().splitlines())
            if key not in numbers:
                numbers[key] = len(texts) + 1
                texts.append(key)
            refs.append(f"[{numbers[key]}] {rel}")
        lines += [f"{title} -- {lic} -- {source}", "    " + "; ".join(refs)]
    for i, text in enumerate(texts, 1):
        lines += ["", "=" * 78, f"[{i}]", "=" * 78, "", text]
    return "\n".join(lines) + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--package", action="append")
    ap.add_argument("--features")
    ap.add_argument("--target", action="append")
    ap.add_argument("--out")
    ap.add_argument("--check", action="store_true")
    a = ap.parse_args()
    components, bad = collect(a.package or PACKAGES, a.features if a.package else FEATURES,
                              a.target or TARGETS)
    text = render(components)
    out = pathlib.Path(a.out) if a.out else ROOT / "THIRD_PARTY_LICENSES.txt"
    if a.check:
        if not out.exists() or out.read_text(encoding="utf-8") != text:
            bad.append(f"{out.name} is stale: run python3 tools/notices.py")
    elif not bad:
        out.write_text(text, encoding="utf-8", newline="\n")
    if bad:
        print("licence texts FAILED:\n  " + "\n  ".join(bad))
        sys.exit(1)
    print(f"licence texts ok: {len(components)} components, {len(text) // 1024} KiB")


if __name__ == "__main__":
    main()
