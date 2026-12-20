#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""The editions table (docs/enterprise.md) was reviewed for the version being released.

docs/enterprise.md carries `<!-- editions-reviewed: X.Y.Z -->`. The check fails when X.Y.Z is
not the release version: the workspace version in Cargo.toml, or the version given as the
argument (the release workflow passes the tag). Reviewing means reading every row of "What each
edition has" and the pricing and contact text against the release, on the docs and on the
site, then setting the marker.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
MARKER = re.compile(r"<!--\s*editions-reviewed:\s*(\d+\.\d+\.\d+)\s*-->")


def marker(text):
    m = MARKER.search(text)
    return m.group(1) if m else None


def problem(text, version):
    """None when the marker names `version`, else the message."""
    found = marker(text)
    if found is None:
        return "docs/enterprise.md has no `<!-- editions-reviewed: X.Y.Z -->` marker"
    if found != version:
        return (f"editions table reviewed for {found}, release is {version}: review "
                "docs/enterprise.md (and the site's editions page), then bump the marker")
    return None


def workspace_version():
    m = re.search(r'^version = "(\d+\.\d+\.\d+)"', (ROOT / "Cargo.toml").read_text(), re.M)
    return m.group(1)


def main(argv):
    version = argv[1].lstrip("v") if len(argv) > 1 else workspace_version()
    msg = problem((ROOT / "docs" / "enterprise.md").read_text(), version)
    if msg:
        print("check_editions_reviewed: " + msg)
        return 1
    print(f"check_editions_reviewed: ok ({version})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
