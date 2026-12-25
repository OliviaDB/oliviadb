#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Network API parity: server specification (OpenAPI and native protocol) against the four
typed SDKs' v2 handles.

Two sources are read directly from disk and git, nothing is kept in a hardcoded list here:

  spec      every HTTP operation in spec/oliviadb-api.openapi.json and every request route in
            spec/native-protocol.md (section 4); every native route must match at least one
            OpenAPI operation.
  SDKs      the public methods of each typed SDK's v2 handle, read via `git show <ref>:<path>`
            (never from working trees):
              Rust        oliviadb/src/v2/db.rs (impl Db)
              Java        oliviadb-client/src/main/java/com/oliviadb/client/dsl/V2Db.java (V2Db)
              TypeScript  oliviadb-client/src/v2.ts (Db2)
              Python      oliviadb-client/src/oliviadb/v2.py (Db)

The client repositories are looked up in OLIVIADB_REPOS (default: parent directory of this
checkout, matching `oliviadb-<lang>` or `*-<lang>`). When OLIVIADB_PARITY_OFFLINE=1 or the
client repositories are absent (public CI), the SDK columns are skipped with a message while
the specification and allowlist checks still run (set OLIVIADB_REQUIRE_CLIENTS=1 to fail
instead of skipping when repositories are absent).

The check fails when
  * a native protocol route in spec/native-protocol.md matches no OpenAPI operation;
  * an in-scope network API operation is missing from an SDK's v2 handle without a
    `LANG OPERATION ! reason` line in tools/network-api-parity-allow.txt;
  * a mapped method (`LANG OPERATION -> method`) is removed from an SDK's v2 handle;
  * a public method on an SDK's v2 handle is not mapped to any network API operation;
  * an allowlist line is stale: it names an operation not in the OpenAPI spec, excuses an
    operation that now exists on the handle, or conflicts with an `all` exemption;
  * docs/network-api-by-language.md differs from what this tool generates (`--write` rewrites).

