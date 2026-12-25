#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Checks of the specifications: every JSON file parses; the schema-language example
# passes the core's `oliviadb schema check`, and its canonical JSON (`oliviadb schema json`) is
# valid against schema/oliviadb-schema.schema.json (with python3-jsonschema when installed);
# the OpenAPI document is the one the core's server publishes at /v1/openapi.json when
# OLIVIADB_COMPARE_OPENAPI=1 (the core may pin an older commit of this repository).
# The core is OLIVIADB_CORE (default ../oliviadb).
set -eu
cd "$(dirname "$0")"
echo "== REUSE compliance"
if command -v reuse >/dev/null 2>&1; then reuse lint
elif command -v uvx >/dev/null 2>&1; then uvx --from 'reuse[charset-normalizer]' reuse lint
else echo "reuse not installed: skipped here (CI runs it)"; fi
for f in $(find . -name '*.json' -not -path './.git/*'); do
  python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$f" || { echo "bad JSON: $f"; exit 1; }
done
echo "JSON: ok"
python3 conformance/native_frame_vectors.py --check
echo "native-frames.json: ok"
OLIVIADB_CORE=${OLIVIADB_CORE:-../oliviadb}
T=${OLIVIADB_TARGET:-$OLIVIADB_CORE/target}
# The schema checker: the `oliviadb` command of the core image (OLIVIADB_IMAGE, as CI does
# with the image the core publishes), a binary (OLIVIADB_BIN), or built from a core
# checkout (OLIVIADB_CORE).
if [ -n "${OLIVIADB_IMAGE:-}" ]; then
  oliviadb() { docker run --rm -i -v "$PWD:/w:ro" -w /w --entrypoint oliviadb "$OLIVIADB_IMAGE" "$@"; }
elif [ -n "${OLIVIADB_BIN:-}" ]; then
  oliviadb() { "$OLIVIADB_BIN" "$@"; }
else
  cargo build -q --release --manifest-path "$OLIVIADB_CORE/Cargo.toml" --target-dir "$T" -p oliviadb-ops
  oliviadb() { "$T/release/oliviadb" "$@"; }
fi
oliviadb schema check schema/examples/*.olv
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
for f in schema/examples/*.olv; do
  oliviadb schema json "$f" > "$tmp/ex.json"
  if python3 -c 'import jsonschema' 2>/dev/null; then
    python3 -c 'import json,sys,jsonschema; jsonschema.validate(json.load(open(sys.argv[1])), json.load(open(sys.argv[2])))' "$tmp/ex.json" schema/oliviadb-schema.schema.json
    echo "$f: valid against the JSON Schema"
  else
    echo "$f: python3 jsonschema not installed, JSON Schema validation not run" >&2
  fi
done
if [ "${OLIVIADB_COMPARE_OPENAPI:-0}" = 1 ]; then
  cargo build -q --release --manifest-path "$OLIVIADB_CORE/Cargo.toml" --target-dir "$T" -p oliviadb-server
  cmp "$OLIVIADB_CORE/spec/oliviadb-api.openapi.json" oliviadb-api.openapi.json && echo "OpenAPI: the core's"
fi
echo "check.sh: all passed"
