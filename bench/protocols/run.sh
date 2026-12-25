#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# Every protocol of one OliviaDB server, the same logical operations on the same data, with
# durability on (README.md). One server process on this host, its listeners on loopback
# with TLS; the load generator on the same host; the server's CPU per operation from its
# process CPU time.
#
#   bench/protocols/run.sh                          # everything (about 25 minutes)
#   SECONDS_EACH=5 CUSTOMERS=2000 bench/protocols/run.sh   # a short trial
#   ONLY="native mcp" bench/protocols/run.sh        # some groups only
#   WORKLOADS="payment counter" bench/protocols/run.sh   # some workloads only (state-get needs state-put)
#
# Groups, in this order (the project's order of protocols): native, mcp (the two primary
# protocols), dli (DL/I programs through the server over TCP and the Unix socket), sql (the
# SQL projection over the PostgreSQL protocol, both schema kinds), http, redis, mem0. Results: bench/protocols/results/<date>.jsonl (one JSON object per run, the
# group in "group"), the environment in <date>.env; table.py prints the table.
set -euo pipefail
cd "$(dirname "$0")"
ROOT=$(cd ../.. && pwd)
OUT=${OUT:-results/$(date +%Y%m%d-%H%M%S)}
mkdir -p results
CONC=${CONCURRENCY:-16}
SECS=${SECONDS_EACH:-20}
CUST=${CUSTOMERS:-10000}
ONLY=${ONLY:-"native mcp dli sql http redis mem0"}
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
BIN=$TARGET/release
if [ -z "${NO_BUILD:-}" ]; then
  (cd "$ROOT" && cargo build --release -p oliviadb-server -p oliviadb-bench)
fi
# The server's directory: a fresh store every run. The Unix socket path must be short.
W=${WORK:-$(mktemp -d)}
SOCK=$(mktemp -u /tmp/olv-proto-XXXXXX).sock
mkdir -p "$W/tls"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 30 -subj /CN=localhost \
  -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" -addext "basicConstraints=critical,CA:FALSE" \
  -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=serverAuth" -keyout "$W/tls/server.key" -out "$W/tls/server.pem" 2>/dev/null
ADMIN=""; [ -z "${STATS:-}" ] || ADMIN=', "admin"'   # STATS=1: the key may read the admin statistics
KEY=bench-only-key-0123456789   # a benchmark-only value
DIGEST=$(printf %s "$KEY" | { sha256sum 2>/dev/null || shasum -a 256; } | cut -d' ' -f1)
cat > "$W/server.json" <<JSON
{"listen": "127.0.0.1:${HTTP_PORT:-58443}", "dir": "state", "schema": "$ROOT/bench/bench.olv",
 "native_listen": "127.0.0.1:${NATIVE_PORT:-57655}", "resp_listen": "127.0.0.1:${REDIS_PORT:-56380}", "cache_mb": 512,
 "dli": {"store": "dli", "library": "$ROOT/bench/dli-jdbc/lib", "runtime": "ascii-le",
         "programs": {"grants": {"bench": ["BANKPSB"]}, "unix": "$SOCK"}},
 "sql": {"listen": "127.0.0.1:${SQL_PORT:-55433}",
         "users": [{"name": "bench", "password": "plain:$KEY", "tenant": "bench", "principal": "bench", "scan_rows": ${SQL_SCAN_ROWS:-100000}},
                   {"name": "bench-dli", "password": "plain:$KEY", "psb": "$ROOT/bench/protocols/BANKVIEW.psb", "scan_rows": ${SQL_SCAN_ROWS:-100000}}]},
 "http_limits": {"requests_per_second_per_address": 0, "requests_per_second_per_caller": 0},
 "tls": {"cert": "tls/server.pem", "key": "tls/server.key"},
 "api_keys": [{"sha256": "$DIGEST", "tenant": "bench", "principal": "bench", "profiles": ["read", "memory"$ADMIN]}]}
JSON
(cd "$W" && exec ${SERVER_WRAP:-} "$BIN/oliviadb-server" --config "$W/server.json" > "$W/server.log" 2>&1) &
PID=$!
# SERVER_WRAP="samply record --save-only -o FILE": the server runs under the profiler; it ends with SIGINT so that the profile is written.
trap '[ -z "${SERVER_WRAP:-}" ] || kill -INT $SPID 2>/dev/null; [ -n "${SERVER_WRAP:-}" ] || kill $PID 2>/dev/null; wait $PID 2>/dev/null; rm -f "$SOCK"' EXIT
for _ in $(seq 100); do grep -q "listening on" "$W/server.log" 2>/dev/null && break; sleep 0.2; done
SPID=$(pgrep -P $PID oliviadb-server || echo $PID)
{
  echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "host: $(uname -srm); $(sysctl -n machdep.cpu.brand_string 2>/dev/null || grep -m1 'model name' /proc/cpuinfo)"
  echo "oliviadb: checkout $(git -C "$ROOT" rev-parse --short HEAD), release build, one process; durability on (writes acknowledged after the log sync)"
  echo "size: $CUST customers (HTTP-loaded native aggregates), $CUST DL/I customers (BANKDB); concurrency $CONC; $SECS s per run"
  echo "load before: $(uptime | sed 's/.*load average[s]*: //')"
} > "$OUT.env"
cat "$OUT.env"
A=(--olivia "127.0.0.1:${HTTP_PORT:-58443}" --native "127.0.0.1:${NATIVE_PORT:-57655}" --redis "127.0.0.1:${REDIS_PORT:-56380}"
   --ca "$W/tls/server.pem" --key "$KEY" --customers "$CUST" --sql "127.0.0.1:${SQL_PORT:-55433}")