usage: tools/network_api_parity.py [--check] [--write] [--repos DIR] [--ref REF]
"""
import argparse
import ast
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OPENAPI = "spec/oliviadb-api.openapi.json"
NATIVE_SPEC = "spec/native-protocol.md"
ALLOW = "tools/network-api-parity-allow.txt"
DOC = "docs/network-api-by-language.md"
HTTP_METHODS = ("get", "post", "put", "patch", "delete", "head", "options")

LANGS = ("rust", "java", "ts", "python")
LABELS = {
    "rust": "Rust `v2::db::Db`",
    "java": "Java `V2Db`",
    "ts": "TypeScript `Db2`",
    "python": "Python `v2.Db`",
}
REPO_SUFFIX = {"rust": "rust", "java": "java", "ts": "js", "python": "python"}
HANDLE_PATHS = {
    "rust": "oliviadb/src/v2/db.rs",
    "java": "oliviadb-client/src/main/java/com/oliviadb/client/dsl/V2Db.java",
    "ts": "oliviadb-client/src/v2.ts",
    "python": "oliviadb-client/src/oliviadb/v2.py",
}


def read(p):
    with open(os.path.join(ROOT, p), encoding="utf-8") as f:
        return f.read()


def read_doc():
    path = os.path.join(ROOT, DOC)
    return open(path, encoding="utf-8").read() if os.path.exists(path) else ""


def spec_operations():
    """-> ({op_id: (METHOD, path)}, errs) from spec/oliviadb-api.openapi.json."""
    doc = json.loads(read(OPENAPI))
    ops, errs = {}, []
    for path, methods in sorted(doc.get("paths", {}).items()):
        if not isinstance(methods, dict):
            continue
        for method, item in sorted(methods.items()):
            if method.lower() not in HTTP_METHODS or not isinstance(item, dict):
                continue
            op_id = item.get("operationId")
            if not op_id:
                errs.append(f"{OPENAPI}: {method.upper()} {path} has no operationId")
                continue
            if op_id in ops:
                errs.append(f"{OPENAPI}: duplicate operationId {op_id}")
                continue
            ops[op_id] = (method.upper(), path)
    return ops, errs


def _expand_native_paths(desc):
    """Extract candidate HTTP path patterns mentioned in a native-protocol.md Section 4 cell."""
    out = []
    # Match /v1/... including optional brace alternations like {claim|heartbeat|release} or {export,load}
    for raw in re.findall(r"/v1/[A-Za-z0-9_:{}/|,.-]+", desc):
        raw = raw.rstrip(".,;:")
        m = re.search(r"\{([^{}]+[|,][^{}]+)\}", raw)
        if m:
            alts = re.split(r"[|,]", m.group(1))
            for alt in alts:
                out.append(raw[: m.start()] + alt + raw[m.end() :])
        else:
            out.append(raw)
    return out


def native_routes(ops):
    """-> ({op_id: [route_label, ...]}, unmatched_routes) from spec/native-protocol.md section 4."""
    text = read(NATIVE_SPEC)
    parts = text.split("## 4. Requests:", 1)
    if len(parts) < 2:
        return {}, ["missing '## 4. Requests:' section in " + NATIVE_SPEC]
    sec4 = parts[1].split("\n### ", 1)[0]
    by_op = {}
    unmatched = []
    for line in sec4.splitlines():
        m = re.match(r"^\|\s*`(0x[0-9A-Fa-f]+)\s+([A-Z0-9_]+)`\s*\|\s*(.+?)\s*\|\s*[^|]+\|\s*$", line)
        if not m:
            continue
        label = f"{m.group(1)} {m.group(2)}"
        desc = m.group(3).strip()
        # Extract explicit HTTP method filters mentioned in the route description.
        explicit_methods = set(re.findall(r"\b(GET|POST|PUT|PATCH|DELETE)\b", desc))
        paths = _expand_native_paths(desc)
        matched = []
        for op_id, (method, path) in sorted(ops.items()):
            path_ok = any(
                path == p or (p == "/v1/proposals" and path.startswith("/v1/proposals"))
                for p in paths
            )
            if not path_ok:
                continue
            if explicit_methods and method not in explicit_methods:
                continue
            matched.append(op_id)
        if not matched:
            unmatched.append(label)
        for op_id in matched:
            by_op.setdefault(op_id, []).append(label)
    return by_op, unmatched


def _strip_comments_and_strings(src):
    """Strip /*...*/, //... comments and replace quoted string bodies while keeping newlines."""
    out = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            i += 2
            while i < n and src[i] != "\n":
                i += 1
        elif c == "/" and nxt == "*":
            i += 2
            while i + 1 < n and not (src[i] == "*" and src[i + 1] == "/"):
                if src[i] == "\n":
                    out.append("\n")
                i += 1
            i += 2
        elif c in ('"', "'"):
            q = c
            out.append(q)
            i += 1
            while i < n and src[i] != q:
                if src[i] == "\\" and i + 1 < n:
                    i += 2
                    continue
                if src[i] == "\n":
                    out.append("\n")
                i += 1
            if i < n:
                out.append(q)
                i += 1
        else:
            out.append(c)
            i += 1
    return "".join(out)


def rust_v2_methods(src):
    """Public methods of `impl Db {` in oliviadb/src/v2/db.rs, excluding `new`."""
    out = set()
    on = False
    for line in src.splitlines():
        if re.match(r"^impl\s+Db\s*\{", line):
            on = True
        elif on and line.startswith("}"):
            on = False
        elif on:
            m = re.match(r"^\s+pub\s+(?:async\s+)?(?:unsafe\s+)?fn\s+(\w+)", line)
            if m and m.group(1) != "new":
                out.add(m.group(1))
    return out


def java_v2_methods(src):
    """Public methods of `class V2Db` at class body depth 1, excluding constructors."""
    clean = _strip_comments_and_strings(src)
    m = re.search(r"\bclass\s+V2Db\b[^{]*\{", clean)
    if not m:
        raise ValueError("class V2Db not found")
    depth = 1
    out = set()
    for line in clean[m.end() :].splitlines():
        if depth == 1:
            mm = re.match(
                r"^\s*public\s+(?!class\b|interface\b|record\b|enum\b)"
                r"(?:static\s+)?(?:final\s+)?(?:<[^>]+>\s+)?[\w.<>?,\s\[\]]+?\s+(\w+)\s*\(",
                line,
            )
            if mm and mm.group(1) != "V2Db":
                out.add(mm.group(1))
        depth += line.count("{") - line.count("}")
        if depth <= 0:
            break
    return out


