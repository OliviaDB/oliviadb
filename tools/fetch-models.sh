#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Download the built-in CPU models at their pinned revisions into $OLIVIADB_MODELS
# (default ~/.cache/oliviadb-models) and verify every file's SHA-256 (tools/models.json).
set -eu
DEST="${OLIVIADB_MODELS:-$HOME/.cache/oliviadb-models}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 - "$ROOT/tools/models.json" "$DEST" <<'PY'
import hashlib, json, os, sys, urllib.request
models, dest = json.load(open(sys.argv[1])), sys.argv[2]
for m in models:
    d = os.path.join(dest, m["dir"]); os.makedirs(d, exist_ok=True)
    for f in m["files"]:
        p = os.path.join(d, os.path.basename(f["name"]))
        ok = os.path.exists(p) and hashlib.sha256(open(p, "rb").read()).hexdigest() == f["sha256"]
        if not ok:
            url = f"https://huggingface.co/{m['name']}/resolve/{m['revision']}/{f['name']}"
            print("fetch", url); urllib.request.urlretrieve(url, p)
            if hashlib.sha256(open(p, "rb").read()).hexdigest() != f["sha256"]:
                os.remove(p); sys.exit(f"checksum mismatch: {f['name']} of {m['name']}")
    print(f"{m['name']}: ok ({m['license']}, {m['parameters']} parameters)")
PY
