#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Check that every GitHub Actions `uses:` in .github/workflows/ belongs to an owner already used
by the public repository's workflows.

    python3 tools/check_workflow_uses.py                # checks .github/workflows/*.yml|*.yaml
    python3 tools/check_workflow_uses.py FILE...

Exit status 1 on any `uses:` whose owner is not in ALLOWED_OWNERS.
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Owners already used across the public repository's workflows (excluding third-party PR actions).
ALLOWED_OWNERS = frozenset(
    {
        "actions",
        "crate-ci",
        "docker",
        "embarkstudios",
        "fsfe",
        "github",
        "ossf",
        "rust-lang",
        "sigstore",
        "slsa-framework",
        "swatinem",
        "zizmorcore",
    }
)

USES_RE = re.compile(r"^\s*(?:-\s*)?uses:\s*['\"]?([^'\"#\s]+)['\"]?")


def findings(name: str, text: str) -> list[str]:
    out: list[str] = []
    for lineno, line in enumerate(text.splitlines(), 1):
        m = USES_RE.match(line)
        if not m:
            continue
        ref = m.group(1)
        if ref.startswith("./"):
            continue
        if "/" not in ref or ref.startswith("docker://"):
            out.append(f"{name}:{lineno}: uses {ref!r} is not an owner/repo action reference")
            continue
        owner = ref.split("/", 1)[0]
        if owner.lower() not in ALLOWED_OWNERS:
            out.append(
                f"{name}:{lineno}: uses {ref!r}: owner {owner!r} is not in ALLOWED_OWNERS "
                f"(replace with shell or an action from an existing owner)"
            )
    return out


def main(argv: list[str]) -> int:
    if argv:
        paths = [pathlib.Path(a) for a in argv]
    else:
        wf = ROOT / ".github" / "workflows"
        paths = sorted(p for p in wf.iterdir() if p.suffix in (".yml", ".yaml"))
    bad: list[str] = []
    for p in paths:
        rel = str(p.relative_to(ROOT)) if p.is_absolute() and p.is_relative_to(ROOT) else str(p)
        bad.extend(findings(rel, p.read_text(encoding="utf-8")))
    for b in bad:
        print(b, file=sys.stderr)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