def ts_v2_methods(src):
    """Public methods of `export class Db2` at class body depth 1, excluding constructor."""
    clean = _strip_comments_and_strings(src)
    m = re.search(r"\bexport\s+class\s+Db2\b[^{]*\{", clean)
    if not m:
        raise ValueError("export class Db2 not found")
    depth = 1
    out = set()
    skip = {"constructor", "if", "for", "while", "switch", "catch"}
    for line in clean[m.end() :].splitlines():
        if depth == 1:
            s = line.strip()
            if not s.startswith(("private ", "protected ")):
                mm = re.match(r"^(?:public\s+)?(?:async\s+)?(\w+)\s*(?:<[^>]*>)?\s*\(", s)
                if mm and mm.group(1) not in skip:
                    out.add(mm.group(1))
        depth += line.count("{") - line.count("}")
        if depth <= 0:
            break
    return out


def python_v2_methods(src):
    """Public methods of `class Db` in oliviadb/v2.py (via AST)."""
    tree = ast.parse(src)
    for node in tree.body:
        if isinstance(node, ast.ClassDef) and node.name == "Db":
            return {
                item.name
                for item in node.body
                if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)) and not item.name.startswith("_")
            }
    raise ValueError("class Db not found")


EXTRACTORS = {
    "rust": rust_v2_methods,
    "java": java_v2_methods,
    "ts": ts_v2_methods,
    "python": python_v2_methods,
}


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
        raise SystemExit(
            f"network_api_parity: cannot read {os.path.basename(repo_dir)}:{path} at {ref}: {r.stderr.strip()}"
        )
    return r.stdout


def client_ref(repo_dir, ref):
    """The ref asked for, or the 0.7.0 trunk while it exists, then the released main."""
    if ref:
        return ref
    trunk = "origin/next-070"
    r = subprocess.run(["git", "-C", repo_dir, "rev-parse", "-q", "--verify", trunk], capture_output=True)
    return trunk if r.returncode == 0 else "origin/main"


def load_sdk_methods(repos_dir, ref):
    """-> ({lang: set(method_names)}, skip_reason_or_None)."""
    found = {}
    missing = []
    for lang in LANGS:
        repo_dir = find_repo(repos_dir, REPO_SUFFIX[lang])
        if repo_dir is None:
            missing.append(f"oliviadb-{REPO_SUFFIX[lang]}")
        else:
            found[lang] = repo_dir
    if missing:
        msg = f"client repositories not found in {repos_dir} ({', '.join(missing)}; set OLIVIADB_REPOS); SDK columns not checked"
        if os.environ.get("OLIVIADB_REQUIRE_CLIENTS") == "1":
            raise SystemExit(f"network_api_parity: {msg}")
        return None, msg
    out = {}
    for lang in LANGS:
        at = client_ref(found[lang], ref)
        src = git_show(found[lang], at, HANDLE_PATHS[lang])
        try:
            out[lang] = EXTRACTORS[lang](src)
        except ValueError as exc:
            raise SystemExit(f"network_api_parity: {lang} ({HANDLE_PATHS[lang]} at {at}): {exc}") from exc
    return out, None


