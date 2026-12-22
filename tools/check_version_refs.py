#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Every image tag of the server named in the docs and READMEs is the current release.

Reads the workspace version (X.Y.Z) from Cargo.toml and fails on any `oliviadb/oliviadb:<tag>`
(or `oliviadb-mcp:<tag>`) whose numeric tag is older than the current release (a page written
for the coming release may already name it; after the release bump it is the current one). Release notes, upgrade notes
and the changelog name old versions on purpose and are skipped. Run after the version bump of a
release (RELEASE-RUNBOOK step 2) so no page sends readers to an older build.
The versions of the Helm chart and of the Google deployer must be the workspace's.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
version = re.search(r'^version = "(\d+)\.(\d+)\.(\d+)"', (ROOT / "Cargo.toml").read_text(), re.M)
major, minor, patch = version.groups()
cur = (int(major), int(minor), int(patch))


def stale(tag):
    parts = [int(x) for x in tag.split(".")]
    if len(parts) == 2:  # X.Y names the newest X.Y.Z
        return tuple(parts) < cur[:2]
    return tuple(parts) < cur
SKIP = re.compile(r"(release-notes|upgrade-\d|CHANGELOG|migration-\d)")
TAG = re.compile(r"oliviadb/oliviadb(?:-mcp)?:(\d+\.\d+(?:\.\d+)?)\b")

bad = []
files = list((ROOT / "docs").rglob("*.md")) + [ROOT / "README.md"]
for f in files:
    if SKIP.search(str(f.relative_to(ROOT))):
        continue
    for n, line in enumerate(f.read_text(errors="replace").splitlines(), 1):
        for tag in TAG.findall(line):
            if stale(tag):
                bad.append(f"{f.relative_to(ROOT)}:{n}: image tag {tag}, current release is {'.'.join(version.groups())}")
# The chart's appVersion is the default image tag: an old one installs the old server.
DEPLOY = {"deploy/helm/oliviadb/Chart.yaml": r'^(?:version|appVersion): "?([\d.]+)', "deploy/gcp/schema.yaml": r"publishedVersion: '([\d.]+)'"}
for name, pattern in DEPLOY.items():
    f = ROOT / name
    if not f.exists():
        continue
    found = re.findall(pattern, f.read_text(), re.M)
    if not found or any(x != ".".join(version.groups()) for x in found):
        bad.append(f"{name}: version {', '.join(found) or 'missing'}, current release is {'.'.join(version.groups())}")
for b in bad:
    print(b)
print(f"check_version_refs: {len(bad)} stale version(s)" if bad else "check_version_refs: ok")
sys.exit(1 if bad else 0)
