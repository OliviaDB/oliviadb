#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Elle checks of transactions across records (spec/schema.md 6.2; docs/multi-raft.md for the
# distributed engine's runs): a one-node server built from this checkout, the workload
# (tools/elle/workload.py) for list-append and rw-register over 1 to 4 records per
# transaction, and elle-cli (fetched at its pinned release, tools/elle/fetch-elle.sh) checking
# each history for :serializable and :strict-serializable. Exit status 0 only when every
# history is valid.
#
#   tools/elle/run.sh              # the checks
#   tools/elle/run.sh --mutation   # the proof that the setup finds anomalies: the server built
#                                  # with tools/elle/mutation.patch (the validation of reads
#                                  # skipped for the records after the first); Elle must find
#                                  # every history invalid, else this fails
#
# Needs Java 21 or later for elle-cli ($JAVA, else $JAVA_HOME_21_X64/bin/java, else java),
# python3, curl, unzip. Not part of check.sh (which stays JVM-free); the nightly workflow runs
# both. OLIVIADB_TARGET: the cargo target directory (default target/). ELLE_TXNS, ELLE_CLIENTS,
# ELLE_KEYS size the run.
set -eu
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"
mode=check
[ "${1:-}" = "--mutation" ] && mode=mutation
T=${OLIVIADB_TARGET:-$ROOT/target}
JAVA=${JAVA:-${JAVA_HOME_21_X64:+$JAVA_HOME_21_X64/bin/java}}
JAVA=${JAVA:-java}
JAR=$(sh tools/elle/fetch-elle.sh)
work=$(mktemp -d)
pid=
cleanup() {
  [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  if [ "$mode" = mutation ]; then git apply -R tools/elle/mutation.patch 2>/dev/null || true; fi
  rm -rf "$work"
}
trap cleanup EXIT INT TERM
if [ "$mode" = mutation ]; then
  git apply tools/elle/mutation.patch
fi
cargo build -q --release --locked -p oliviadb-server --target-dir "$T"
key=$(python3 -c 'import secrets; print(secrets.token_hex(24))')
hash=$("$T/release/oliviadb-server" --hash-key "$key")
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
cp tools/elle/elle.olv "$work/elle.olv"
cat > "$work/config.json" <<EOF2
{"listen": "127.0.0.1:$port", "dir": "$work/data", "schema": "elle.olv",
 "api_keys": [{"sha256": "$hash", "tenant": "elle", "principal": "elle", "profiles": ["read", "memory"]}]}
EOF2
"$T/release/oliviadb-server" --config "$work/config.json" > "$work/server.log" 2>&1 &
pid=$!
# Ready when /readyz answers; at most 60 s.
i=0
until curl -fsS "http://127.0.0.1:$port/readyz" >/dev/null 2>&1; do
  i=$((i + 1))
  if [ $i -gt 600 ] || ! kill -0 "$pid" 2>/dev/null; then
    cat "$work/server.log" >&2
    echo "elle: the server did not become ready" >&2
    exit 1
  fi
  sleep 0.1
done
bad=0
base=0
for model in list-append rw-register; do
  h="$work/$model.edn"
  python3 tools/elle/workload.py --url "http://127.0.0.1:$port" --key "$key" --model "$model" \
    --clients "${ELLE_CLIENTS:-16}" --txns "${ELLE_TXNS:-3000}" --keys "${ELLE_KEYS:-12}" --base "$base" --out "$h"
  base=$((base + 1000))
  for cm in serializable strict-serializable; do
    # elle-cli's JSON analysis: "valid?" and "anomaly-types" (its exit status is 1 when invalid).
    "$JAVA" -jar "$JAR" --model "$model" --consistency-models "$cm" \
      --anomalies G0,G1a,G1b,G1c,G-single,G2-item,lost-update,incompatible-order --output json "$h" > "$work/a.json" 2> "$work/a.err" || true
    verdict=$(python3 -c 'import json,sys
t=open(sys.argv[1]).read(); i=t.find("{")
try: a=json.loads(t[i:t.rindex("}")+1]) if i >= 0 else {}
except ValueError: a={}
v=a.get("valid?"); print({True: "true", False: "false"}.get(v, str(v) if v is not None else "none"), " ".join(a.get("anomaly-types", [])))' "$work/a.json")
    echo "elle $model :$cm: $verdict"
    case "$verdict" in
      "true "*|true) valid=1 ;;
      *) valid=0 ;;
    esac
    if [ "$mode" = check ] && [ $valid = 0 ]; then
      head -c 4000 "$work/a.json" >&2; cat "$work/a.err" >&2
      bad=1
    fi
    # The mutation proof: every history of the mutated server must be found invalid.
    if [ "$mode" = mutation ] && [ "${verdict%% *}" != false ]; then
      echo "elle: the mutated server's $model history was not found invalid for :$cm" >&2
      bad=1
    fi
  done
  if [ -n "${ELLE_KEEP:-}" ]; then mkdir -p "$ELLE_KEEP" && cp "$h" "$ELLE_KEEP/$mode-$model.edn"; fi
done
exit $bad
