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
"""
import pathlib
import re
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
DEFAULT = ["README.md", "CHANGELOG.md", "docs/**/*.md", "docs/assets/**/*.svg",
           "deploy/helm/**/*.md", "deploy/helm/**/*.yaml", "deploy/helm/**/*.txt"]


def findings(name, text):
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        for m in BAD.finditer(ALLOW.sub("", line)):
            out.append(f"{name}:{n}: \"{m.group(0)}\"")
    return out


def main(args):
    files = [pathlib.Path(a) for a in args] or sorted({p for g in DEFAULT for p in ROOT.glob(g)})
    out = []
    for p in files:
        out += findings(p.relative_to(ROOT) if p.is_relative_to(ROOT) else p, p.read_text(encoding="utf-8"))
    for f in out:
        print("FAIL", f)
    print("public text check:", "failed" if out else f"ok ({len(files)} files)")
    return 1 if out else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
