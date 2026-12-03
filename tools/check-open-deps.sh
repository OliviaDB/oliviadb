#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# The open crates (open/crates/*) must build without anything proprietary: every
# dependency of an open crate (normal, dev or build) is another open crate or a
# third-party crate from a registry, never a path or git source outside open/.
set -eu
cd "$(dirname "$0")/.."
t=$(mktemp)
cargo metadata --format-version 1 >"$t"
python3 - "$PWD" "$t" <<'PY'
import json, os, sys
root, path = sys.argv[1], sys.argv[2]
m = json.load(open(path))
os.unlink(path)
open_dir = os.path.join(root, "open") + os.sep
bad = []
for p in m["packages"]:
    if not p["manifest_path"].startswith(open_dir):
        continue
    for d in p["dependencies"]:
        src = d.get("source") or ""
        dp = d.get("path")
        if dp is not None and not (dp + os.sep).startswith(open_dir):
            bad.append(f"{p['name']} -> {d['name']} (path {dp})")
        elif src.startswith("git+"):
            bad.append(f"{p['name']} -> {d['name']} ({src})")
if bad:
    print("open crates depend on code outside open/:\n  " + "\n  ".join(bad), file=sys.stderr)
    sys.exit(1)
print(f"open dependencies ok: {sum(1 for p in m['packages'] if p['manifest_path'].startswith(open_dir))} open crates")
PY
