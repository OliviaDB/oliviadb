#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Fetch the MCP specification (schema and examples of revision 2026-07-28) at a pinned
# commit for the conformance tests: $OLIVIADB_MCP_SPEC (default ~/.cache/oliviadb-eval/mcp/spec).
set -eu
DEST="${OLIVIADB_MCP_SPEC:-$HOME/.cache/oliviadb-eval/mcp/spec}"
COMMIT=1f91d4918d3ac1bcba1ecfa06832c2ef1429994c
SHA=$(cat "$(dirname "$0")/mcp-schema.sha256")
if [ ! -d "$DEST/.git" ]; then
  git clone -q --filter=blob:none --sparse https://github.com/modelcontextprotocol/modelcontextprotocol.git "$DEST"
fi
cd "$DEST"
git fetch -q --depth 1 origin "$COMMIT" 2>/dev/null || true
git checkout -q "$COMMIT"
git sparse-checkout set schema/2026-07-28 docs/specification/2026-07-28
GOT=$(shasum -a 256 schema/2026-07-28/schema.json | cut -d' ' -f1)
[ "$GOT" = "$SHA" ] || { echo "schema checksum mismatch: $GOT" >&2; exit 1; }
echo "MCP spec 2026-07-28 at $COMMIT in $DEST"
