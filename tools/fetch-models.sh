#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Download the built-in CPU models at their pinned revisions into a directory and verify every
# file's SHA-256 (tools/models.json). A file already there with the right checksum is kept, so
# the script can be run again after an interruption.
#
#   tools/fetch-models.sh [--server] [--only DIR,...] [DEST]
#
#   DEST       the directory (default $OLIVIADB_MODELS, else ~/.cache/oliviadb-models); for the
#              Docker image, a volume mounted at /models (docs/models.md)
#   --server   only the models oliviadb-server's `models` block can load: the embedders
#              bge-small and minilm, the reranker ce-minilm-l6, the personal-data model
#              bert-ner and the injection guard pi-deberta (about 1.5 GB)
#   --only     only these model directories (the `dir` names of tools/models.json)
#
# Each model directory gets the model's licence name and source in NOTICE, and DEST/NOTICE lists
# them all: the weights are not part of OliviaDB, they come from their authors under the licences
# named there (MIT or Apache-2.0).
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ONLY=""
DEST="${OLIVIADB_MODELS:-$HOME/.cache/oliviadb-models}"
while [ $# -gt 0 ]; do
  case "$1" in
    --server) ONLY="bge-small,minilm,ce-minilm-l6,bert-ner,pi-deberta" ;;
    --only) shift; ONLY="$1" ;;
    -h|--help) sed -n '3,20p' "$0"; exit 0 ;;
    -*) echo "fetch-models: unknown option $1" >&2; exit 2 ;;
    *) DEST="$1" ;;
  esac
  shift
done
python3 - "$ROOT/tools/models.json" "$DEST" "$ONLY" <<'PY'
import hashlib, json, os, sys, urllib.request
models, dest, only = json.load(open(sys.argv[1])), sys.argv[2], sys.argv[3]
want = [d for d in only.split(",") if d] if only else None
known = {m["dir"] for m in models}
if want:
    unknown = [d for d in want if d not in known]
    if unknown:
        sys.exit(f"fetch-models: no model directory {', '.join(unknown)} in tools/models.json")
def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()
done = []
for m in models:
    if want and m["dir"] not in want:
        continue
    d = os.path.join(dest, m["dir"]); os.makedirs(d, exist_ok=True)
    for f in m["files"]:
        p = os.path.join(d, os.path.basename(f["name"]))
        if not (os.path.exists(p) and sha(p) == f["sha256"]):
            url = f"https://huggingface.co/{m['name']}/resolve/{m['revision']}/{f['name']}"
            print("fetch", url, flush=True)
            urllib.request.urlretrieve(url, p + ".part")
            if sha(p + ".part") != f["sha256"]:
                os.remove(p + ".part"); sys.exit(f"checksum mismatch: {f['name']} of {m['name']}")
            os.replace(p + ".part", p)
    note = f"{m['name']} at revision {m['revision']}\nLicence: {m['license']}\nSource: {m['source']}\n"
    open(os.path.join(d, "NOTICE"), "w").write(note)
    done.append(m)
    print(f"{m['name']}: ok ({m['license']}, {m['parameters']} parameters)", flush=True)
lines = ["Model weights fetched by OliviaDB's tools/fetch-models.sh. They are not part of OliviaDB;",
         "each comes from its authors under its own licence:", ""]
for m in done:
    lines.append(f"{m['dir']}: {m['name']} (revision {m['revision']}), {m['license']}, {m['source']}")
open(os.path.join(dest, "NOTICE"), "w").write("\n".join(lines) + "\n")
PY
