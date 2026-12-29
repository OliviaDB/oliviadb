#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Public text says what OliviaDB runs on and how to install it, not the project's paperwork.

    python3 tools/check_public_text.py              # docs/, README.md, the chart, CHANGELOG.md
    python3 tools/check_public_text.py FILE...      # for example the body of a release

Certification status, accounts, listings that were not submitted and the like do not belong in
documentation or release notes. CHANGELOG.md is checked whole: release notes are its sections.
Say where something was tested ("Tested on MicroShift with OpenShift's restricted-v2 security
context and Route"). A legitimate use of one of the words goes into ALLOWED. Exit status 1 on a
finding.

Nor does user documentation say that something was not tested or tried: run it and say what was
run, or write the limit as a limit ("X is not supported", "Y is not checked by this command").
Records of measurements (RECORDS) say what they did not measure.

A path into the repository (REPO_PATH) must exist in it: a reader cannot open a file of a
private repository.

A newcomer is not taught a deprecated API: a page, a skill or a template that uses an entry point
of API 1 (API1) fails, unless it is one of the pages that document API 1 (API1_PAGES).
"""
import bisect
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
WORDS = [
    r"certifications?\b(?! (path|authority|chain))",
    r"\bcertified\b",
    r"pull[ -]?secrets?\b",
    r"\bseller (support|accounts?)\b",
    r"\bno (cloud |red hat |seller )?accounts? (was|were|is|are|has|have)\b",
    r"\baccounts? (or \w+ )?we do not have\b",
    r"\b(not|nothing( is)?|never) (been )?submitted\b",
    r"\bnot run on (openshift|gke|eks)\b",
    r"\bto be confirmed with\b",
]
BAD = re.compile("|".join(WORDS), re.I)
# Phrases that use a listed word rightly; they are removed from a line before it is checked.
ALLOWED = [
    r"imagePullSecrets",  # the Kubernetes field
    r"Certification Path",  # RFC 5280, TLS
    r"OliviaDB-certified",  # TRADEMARKS.md: a claim that others may not make
]
ALLOW = re.compile("|".join(ALLOWED))
NOT_DONE = re.compile(
    r"\bun(tested|tried)\b"
    r"|\bnot (yet |been |yet been )?(tested|tried)\b"
    r"|\bnot (checked|measured|verified) yet\b|\bnot yet (been )?(checked|measured|verified)\b"
    r"|\b(was|were|been) not (measured|verified)\b|\b(was|were|been|has|have) not (yet )?been (run|checked|measured|verified)\b"
    r"|\bnot run (in CI|on this machine)\b"
    r"|\b(was|were|been) not (tried|run) (on|against|with)\b"
    r"|\b(rows?|arms?|splits?|scenarios?|systems?|cells?|benchmarks?)\b[^.\n]{0,60}\b(was|were) not run\b"
    r"|\bnot run on the \w+ split\b"
    r"|\bnothing\b[^.\n]{0,40}\bwas sent to (?:a|an|any) [\w-]+ account\b"
    r"|\bwe (did|have|had|do)( not|n't) (yet )?(try|tried|test|tested|check|checked|measure|measured|run|verify|verified)\b",
    re.I,
)
# Records of measurements and evaluations, and release history: what was left out is part of them.
RECORDS = re.compile(r"(^|/)(CHANGELOG|benchmarks[\w-]*|models-evaluation)\.md$")
# A crate or a tool named by its path, or a Rust source or test file; `oliviadb-enterprise/`
# is another, private repository. Files of the reader's own projects are not matched.
REPO_PATH = re.compile(
    r"(?<![\w./-])(?:(?:oliviadb-enterprise|open/crates|crates)/[\w./*-]*[\w*](?![\w{])"
    r"|oliviadb-(?:ha|dli-migrate|dli-capture|dli-fp|dli-ffi-ent|dli-jni-ent|dli-replay-ent|agent-server|agent|tls)/[\w./*-]*[\w*]"
    r"|tools/[\w./-]+\.(?:sh|py)\b"
    r"|(?:oliviadb[\w-]*/)?(?:tests|src)/(?!generated/)[\w./*-]+\.rs\b)"
)
# The table of the SDK repositories names their own source files.
OTHER_REPOS = re.compile(r"(^|/)sdk-parity\.md$")
_parts = None


def missing_paths(name, text):
    """The REPO_PATHs of the text that name no file or directory of this repository (a path may
    start below the root: `oliviadb-dli/tests/x.rs` is in `open/crates/`)."""
    global _parts
    if RECORDS.search(str(name)) or OTHER_REPOS.search(str(name)):
        return []
    if _parts is None:
        files = subprocess.run(["git", "ls-files"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
        _parts = set()
        for f in files.splitlines():
            seg = f.split("/")
            _parts.update("/".join(seg[i:j]) for i in range(len(seg)) for j in range(i + 1, len(seg) + 1))
    # A file the page has the reader write (`<!-- test: group/src/bin/x.rs -->`) is the reader's.
    written = set(re.findall(r"<!-- test: [\w-]+/(\S+) -->", text))
    out, prompt = [], False
    for n, line in enumerate(text.splitlines(), 1):
        # A prompt for an agent (a ```text block) names files of the reader's project.
        if line.strip().startswith("```"):
            prompt = line.strip() == "```text"
        if not prompt:
            out += [f"{name}:{n}: \"{m.group(0)}\" is not in the repository"
                    for m in REPO_PATH.finditer(line) if m.group(0) not in _parts and m.group(0) not in written]
    return out


# The entry points of API 1 (deprecated in 0.7.1) and the generator that writes API 1.
API1 = re.compile(
    r"from oliviadb\.dsl import [^\n]*\b(?:Db)\b"
    r"|from oliviadb\.aio import [^\n]*\bAsyncDb\b|\boliviadb\.(?:dsl\.Db|aio\.AsyncDb)\b"
    r"|import \{[^}\n]*\bDb\b[^}\n]*\} from \"@olivia-db/client/dsl\""
    r"|\boliviadb::(?:dsl::(?:Db\b|\{[^}\n]*\bDb\b|prelude)|aio::AsyncDb\b)"
    r"|\boliviadb (?:codegen|schema client)\b(?![^\n]*--api)[^\n]*--lang (?:rust|ts|typescript|python)\b"
    r"|\bcom\.oliviadb\.client\.dsl\.(?P<java>[A-Z]\w*Db)\b"
    r"|\bAggregateRepository<[^\n]*com\.oliviadb\.spring\.client\b|\bcom\.oliviadb\.spring\.client\.AggregateRepository\b"
    r"|\bcom\.oliviadb\.client\.v2\.Retry\b|\bTwin\.at\("
    r"|(?<![\w.:])(?:oliviadb(?:\.|::))?dsl(?:\.|::)(?:Db|Txn)\b"
)
# Java's API 1 handles are not deprecated in 0.7.1: the Spring integrations take them
# (OliviaDB/oliviadb#1236). Named one by one, so that any other Java name is still reported.
JAVA_NOT_DEPRECATED = {"Db", "HttpDb", "NativeDb"}
JAVA_API2 = {"V2Db", "AsyncV2Db"}
# The pages that document API 1 itself, how to move off it, or what was released.
API1_PAGES = re.compile(r"(^|/)(CHANGELOG|typed-clients|sdk-parity|sdk2/(?:python|typescript)/reference|upgrade-[\w.-]+|migration-[\d.]+)\.md$")
# The code of the templates is read too, for API1 only.
API1_CODE = ["templates/**/*.py", "templates/**/*.ts", "templates/**/*.tsx", "templates/**/*.java",
             "templates/**/*.rs", "templates/**/*.md"]


def deprecated(name, text):
    """The API1 uses of the text; a command broken with a backslash is read as one line."""
    if API1_PAGES.search(str(name)):
        return []
    out, held, first = [], "", 0
    for n, line in enumerate(text.splitlines(), 1):
        first = first or n
        if line.rstrip().endswith("\\"):
            held += line.rstrip()[:-1] + " "
            continue
        for m in API1.finditer(held + line):
            if m.group("java") not in JAVA_NOT_DEPRECATED | JAVA_API2:
                out.append(f"{name}:{first}: \"{m.group(0)}\" is API 1, which is deprecated")
        held, first = "", 0
    return out


DEFAULT = ["README.md", "CHANGELOG.md", "docs/**/*.md", "docs/assets/**/*.svg",
           "deploy/helm/**/*.md", "deploy/helm/**/*.yaml", "deploy/helm/**/*.txt",
           "skills/**/*.md", "plugins/**/*.md", "open/**/README.md"]


def findings(name, text):
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        for m in BAD.finditer(ALLOW.sub("", line)):
            out.append(f"{name}:{n}: \"{m.group(0)}\"")
    return out + not_done(name, text) + missing_paths(name, text) + deprecated(name, text)


def not_done(name, text):
    """NOT_DONE over the text with its lines joined: a phrase may be broken over two of them."""
    if RECORDS.search(str(name)):
        return []
    lines = [re.sub(r"^[ \t>*#]*", "", line).rstrip() for line in text.splitlines()]
    starts, flat = [], ""
    for line in lines:
        starts.append(len(flat))
        flat += line + " "
    return [f"{name}:{bisect.bisect_right(starts, m.start())}: \"{m.group(0)}\"" for m in NOT_DONE.finditer(flat)]


def main(args):
    files = [pathlib.Path(a) for a in args] or sorted({p for g in DEFAULT for p in ROOT.glob(g)})
    out = []
    for p in files:
        out += findings(p.relative_to(ROOT) if p.is_relative_to(ROOT) else p, p.read_text(encoding="utf-8"))
    if not args:
        for p in sorted({p for g in API1_CODE for p in ROOT.glob(g) if "node_modules" not in p.parts}):
            out += deprecated(p.relative_to(ROOT), p.read_text(encoding="utf-8"))
    for f in out:
        print("FAIL", f)
    print("public text check:", "failed" if out else f"ok ({len(files)} files)")
    return 1 if out else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
