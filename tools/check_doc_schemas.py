#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Every whole schema in the docs, the README and the skills passes `oliviadb schema check`.

A whole schema is a fenced block (or the body of a here-document in one) that has a
`schema NAME version N` line and leaves nothing out (no `...`). A block the docs run as a
refused example (a `.bad.` file name on the line before it, see tools/docs-snippets.py) is
skipped. Fragments are not checked.

  python3 tools/check_doc_schemas.py [--bin PATH]

PATH: the built command line; default target/release/oliviadb (CARGO_TARGET_DIR is followed).
"""
import argparse
import os
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
BLOCK = re.compile(r"^([ \t]*)(```+)[^\n]*\n(.*?)^\1\2[ \t]*$", re.S | re.M)
HEREDOC = re.compile(r"<<-?'?(\w+)'?[^\n]*\n(schema .*?)\n\1[ \t]*$", re.S | re.M)
WHOLE = re.compile(r"^schema \w+ version \d+", re.M)
ELIDED = re.compile(r"^\s*(text|file)\s*=|\.\.\.|…", re.M)


def schemas(text):
    """(line, source) of every whole schema of a Markdown text."""
    for m in BLOCK.finditer(text):
        lines = text[: m.start()].rstrip().rsplit("\n", 1)
        if ".bad." in lines[-1]:
            continue
        indent = len(m.group(1))
        body = "\n".join(line[indent:] for line in m.group(3).split("\n"))
        here = HEREDOC.search(body)
        if here:
            body = here.group(2) + "\n"
        if WHOLE.search(body) and not ELIDED.search(body):
            yield text[: m.start()].count("\n") + 2, body


def files(root):
    return [root / "README.md", *sorted(root.glob("docs/**/*.md")), *sorted(root.glob("skills/**/*.md"))]


def check(root, binary):
    """(number of schemas, what the binary refuses)."""
    bad, count = [], 0
    with tempfile.TemporaryDirectory() as tmp:
        one = pathlib.Path(tmp) / "schema.olv"
        for f in files(root):
            for line, body in schemas(f.read_text()):
                count += 1
                one.write_text(body)
                r = subprocess.run([str(binary), "schema", "check", str(one)], capture_output=True, text=True, timeout=60)
                if r.returncode != 0:
                    why = (r.stdout + r.stderr).strip().replace(str(one), "schema").split("\n")[0]
                    bad.append(f"{f.relative_to(root)}:{line}: {why}")
    return count, bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", default=pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release" / "oliviadb")
    a = ap.parse_args()
    if not pathlib.Path(a.bin).is_file():
        sys.exit(f"check_doc_schemas: no {a.bin}: build it (cargo build --release -p oliviadb-ops)")
    count, bad = check(ROOT, a.bin)
    for line in bad:
        print(line)
    if bad or not count:
        sys.exit(f"check_doc_schemas: FAILED: {len(bad)} of {count} schemas refused")
    print(f"check_doc_schemas: ok ({count} schemas)")


if __name__ == "__main__":
    main()
