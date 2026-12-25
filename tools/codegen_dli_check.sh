#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The sources `oliviadb codegen python`, `codegen rust` and `codegen typescript` write from open/crates/oliviadb-ops/tests/codegen_dli,
# type checked by their own toolchain and run against a live oliviadb-server.
#
# usage: codegen_dli_check.sh BIN_DIR
#   BIN_DIR holds oliviadb, oliviadb-server, liboliviadb_dli and liboliviadb_dli_node (.so or .dylib).
# Needs: python3 with mypy; the oliviadb-dli package, or OLIVIADB_DLI_PY=<its src directory>;
# cargo with the crates oliviadb-dli and oliviadb from crates.io, or OLIVIADB_RUST=<a checkout
# of oliviadb-rust>. RUST_TARGET keeps the Rust build (default: in the temporary directory).
# OLIVIADB_JS=<a checkout of oliviadb-js, installed and built: npm ci, then npm run build of
# @olivia-db/client and @olivia-db/dli> for the TypeScript.
# PORT (default 18741) is the server's HTTP port.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
T=$ROOT/open/crates/oliviadb-ops/tests/codegen_dli
BIN=$(cd "${1:?usage: codegen_dli_check.sh BIN_DIR}" && pwd)
W=$(mktemp -d "${TMPDIR:-/tmp}/olv-codegen.XXXXXX")
SERVER=
trap '[ -z "$SERVER" ] || { kill "$SERVER" 2>/dev/null && wait "$SERVER" 2>/dev/null; } || true; rm -rf "$W"' EXIT
for f in "$BIN"/liboliviadb_dli.so "$BIN"/liboliviadb_dli.dylib; do
  if [ -e "$f" ]; then export OLIVIADB_DLI_LIB=$f; fi
done
: "${OLIVIADB_DLI_LIB:?no liboliviadb_dli in $BIN}"
: "${OLIVIADB_JS:?set OLIVIADB_JS to a built checkout of oliviadb-js}"
for f in "$BIN"/liboliviadb_dli_node.so "$BIN"/liboliviadb_dli_node.dylib; do
  if [ -e "$f" ]; then export OLIVIADB_DLI_NODE_LIB=$f; fi
done
: "${OLIVIADB_DLI_NODE_LIB:?no liboliviadb_dli_node in $BIN}"