def load_allow():
    """-> ({(scope, op_id): ('!', reason) | ('->', tuple(methods))}, errs)."""
    out, errs = {}, []
    for n, raw in enumerate(read(ALLOW).splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        m = re.match(r"^(all|rust|java|ts|python)\s+(\w+)\s+(!|->)\s+(.+)$", line)
        if not m:
            errs.append(f"{ALLOW}:{n}: expected 'SCOPE OPERATION ! reason' or 'LANG OPERATION -> method[, ...]': {line}")
            continue
        scope, op_id, kind, val = m.group(1), m.group(2), m.group(3), m.group(4).strip()
        if kind == "!" and len(val) < 8:
            errs.append(f"{ALLOW}:{n}: reason too short: {line}")
            continue
        if kind == "->" and scope == "all":
            errs.append(f"{ALLOW}:{n}: '->' is for per-language mappings, not 'all': {line}")
            continue
        key = (scope, op_id)
        if key in out:
            errs.append(f"{ALLOW}:{n}: {scope} {op_id} listed twice")
            continue
        if kind == "->":
            methods = tuple(p.strip() for p in val.split(",") if p.strip())
            if not methods or any(not re.match(r"^\w+$", x) for x in methods):
                errs.append(f"{ALLOW}:{n}: invalid method list: {line}")
                continue
            out[key] = ("->", methods)
        else:
            out[key] = ("!", val)
    return out, errs


def default_method(op_id, lang):
    base = op_id[len("aggregate_") :] if op_id.startswith("aggregate_") else op_id
    if lang in ("java", "ts"):
        parts = base.split("_")
        return parts[0] + "".join(p.capitalize() for p in parts[1:])
    return base


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true", help="the default: check and compare the generated page")
    ap.add_argument("--write", action="store_true", help="rewrite " + DOC)
    ap.add_argument("--repos", default=os.environ.get("OLIVIADB_REPOS", os.path.dirname(ROOT)))
    ap.add_argument(
        "--ref",
        default=os.environ.get("OLIVIADB_SDK_REPOS_REF") or os.environ.get("OLIVIADB_REPOS_REF"),
        help="default: origin/next-070 while a client repository has that trunk, then origin/main",
    )
    a = ap.parse_args()
    offline = os.environ.get("OLIVIADB_PARITY_OFFLINE") == "1"

    ops, errs = spec_operations()
    native_by_op, unmatched_native = native_routes(ops)
    for route in unmatched_native:
        errs.append(f"{NATIVE_SPEC}: route '{route}' matches no operation in {OPENAPI}")

    allow, aerr = load_allow()
    errs += aerr

    # Validate allowlist keys against the OpenAPI spec (runs offline too).
    all_exempt = {}
    for (scope, op_id), (kind, val) in sorted(allow.items()):
        if op_id not in ops:
            errs.append(f"{ALLOW}: {scope} {op_id} is not a network API operation (stale line)")
            continue
        if scope == "all":
            all_exempt[op_id] = val
    for (scope, op_id) in sorted(allow):
        if scope != "all" and op_id in all_exempt:
            errs.append(f"{ALLOW}: {scope} {op_id} conflicts with 'all {op_id} ! ...' (stale line)")

    in_scope = [op_id for op_id in sorted(ops) if op_id not in all_exempt]

    # SDK comparison (skipped with a message when offline or when client repos are absent).
    sdks = None
    notes = []
    if offline:
        notes.append("SDK columns not checked (OLIVIADB_PARITY_OFFLINE=1)")
    else:
        sdks, skip_msg = load_sdk_methods(a.repos, a.ref)
        if skip_msg:
            notes.append(skip_msg)

    cells = {}  # (lang, op_id) -> list of methods | None (excused/missing)
    if sdks is not None:
        claimed = {lang: set() for lang in LANGS}
        for op_id in in_scope:
            method_http, path = ops[op_id]
            for lang in LANGS:
                key = (lang, op_id)
                dflt = default_method(op_id, lang)
                if key in allow:
                    kind, val = allow[key]
                    if kind == "->":
                        missing_m = [m for m in val if m not in sdks[lang]]
                        for m in missing_m:
                            errs.append(
                                f"{lang}: method '{m}' for {op_id} not found on {LABELS[lang]} "
                                f"(removed operation or stale mapping in {ALLOW})"
                            )
                        present = [m for m in val if m in sdks[lang]]
                        claimed[lang].update(present)
                        cells[key] = present
                    else:
                        if dflt in sdks[lang]:
                            errs.append(
                                f"{ALLOW}: {lang} {op_id} is excused but method '{dflt}' exists on "
                                f"{LABELS[lang]} (stale line)"
                            )
                        cells[key] = None
                else:
                    if dflt in sdks[lang]:
                        claimed[lang].add(dflt)
                        cells[key] = [dflt]
                    else:
                        errs.append(
                            f"{lang}: {op_id} ({method_http} {path}) is not on {LABELS[lang]} "
                            f"(expected '{dflt}'); implement it, map it with '->', or list "
                            f"'{lang} {op_id} ! reason' in {ALLOW}"
                        )
                        cells[key] = None
        for lang in LANGS:
            for m in sorted(sdks[lang] - claimed[lang]):
                errs.append(
                    f"{lang}: public method '{m}' on {LABELS[lang]} is not mapped to any network API "
                    f"operation; map it with '{lang} OPERATION -> {m}' in {ALLOW} "
                    f"(and remove any stale '!' line)"
                )

        page = render(ops, native_by_op, in_scope, all_exempt, allow, cells, a.ref)
        if a.write:
            with open(os.path.join(ROOT, DOC), "w", encoding="utf-8") as f:
                f.write(page)
        elif read_doc() != page:
            errs.append(f"{DOC} is out of date; run tools/network_api_parity.py --write")
    elif a.write:
        raise SystemExit("network_api_parity: --write needs the client repositories (cannot write offline)")

    for n in notes:
        print("network_api_parity:", n)
    if errs:
        print("network_api_parity: FAILED")
        for e in errs:
            print("  " + e)
        return 1
    if sdks is None:
        print(
            f"network_api_parity: ok ({len(ops)} network API operations, {len(in_scope)} in v2 handle scope, "
            f"{len(all_exempt)} outside v2 handle; SDK columns skipped)"
        )
    else:
        covered = ", ".join(
            f"{lang} {sum(1 for op in in_scope if cells.get((lang, op)))}/{len(in_scope)}" for lang in LANGS
        )
        print(
            f"network_api_parity: ok ({len(ops)} network API operations, {len(in_scope)} in v2 handle scope: "
            f"{covered})"
        )
    return 0


def render(ops, native_by_op, in_scope, all_exempt, allow, cells, ref):
    o = []
    o.append("<!-- SPDX-License-Identifier: Apache-2.0 -->")
    o.append(
        "<!-- Generated by tools/network_api_parity.py --write; the core's check fails when it is out of date. Do not edit. -->"
    )
    o.append("# Network API by language\n")
    o.append(
        "What each typed SDK's v2 handle offers for the operations of the server's network API "
        "(`spec/oliviadb-api.openapi.json` and `spec/native-protocol.md`, section 4). Every column "
        "is read from the source of that SDK's v2 handle, "
        "so an operation that an SDK does not expose "
        "fails the core's check until it is implemented or listed with a reason in "
        "`tools/network-api-parity-allow.txt`. Operations outside the typed aggregate v2 handle "
        "(health probes, admin routes, agent memory, state, swarm, proposals and route aliases) "
        "are listed in the second table with their reasons.\n"
    )
    o.append(
        "Legend: method name(s) = public method(s) on the v2 handle; `no` = not on the v2 handle, "
        "with the reason in the notes below the table. Every single-node write on the v2 handle "
        "is sent as one operation of `POST /v1/txn` (`docs/typed-clients.md`).\n"
    )
    o.append("## Typed SDK v2 handle operations\n")
    heads = " | ".join(LABELS[lang] for lang in LANGS)
    o.append(f"| Operation | HTTP | Native | {heads} |")
    o.append("|---|---|---|" + "---|" * len(LANGS))
    notes = []
    for op_id in in_scope:
        method_http, path = ops[op_id]
        nat = ", ".join(f"`{r}`" for r in native_by_op.get(op_id, [])) or "-"
        row = []
        for lang in LANGS:
            ms = cells.get((lang, op_id))
            if ms:
                row.append(", ".join(f"`{m}`" for m in sorted(ms)))
            else:
                row.append("no")
                reason = allow.get((lang, op_id), ("!", "NO REASON"))[1]
                notes.append(f"- `{op_id}`, {lang}: {reason}")
        o.append(f"| `{op_id}` | `{method_http} {path}` | {nat} | " + " | ".join(row) + " |")
    if notes:
        o.append("\nNot on the v2 handle:\n")
        o += notes
    o.append("\n## Network API operations outside the v2 handle\n")
    o.append("| Operation | HTTP | Native | Reason |")
    o.append("|---|---|---|---|")
    for op_id in sorted(all_exempt):
        method_http, path = ops[op_id]
        nat = ", ".join(f"`{r}`" for r in native_by_op.get(op_id, [])) or "-"
        o.append(f"| `{op_id}` | `{method_http} {path}` | {nat} | {all_exempt[op_id]} |")
    o.append("")
    return "\n".join(o)


if __name__ == "__main__":
    sys.exit(main())
