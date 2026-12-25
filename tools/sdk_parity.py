#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""SDK parity table: what each client repository has for the behaviours the design
(the 0.6 SDK design sections 3, 9, 11, 15) wants the same in every language.

Each row is a probe: a regular expression per language that `git grep` looks for at `--ref`
(default origin/main, or OLIVIADB_REPOS_REF) of the client repository under OLIVIADB_REPOS
(default: parent directory of this checkout, matching `oliviadb-<lang>` or `*-<lang>`), in
that language's sources. A cell is the file the SDK has it in (`path`), or `-` when
the probe finds nothing: a gap, not a pass. Nothing is kept in a list but the probes;
`docs/sdk-parity.md` is generated from them.

usage: tools/sdk_parity.py [--check] [--write] [--repos DIR] [--ref REF]
  --write  rewrite docs/sdk-parity.md        --check  fail when the file differs (CI)
"""
import argparse
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

LANGS = [
    ("Rust", "rust", ["oliviadb/src"]),
    ("Java", "java", ["oliviadb-client/src/main"]),
    ("TypeScript", "js", ["oliviadb-client/src"]),
    ("Python", "python", ["oliviadb-client/src"]),
]

# topic, {language: regex}. A language missing from a row is "not applicable by design".
ROWS = [
    ("Reconnect hook", {
        "Rust": r"fn on_reconnect", "Java": r"onReconnect\(", "TypeScript": r"onReconnected",
        "Python": r"def add_reconnect_listener"}),
    ("Retry count of `txn` on a stale precondition (configurable)", {
        "Rust": r"pub const TXN_RETRIES", "Java": r"TXN_RETRIES =", "TypeScript": r"export const TXN_RETRIES",
        "Python": r"^TXN_RETRIES"}),
    ("`txn` does not send the refused request again (caller's version)", {
        "Rust": r"refused = t\.ops", "Java": r"refused = new ArrayList", "TypeScript": r"refused = same\(",
        "Python": r"failed_ops = t\.ops"}),
    ("Native client sends 503 `busy` again (writes too)", {
        "Rust": r"fn is_busy", "Java": r"private static boolean isBusy", "TypeScript": r"busyRetry\(ms",
        "Python": r"def busy_retry"}),
    ("HTTP client sends 429/503 again after `Retry-After`", {
        "Rust": r"fn retry_after", "Java": r"Retry-After", "TypeScript": r"retry-after",
        "Python": r"Retry-After"}),
    ("Decode failure is an error of the SDK's base", {
        "Rust": r"Decode\(String\)", "Java": r"class DecodeException extends OliviaDbException",
        "TypeScript": r"class DecodeError extends OliviaDbError", "Python": r"class DecodeError\(OliviaDbError\)"}),
    ("A bound value of `update_as` is named by a typed field handle", {
        "Rust": r"pub trait Addable", "Java": r"record AddedField<", "TypeScript": r"updateAs\([^)]*field: (Added|Sum)?Field<",
        "Python": r"field: Field\[M, Any\]"}),
    ("Asynchronous typed surface", {
        "Rust": r"pub async fn txn_async", "Java": r"CompletableFuture<Written\.Done<T>> txnValueAsync\(Function<Txn, T> f\)",
        "TypeScript": r"async txn\(", "Python": r"^class AsyncDb"}),
]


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


def ref_of(ref, suffix, repo_dir):
    """`--ref REF` for every repository, or `rust=REF,oliviadb-java=REF,...` (others: origin/main)."""
    if "=" not in ref:
        return ref
    mapping = dict(p.split("=", 1) for p in ref.split(","))
    for key in (f"oliviadb-{suffix}", os.path.basename(repo_dir), suffix):
        if key in mapping:
            return mapping[key]
    return "origin/main"


def grep(repo_dir, suffix, ref, paths, regex):
    ref = ref_of(ref, suffix, repo_dir)
    r = subprocess.run(["git", "-C", repo_dir, "grep", "-n", "-I", "-m", "1", "-E", regex, ref, "--"] + paths,
                       capture_output=True, text=True)
    if r.returncode != 0 or not r.stdout:
        return None
    # ref:path:line:text (a ref may hold no colon). The file only: a line number goes stale with
    # any change above it.
    return r.stdout.splitlines()[0][len(ref) + 1:].split(":", 1)[0]


def table(repo_dirs, ref):
    heads = [l[0] for l in LANGS]
    out = ["| Behaviour | " + " | ".join(heads) + " |", "|---|" + "---|" * len(heads)]
    for topic, probes in ROWS:
        cells = []
        for name, suffix, paths in LANGS:
            rx = probes.get(name)
            hit = grep(repo_dirs[suffix], suffix, ref, paths, rx) if rx else None
            cells.append(f"`{hit}`" if hit else "-")
        out.append(f"| {topic} | " + " | ".join(cells) + " |")
    return "\n".join(out)


def render(repo_dirs, ref):
    return f"""<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Generated by tools/sdk_parity.py: edit the probes there, not this file. -->
# SDK parity

What each client repository has for behaviour the SDK design (the 0.6 SDK design, sections 3,
9, 11 and 15) wants the same in every language. Each cell is the source file of the repository
in which the probe of `tools/sdk_parity.py` finds the behaviour; `-` means it finds nothing, which is a
gap to close or to explain in the design, never a pass. The retry policy the SDKs share: a
transaction runs again only when that can change the request (a stale version it read, not one the
caller gave), a request the server did not carry out (429, 503 busy) is sent again for a bounded
time on both transports, and a request whose outcome is unknown (504) is never sent again.

{table(repo_dirs, ref)}
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--write", action="store_true")
    ap.add_argument("--repos", default=os.environ.get("OLIVIADB_REPOS", os.path.dirname(ROOT)))
    ap.add_argument("--ref", default=os.environ.get("OLIVIADB_REPOS_REF", "origin/main"))
    a = ap.parse_args()
    found = {suffix: find_repo(a.repos, suffix) for _, suffix, _ in LANGS}
    missing = [f"oliviadb-{suffix}" for suffix, path in found.items() if path is None]
    if missing:
        msg = f"sdk_parity: client repositories not found in {a.repos} ({', '.join(missing)}; set OLIVIADB_REPOS)"
        if a.write or os.environ.get("OLIVIADB_REQUIRE_CLIENTS") == "1":
            sys.exit(msg)
        print(f"{msg}; skipped")
        return
    text = render(found, a.ref)
    path = os.path.join(ROOT, "docs", "sdk-parity.md")
    if a.write:
        open(path, "w").write(text)
    elif a.check:
        if open(path).read() != text:
            sys.exit("docs/sdk-parity.md is out of date: run tools/sdk_parity.py --write")
    else:
        print(text)


if __name__ == "__main__":
    main()
