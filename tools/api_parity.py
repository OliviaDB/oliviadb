#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""DL/I API parity: engine entry points, the C ABI, and the language bindings.

Three layers are read from source, nothing is kept in a list here:

  engine   every `pub fn` of an `impl System` block in open/crates/oliviadb-dli/src
  C ABI    every function of open/crates/oliviadb-dli-ffi/include/oliviadb_dli.h (checked
           against the `#[no_mangle]` functions of the crate's sources: a function in one
           and not the other fails)
  Python   the `oliviadb_*` symbols the package `oliviadb-dli` of the Python repository
           names (src/oliviadb_dli/__init__.py)
  Java     the `Jni.<name>(` calls of the public classes of `oliviadb-dli` (outside jni/),
           mapped through the core's JNI library (open/crates/oliviadb-dli-jni) to the
           C ABI functions that native method calls
  Node     the addon functions the package `@olivia-db/dli` of the JavaScript repository calls
           (oliviadb-dli/src, not the addon's declaration addon.ts), mapped through the core's
           addon (open/crates/oliviadb-dli-node) to the C ABI functions they call

The client repositories are looked up in OLIVIADB_REPOS (default: parent directory of this
checkout, matching `oliviadb-<lang>` or `*-<lang>`), read at `--ref` or OLIVIADB_REPOS_REF
(default origin/main). When OLIVIADB_PARITY_OFFLINE=1 or the client repositories are absent,
the language columns are skipped with a message while the engine-vs-C-ABI and allowlist checks
still run (set OLIVIADB_REQUIRE_CLIENTS=1 to fail instead of skipping when repositories are
absent).

The check fails when
  * an engine entry point has no C ABI function (same name with the `oliviadb_` prefix, or a
    `map` line) and no `engine NAME ! reason` line in tools/api-parity-allow.txt;
  * a C ABI function is not wrapped by a binding and has no `python|java|node NAME ! reason` line;
  * an allowlist line is stale: it names something that does not exist, or excuses something
    that is covered (the allowlist can only shrink as the bindings grow);
  * docs/dli-api-by-language.md differs from what this tool generates (`--write` rewrites it).

usage: tools/api_parity.py [--check] [--write] [--repos DIR] [--ref REF]
"""
import argparse
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = "open/crates/oliviadb-dli/src"
FFI = "open/crates/oliviadb-dli-ffi"
JNI = "open/crates/oliviadb-dli-jni/src/lib.rs"
ALLOW = "tools/api-parity-allow.txt"
DOC = "docs/dli-api-by-language.md"
PY_FILE = "oliviadb-dli/src/oliviadb_dli/__init__.py"
JAVA_ROOT = "dli/oliviadb-dli/src/main/java/com/oliviadb/dli"
NODE_ADDON = "open/crates/oliviadb-dli-node/src/lib.rs"
NODE_ROOT = "oliviadb-dli/src"


def read(p):
    with open(os.path.join(ROOT, p), encoding="utf-8") as f:
        return f.read()


def engine_entries():
    """pub fns of `impl System {` blocks: a block ends at the first line that is `}`."""
    out = set()
    d = os.path.join(ROOT, ENGINE)
    for fn in sorted(os.listdir(d)):
        if not fn.endswith(".rs"):
            continue
        on = False
        for line in read(f"{ENGINE}/{fn}").splitlines():
            if line.startswith("impl System {"):
                on = True
            elif on and line.startswith("}"):
                on = False
            elif on:
                m = re.match(r"    pub (?:unsafe )?fn (\w+)", line)
                if m:
                    out.add(m.group(1))
    return out


def abi_functions():
    hdr = set(re.findall(r"\b(oliviadb_\w+)\s*\(", read(f"{FFI}/include/oliviadb_dli.h")))
    src = set()
    d = os.path.join(ROOT, FFI, "src")
    for fn in os.listdir(d):
        if fn.endswith(".rs"):
            text = read(f"{FFI}/src/{fn}")
            for m in re.finditer(r"#\[(?:unsafe\()?no_mangle\)?\][^{;]*?fn (\w+)", text, re.S):
                src.add(m.group(1))
            for m in re.finditer(r"dli_entry!\(\w+,\s*(\w+),", text):
                src.add(m.group(1))
    return hdr, {s for s in src if s.startswith("oliviadb_")}


def find_repo(repos_dir, suffix):
    """Locate the client git repository for `suffix` under `repos_dir`."""
    if not os.path.isdir(repos_dir):
        return None
    direct = os.path.join(repos_dir, f"oliviadb-{suffix}")
    if os.path.exists(os.path.join(direct, ".git")):
        return direct
    for name in sorted(os.listdir(repos_dir)):
        if name.endswith(f"-{suffix}"):
            cand = os.path.join(repos_dir, name)
            if os.path.exists(os.path.join(cand, ".git")):
                return cand
    return None


def git_show(repo_dir, ref, path):
    r = subprocess.run(["git", "-C", repo_dir, "show", f"{ref}:{path}"], capture_output=True, text=True)
    if r.returncode:
        raise SystemExit(f"api_parity: cannot read {os.path.basename(repo_dir)}:{path} at {ref}: {r.stderr.strip()}")
    return r.stdout


def git_ls(repo_dir, ref, path):
    r = subprocess.run(["git", "-C", repo_dir, "ls-tree", "-r", "--name-only", ref, path], capture_output=True, text=True)
    if r.returncode:
        raise SystemExit(f"api_parity: cannot list {os.path.basename(repo_dir)}:{path} at {ref}: {r.stderr.strip()}")
    return r.stdout.split()


def python_wraps(repo_dir, ref, abi):
    text = git_show(repo_dir, ref, PY_FILE)
    return {s for s in set(re.findall(r"\boliviadb_\w+", text)) if s in abi}


def java_wraps(repo_dir, ref, abi):
    """C ABI functions behind the Jni methods the public classes of oliviadb-dli call."""
    called = set()
    for p in git_ls(repo_dir, ref, JAVA_ROOT):
        if p.endswith(".java") and "/jni/" not in p:
            called |= set(re.findall(r"\bJni\.(\w+)\(", git_show(repo_dir, ref, p)))
    native = set(re.findall(r"static native \w+(?:\[\])* (\w+)\(", git_show(repo_dir, ref, f"{JAVA_ROOT}/jni/Native.java")))
    jni = read(JNI)
    # every fn of the JNI source with its body; a native method's calls are followed through
    # the helpers it uses (the group calls share one)
    marks = list(re.finditer(r"^(?:pub )?(?:unsafe )?(?:extern \"system\" )?fn (\w+)", jni, re.M))
    bodies = {m.group(1): jni[m.end(): marks[i + 1].start() if i + 1 < len(marks) else len(jni)] for i, m in enumerate(marks)}

    def reach(fn, seen):
        if fn in seen or fn not in bodies:
            return set()
        seen.add(fn)
        out = {s for s in re.findall(r"\boliviadb_\w+", bodies[fn]) if s in abi}
        for callee in re.findall(r"\b(\w+)\s*\(", bodies[fn]):
            if "oliviadb_" + callee in abi:  # the Rust function behind the export, called by name
                out.add("oliviadb_" + callee)
            out |= reach(callee, seen)
        return out

    wraps = set()
    unmatched = []
    for name in sorted(called & native):
        fn = f"Java_com_oliviadb_dli_jni_Native_{name}"
        if fn not in bodies:
            unmatched.append(name)
            continue
        wraps |= reach(fn, set())
    return wraps, unmatched, sorted(called - native)


def node_wraps(repo_dir, ref, abi):
    """C ABI functions behind the addon functions @olivia-db/dli calls."""
    addon = read(NODE_ADDON)
    exports = dict(re.findall(r'c"(\w+)" => (\w+)', addon))
    called = set()
    for p in git_ls(repo_dir, ref, NODE_ROOT):
        if p.endswith(".ts") and not p.endswith("/addon.ts"):
            text = git_show(repo_dir, ref, p)
            called |= {n for n in exports if re.search(rf'"{n}"|\)\.{n}\(|\baddon\.{n}\(', text)}
    marks = list(re.finditer(r"^ *(?:unsafe )?fn (\w+)", addon, re.M))
    bodies = {m.group(1): addon[m.end(): marks[i + 1].start() if i + 1 < len(marks) else len(addon)] for i, m in enumerate(marks)}

    def reach(fn, seen):
        if fn in seen or fn not in bodies:
            return set()
        seen.add(fn)
        out = {s for s in re.findall(r"\boliviadb_\w+", bodies[fn]) if s in abi}
        for callee in re.findall(r"\b(\w+)\s*\(", bodies[fn]):
            out |= reach(callee, seen)
        return out

    return set().union(*(reach(exports[n], set()) for n in called))


def load_allow():
    """-> {(kind, name): ('!', reason) | ('->', abi_name)}"""
    out, errs = {}, []
    for n, line in enumerate(read(ALLOW).splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        m = re.match(r"(engine|python|java|node)\s+(\w+)\s+(!|->)\s+(.+)$", line)
        if not m or (m.group(3) == "!" and len(m.group(4)) < 8):
            errs.append(f"{ALLOW}:{n}: not 'KIND NAME ! reason' or 'engine NAME -> oliviadb_fn': {line}")
            continue
        key = (m.group(1), m.group(2))
        if key in out:
            errs.append(f"{ALLOW}:{n}: {key} listed twice")
        if m.group(3) == "->" and key[0] != "engine":
            errs.append(f"{ALLOW}:{n}: '->' is for engine lines")
        out[key] = (m.group(3), m.group(4).strip())
    return out, errs


def short(s):
    return s[len("oliviadb_"):] if s.startswith("oliviadb_") else s


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true", help="the default: check and compare the generated page")
    ap.add_argument("--write", action="store_true", help="rewrite " + DOC)
    ap.add_argument("--repos", default=os.environ.get("OLIVIADB_REPOS", os.path.dirname(ROOT)))
    ap.add_argument("--ref", default=os.environ.get("OLIVIADB_REPOS_REF", "origin/main"))
    a = ap.parse_args()
    offline = os.environ.get("OLIVIADB_PARITY_OFFLINE") == "1"
    errs = []
    engine = engine_entries()
    hdr, src = abi_functions()
    for s in sorted(hdr - src):
        errs.append(f"C ABI: {s} is in oliviadb_dli.h but no #[no_mangle] function of that name exists")
    for s in sorted(src - hdr):
        errs.append(f"C ABI: {s} is exported by the crate but not declared in oliviadb_dli.h")
    abi = hdr | src
    allow, aerr = load_allow()
    errs += aerr

    # engine -> C ABI
    emap, eint = {}, {}
    used = set()
    for e in sorted(engine):
        key = ("engine", e)
        if key in allow:
            used.add(key)
            kind, val = allow[key]
            if kind == "->":
                if val not in abi:
                    errs.append(f"{ALLOW}: engine {e} -> {val}: no such C ABI function")
                emap[e] = val
            else:
                eint[e] = val
            continue
        if "oliviadb_" + e in abi:
            emap[e] = "oliviadb_" + e
        else:
            errs.append(f"engine: System::{e} has no C ABI function oliviadb_{e}; map it, or list it in {ALLOW} with a reason")
    for key in sorted(allow):
        if key[0] == "engine" and key[1] not in engine:
            errs.append(f"{ALLOW}: engine {key[1]} is not a public System function (stale line)")
        if key[0] == "engine" and key in allow and allow[key][0] == "!" and ("oliviadb_" + key[1]) in abi:
            errs.append(f"{ALLOW}: engine {key[1]} is excused but oliviadb_{key[1]} exists (stale line)")

    # languages
    py = jv = nd = None
    notes = []
    skip_langs = offline
    if offline:
        notes.append("language columns not checked (OLIVIADB_PARITY_OFFLINE=1)")
    else:
        found = {lang: find_repo(a.repos, lang) for lang in ("python", "java", "js")}
        missing = [f"oliviadb-{lang}" for lang, path in found.items() if path is None]
        if missing:
            msg = f"client repositories not found in {a.repos} ({', '.join(missing)}; set OLIVIADB_REPOS); language columns not checked"
            if a.write or os.environ.get("OLIVIADB_REQUIRE_CLIENTS") == "1":
                raise SystemExit(f"api_parity: {msg}")
            notes.append(msg)
            skip_langs = True
        else:
            py = python_wraps(found["python"], a.ref, abi)
            jv, unmatched, nojni = java_wraps(found["java"], a.ref, abi)
            for n in unmatched:
                errs.append(f"Java: Jni.{n} is called but the JNI library has no Native_{n} function")
            nd = node_wraps(found["js"], a.ref, abi)
            for lang, wraps in (("python", py), ("java", jv), ("node", nd)):
                for s in sorted(abi):
                    key = (lang, s)
                    if s in wraps:
                        if key in allow:
                            errs.append(f"{ALLOW}: {lang} {s} is wrapped now; remove the line (stale line)")
                        continue
                    if key in allow:
                        used.add(key)
                    else:
                        errs.append(f"{lang}: {s} is not wrapped; wrap it, or list '{lang} {s} ! reason' in {ALLOW}")
            for key in sorted(allow):
                if key[0] in ("python", "java", "node") and key[1] not in abi:
                    errs.append(f"{ALLOW}: {key[0]} {key[1]} is not a C ABI function (stale line)")

    # generated page
    page = render(abi, emap, eint, allow, py, jv, nd, a.ref)
    path = os.path.join(ROOT, DOC)
    if a.write:
        with open(path, "w", encoding="utf-8") as f:
            f.write(page)
    elif not skip_langs:
        cur = open(path, encoding="utf-8").read() if os.path.exists(path) else ""
        if cur != page:
            errs.append(f"{DOC} is out of date; run tools/api_parity.py --write")
    for n in notes:
        print("api_parity:", n)
    if errs:
        print("api_parity: FAILED")
        for e in errs:
            print("  " + e)
        return 1
    print(f"api_parity: ok ({len(engine)} engine entry points, {len(abi)} C ABI functions" + ("" if skip_langs else f", python {len(py)}, java {len(jv)}, node {len(nd)} wrapped") + ")")
    return 0


def render(abi, emap, eint, allow, py, jv, nd, ref):
    by_abi = {}
    for e, s in emap.items():
        by_abi.setdefault(s, []).append(e)
    o = []
    o.append("<!-- SPDX-License-Identifier: Apache-2.0 -->")
    o.append("<!-- Generated by tools/api_parity.py --write; the core's check fails when it is out of date. Do not edit. -->")
    o.append("# DL/I API by language\n")
    o.append("What each layer of the DL/I library offers. The Rust column is the engine's `System` type (crate "
             "`oliviadb-dli`); every other column is read from the source of that layer, so a function that a "
             "language does not wrap shows as a gap here and fails the core's check until it is wrapped or "
             "listed with a reason in `tools/api-parity-allow.txt`. The client repositories are read at "
             f"`{ref}`.\n")
    o.append("Legend: yes = wrapped; no = not wrapped, with the reason in the note below the table.\n")
    o.append("## C ABI functions\n")
    o.append("| C ABI function | Engine (`System`) | Python `oliviadb-dli` | Java `oliviadb-dli` | Node `@olivia-db/dli` |")
    o.append("|---|---|---|---|---|")
    notes = []
    for s in sorted(abi):
        eng = ", ".join(f"`{e}`" for e in sorted(by_abi.get(s, []))) or "-"
        cells = []
        for lang, wraps in (("python", py), ("java", jv), ("node", nd)):
            if wraps is None:
                cells.append("?")
            elif s in wraps:
                cells.append("yes")
            else:
                cells.append("no")
                notes.append(f"- `{s}`, {lang}: {allow.get((lang, s), ("", "NO REASON"))[1]}")
        o.append(f"| `{s}` | {eng} | {cells[0]} | {cells[1]} | {cells[2]} |")
    if notes:
        o.append("\nNot wrapped:\n")
        o += notes
    o.append("\n## Engine entry points with no C ABI function\n")
    o.append("| `System` function | Reason |")
    o.append("|---|---|")
    for e in sorted(eint):
        o.append(f"| `{e}` | {eint[e]} |")
    o.append("")
    return "\n".join(o)


if __name__ == "__main__":
    sys.exit(main())