(cd "$T" && "$BIN/oliviadb" codegen python --dbd dbd --psb psb --copybooks cpy --package auth_dli --out "$W/py")
(cd "$T" && "$BIN/oliviadb" codegen rust --dbd dbd --psb psb --copybooks cpy --out "$W/rs/src")
(cd "$T/more" && "$BIN/oliviadb" codegen python --dbd dbd --psb psb --package log_dli --out "$W/py")
(cd "$T/more" && "$BIN/oliviadb" codegen rust --dbd dbd --psb psb --package log --out "$W/rs/src")
(cd "$T/flags" && "$BIN/oliviadb" codegen python --dbd dbd --psb psb --copybooks cpy --package flags_dli --out "$W/py")
(cd "$T/flags" && "$BIN/oliviadb" codegen rust --dbd dbd --psb psb --copybooks cpy --package flags --out "$W/rs/src")
(cd "$T/flags" && "$BIN/oliviadb" codegen typescript --dbd dbd --psb psb --copybooks cpy --package flags_dli --out "$W/ts/src")
(cd "$T" && "$BIN/oliviadb" codegen typescript --dbd dbd --psb psb --copybooks cpy --package auth_dli --out "$W/ts/src")
(cd "$T/more" && "$BIN/oliviadb" codegen typescript --dbd dbd --psb psb --package log_dli --out "$W/ts/src")
cp "$T"/check/typescript/*.ts "$W/ts/src/"
ln -s "$(cd "$OLIVIADB_JS" && pwd)/node_modules" "$W/ts/node_modules"
echo '{"type": "module"}' > "$W/ts/package.json"
cat > "$W/ts/tsconfig.json" <<'TS'
{"compilerOptions": {"target": "ES2022", "module": "NodeNext", "moduleResolution": "NodeNext", "strict": true,
  "noUnusedLocals": true, "noUnusedParameters": true, "exactOptionalPropertyTypes": true, "verbatimModuleSyntax": true,
  "types": ["node"], "rootDir": "src", "outDir": "dist"}, "include": ["src"]}
TS
"$W/ts/node_modules/.bin/tsc" -p "$W/ts"
cp "$T"/check/rust/*.rs "$W/rs/src/"
if [ -n "${OLIVIADB_RUST:-}" ]; then
  DLI_DEP="{ path = \"$OLIVIADB_RUST/oliviadb-dli\" }"
  DB_DEP="{ path = \"$OLIVIADB_RUST/oliviadb\", default-features = false }"
else
  DLI_DEP='"0.6"'
  DB_DEP='{ version = "0.6", default-features = false }'
fi
cat > "$W/rs/Cargo.toml" <<CARGO
[package]
name = "check"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
oliviadb-dli = $DLI_DEP
oliviadb = $DB_DEP
serde_json = "1"

[workspace]
CARGO
CARGO_TARGET_DIR=${RUST_TARGET:-$W/rs-target} cargo build --quiet --manifest-path "$W/rs/Cargo.toml"

PORT=${PORT:-18741}
mkdir -p "$W/lib" "$W/store" "$W/data"
cp "$T"/dbd/* "$T"/psb/* "$T"/more/dbd/* "$T"/more/psb/* "$W/lib/"
(umask 077; echo "codegen-check-key-$$-$RANDOM" > "$W/key")
cat > "$W/config.json" <<CFG
{"listen": "127.0.0.1:$PORT", "dir": "$W/data",
 "api_keys": [{"sha256": "$("$BIN/oliviadb-server" --hash-key - < "$W/key")",
               "tenant": "t", "principal": "app", "scopes": ["read", "write"]}],
 "dli": {"store": "$W/store", "library": "$W/lib",
         "programs": {"unix": "$W/dli.sock", "grants": {"app": ["AUTRD", "AUTUPD", "LOGUPD", "LOGVIEW", "LOGCITY"]}}}}
CFG
start() {
  "$BIN/oliviadb-server" --config "$W/config.json" > "$W/server.log" 2>&1 &
  SERVER=$!
  for _ in $(seq 150); do curl -fsS "http://127.0.0.1:$PORT/readyz" >/dev/null 2>&1 && break; sleep 0.2; done
  curl -fsS "http://127.0.0.1:$PORT/readyz" >/dev/null || { cat "$W/server.log"; exit 1; }
}
restart() {
  kill "$SERVER"
  wait "$SERVER" 2>/dev/null || true
  rm -rf "$W/store" "$W/data" "$W/dli.sock"
  mkdir -p "$W/store" "$W/data"
  start
}
start
export OLIVIADB_DLI_SERVER=unix:$W/dli.sock OLIVIADB_DLI_KEY_FILE=$W/key

export PYTHONPATH=$W/py${OLIVIADB_DLI_PY:+:$OLIVIADB_DLI_PY}
MYPYPATH=$PYTHONPATH python3 -m mypy --strict --cache-dir "$W/mypy" -p auth_dli
MYPYPATH=$PYTHONPATH python3 -m mypy --strict --cache-dir "$W/mypy" "$T/check/check.py"
python3 "$T/check/check.py" "$T/vectors.json"
MYPYPATH=$PYTHONPATH python3 -m mypy --strict --cache-dir "$W/mypy" -p log_dli
MYPYPATH=$PYTHONPATH python3 -m mypy --strict --cache-dir "$W/mypy" "$T/check/check_more.py"
python3 "$T/check/check_more.py"
MYPYPATH=$PYTHONPATH python3 -m mypy --strict --cache-dir "$W/mypy" -p flags_dli
python3 "$T/check/check_flags.py"

# The examples of docs/dli-codegen.md, each on an empty store, print the same two lines.
printf 'SHOP 19.99\n2 5000.00\n' > "$W/example.expected"
restart
(cd "$W" && python3 "$T/check/example.py") | diff "$W/example.expected" -
restart
(cd "$W" && "${RUST_TARGET:-$W/rs-target}/debug/check" example) | diff "$W/example.expected" -

# A server of its own for the second language: both scenarios start on an empty store.
restart
"${RUST_TARGET:-$W/rs-target}/debug/check" "$T/vectors.json"

restart
node "$W/ts/dist/check.js" "$T/vectors.json"
node "$W/ts/dist/check_more.js"
node "$W/ts/dist/check_flags.js"
restart
(cd "$W" && node "$W/ts/dist/example.js") | diff "$W/example.expected" -
echo "examples: ok"