DLI="127.0.0.1:${NATIVE_PORT:-57655}"
# STATS=1: the server's counters (oliviadb_core::srvcount, admin stats section dli_server) before and
# after each run, as the difference, in $OUT.stats.jsonl (group commit: writes per sync, time in sync).
stats() {
  local now
  now=$(curl -s --cacert "$W/tls/server.pem" -H "Authorization: Bearer $KEY" "https://localhost:${HTTP_PORT:-58443}/v1/admin/stats" | python3 -I -c 'import json,sys; print(json.dumps(json.load(sys.stdin).get("dli_server",{})))')
  if [ "$1" = before ]; then STATS_BEFORE=$now; return; fi
  python3 -I -c 'import json,sys; b=json.loads(sys.argv[1]); a=json.loads(sys.argv[2]); d={k:a[k]-b.get(k,0) for k in a}; d["group"]=sys.argv[3]; d["workload"]=sys.argv[4]; print(json.dumps(d))' "$STATS_BEFORE" "$now" "$2" "$3" >> "$OUT.stats.jsonl"
}
# group target workloads...: closed loops at $CONC for $SECS s, the server's CPU per op.
run() {
  local g=$1 t=$2; shift 2
  for w in "$@"; do
    # WORKLOADS="payment counter": only these (a subset of every group's list).
    if [ -n "${WORKLOADS:-}" ]; then case " $WORKLOADS " in *" $w "*) ;; *) continue ;; esac; fi
    q=$(../quiet.sh)   # waits for a quiet machine; recorded with the load
    echo "{\"group\":\"$g\",\"target\":\"$t\",\"workload\":\"$w\",\"host_load\":\"$(uptime | sed 's/.*load average[s]*: //')\",\"quiet\":\"$q\"}" >> "$OUT.load.jsonl"
    [ -n "${STATS:-}" ] && stats before
    # SAMPLE=1: macOS `sample` of the server for 6 s in the middle of the run, in $OUT.<workload>.sample.txt
    if [ -n "${SAMPLE:-}" ]; then (sleep 2; sample "$SPID" ${SAMPLE_SECS:-6} -file "$OUT.$w.sample.txt" >/dev/null 2>&1) & fi
    "$BIN/oliviadb-bench" run --target "$t" --workload "$w" --concurrency "$CONC" --seconds "$SECS" --server-pid "$SPID" "${A[@]}" --dli "$DLI" --out /dev/null \
      | python3 -I -c 'import json,sys; g=sys.argv[1]
for l in sys.stdin:
    if l.startswith("{"):
        v=json.loads(l); v["group"]=g; print(json.dumps(v))' "$g" >> "$OUT.jsonl"
    [ -n "${STATS:-}" ] && stats after "$g" "$w"
    tail -1 "$OUT.jsonl" | cut -c1-160
  done
}
has() { case " $ONLY " in *" $1 "*) return 0 ;; esac; return 1; }
# The data: the bank over HTTP (native aggregates, every protocol but DL/I reads them) and
# the DL/I bank database through the DL/I server.
"$BIN/oliviadb-bench" load --target olivia "${A[@]}" --episodes "${EPISODES:-500}" --concurrency 16
if has dli || has sql; then "$BIN/oliviadb-bench" load --target olivia-dli "${A[@]}" --dli "$DLI" --episodes 0 --concurrency 16; fi
# Agent state read by state-get: written first by state-put (keys s0..s99).
if has native; then run native olivia-native get page lookup write payment; fi
if has mcp; then run mcp olivia-mcp get page lookup state-put state-get counter remember recall; fi
if has dli; then
  run dli-tcp olivia-dli get page write txn
  DLI="unix:$SOCK" run dli-unix olivia-dli get page write txn
fi
if has sql; then
  run sql olivia-sql get page lookup
  run sql-dli olivia-sql-dli get page
fi
if has http; then run http olivia get page lookup write payment state-put state-get counter remember recall; fi
if has redis; then run redis olivia-redis get write payment; fi
if has mem0; then run mem0 olivia mem0-add mem0-search; fi
echo "load after: $(uptime | sed 's/.*load average[s]*: //')" >> "$OUT.env"
python3 -I table.py "$OUT.jsonl"
