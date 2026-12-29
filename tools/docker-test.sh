#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Build the core image and check it from the outside (docs/docker.md):
# health (the image's own probe, no curl in the image), readiness, non-root, TLS only, the console, agent memory, MCP over HTTP,
# the SQL projection with a real psql (postgres:16 image, run on the same Docker
# network), operator reports, data kept across a restart, and the image's packages
# against docker/packages.txt; its provenance labels (the commit built) and that it holds no
# setuid or setgid file; the container runs with the hardened flags of docs/docker.md
# (read-only root file system, no capabilities, no new privileges, Docker's default seccomp
# filter: the process's own /proc/self/status shows each); aggregate transaction
# limits and MCP data tools configured by the environment; a server whose embedder is
# behind a service (OLIVIADB_MODELS_BLOCK, against tools/models-mock.py in a python image,
# OLIVIADB_PYTHON_IMAGE); a DL/I program through the server's socket on an HDAM database whose
# randomizing module OLIVIADB_DLI_RANDOMIZERS registers (tools/docker-dli: the program, built
# with liboliviadb_dli in an image of its own, and its DBD and PSB), and the same server refused
# without the variable, naming the module. Expected values come from the demo's definition (the
# customer count asked for, balances equal to the sums of the transactions).
#
#   tools/docker-test.sh            # build, then test
#   OLIVIADB_IMAGE=name tools/docker-test.sh --no-build
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE="${OLIVIADB_IMAGE:-oliviadb-allinone:test}"
PSQL_IMAGE="${OLIVIADB_PSQL_IMAGE:-postgres:16}"
# The image holds no curl (its health check is `oliviadb-server --health`): HTTP checks come
# from a container of this image on the same network.
CURL_IMAGE="${OLIVIADB_CURL_IMAGE:-curlimages/curl:8.11.1}"
TAG="oliviadbtest$$"
NET="$TAG-net"
C="$TAG-oliviadb"
VOL="$TAG-data"
CUSTOMERS=50
fail() { echo "FAIL: $*" >&2; docker logs "$C" 2>&1 | tail -20 >&2 || true; exit 1; }
ok() { echo "ok   $*"; }
M="$TAG-models"
C2="$TAG-oliviadb-models"
VOL2="$TAG-data-models"
C3="$TAG-oliviadb-dli"
C4="$TAG-oliviadb-rotate"
VOL4="$TAG-data-rotate"
VOL3="$TAG-data-dli"
DLI_IMAGE="$TAG-dli-client"
cleanup() {
  docker rm -f "$C" "$C2" "$C3" "$C4" "$M" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm "$VOL" "$VOL2" "$VOL3" "$VOL4" >/dev/null 2>&1 || true
  docker rmi "$DLI_IMAGE" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

if [ "${1:-}" != "--no-build" ]; then
  REV="$(git -C "$ROOT" rev-parse HEAD)$(git -C "$ROOT" diff --quiet HEAD || echo -dirty)"
  docker build -q -f "$ROOT/docker/Dockerfile" --build-arg OLIVIADB_REVISION="$REV" -t "$IMAGE" "$ROOT" >/dev/null
  ok "image $IMAGE built"
  # Provenance: the labels name the commit built and the source repository.
  [ "$(docker inspect -f '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$IMAGE")" = "$REV" ] || fail "revision label is not $REV"
  [ "$(docker run --rm --entrypoint cat "$IMAGE" /etc/oliviadb-revision)" = "$REV" ] || fail "/etc/oliviadb-revision is not $REV"
  case "$(docker inspect -f '{{ index .Config.Labels "org.opencontainers.image.source" }}' "$IMAGE")" in
    https://github.com/*) ;; *) fail "no source label" ;;
  esac
  ok "labels: revision $REV, source"
sh "$ROOT/tools/image-notices.sh" "$IMAGE" || fail "licence texts missing"
  # The MCP Registry accepts the stdio image only when this label is the name in server.json
  # (modelcontextprotocol/registry, docs "Package types", Docker/OCI Images, Ownership Verification).
  docker build -q -f "$ROOT/docker/mcp.Dockerfile" --build-arg OLIVIADB_REVISION="$REV" -t "$IMAGE-mcp" "$ROOT" >/dev/null
  MCP_NAME=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["name"])' "$ROOT/server.json")
  [ "$(docker inspect -f '{{ index .Config.Labels "io.modelcontextprotocol.server.name" }}' "$IMAGE-mcp")" = "$MCP_NAME" ] ||
    fail "MCP server name label of the oliviadb-mcp image is not $MCP_NAME"
  docker rmi "$IMAGE-mcp" >/dev/null 2>&1 || true
  ok "label io.modelcontextprotocol.server.name = $MCP_NAME"
fi

# No tool for fetching or building in the image: no curl, wget, compilers, ssh.
for T in curl wget gcc cc make ssh scp nc; do
  docker run --rm --entrypoint sh "$IMAGE" -c "command -v $T" >/dev/null 2>&1 && fail "the image holds $T"
done
ok "the image holds no curl, wget, compiler or ssh"

# No setuid or setgid file anywhere in the image.
SUID=$(docker run --rm --entrypoint find "$IMAGE" / -xdev -type f -perm /6000 2>/dev/null || true)
[ -z "$SUID" ] || fail "setuid/setgid files: $SUID"
ok "no setuid or setgid files"

# No private key and no generated secret in the image (issue 700).
sh "$ROOT/tools/image-secret-scan.sh" "$IMAGE" || fail "the image holds a secret"

# The image's packages: Debian packages only from the reviewed list.
LIST=$(docker run --rm --entrypoint dpkg-query "$IMAGE" -W -f '${Package}\n' | sort)
grep -v '^#' "$ROOT/docker/packages.txt" | awk 'NF {print $1}' | sort > "${TMPDIR:-/tmp}/$TAG.allowed"
EXTRA=$(printf '%s\n' "$LIST" | comm -23 - "${TMPDIR:-/tmp}/$TAG.allowed")
rm -f "${TMPDIR:-/tmp}/$TAG.allowed"
[ -z "$EXTRA" ] || fail "packages not in docker/packages.txt: $EXTRA"
ok "packages: $(printf '%s\n' "$LIST" | wc -l | tr -d ' ') Debian packages, all listed"

docker network create "$NET" >/dev/null
docker volume create "$VOL" >/dev/null
start() {
  # The hardened run line of docs/docker.md: only /data (the volume) and /tmp are writable.
  docker run -d --name "$C" --network "$NET" -v "$VOL:/data" --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
    --cap-drop ALL --security-opt no-new-privileges --security-opt "seccomp=$ROOT/docker/seccomp-default.json" \
    -e OLIVIADB_DEMO_CUSTOMERS=$CUSTOMERS -e OLIVIADB_DEMO_DAYS=30 "$@" "$IMAGE" >/dev/null
  i=0
  until [ "$(docker inspect -f '{{.State.Health.Status}}' "$C")" = "healthy" ]; do
    i=$((i + 1)); [ $i -lt 120 ] || fail "not healthy after 120 s"
    [ "$(docker inspect -f '{{.State.Running}}' "$C")" = "true" ] || fail "container stopped"
    sleep 1
  done
}
start
ok "healthy (HEALTHCHECK on /readyz)"
[ "$(docker exec "$C" id -u)" = "10001" ] || fail "runs as root"
[ "$(docker exec "$C" id -g)" = "10001" ] || fail "runs with a group other than 10001"
ok "runs as uid and gid 10001"
# The hardened flags took effect (/proc/1/status of the server's own container): no effective
# or permitted capability, no_new_privs set, a seccomp filter active (Docker's default
# profile; mode 2 is filter mode, proc(5)), and a read-only root file system.
ST=$(docker exec "$C" cat /proc/1/status)
printf '%s\n' "$ST" | grep -Eq '^CapEff:[[:space:]]+0+$' || fail "capabilities left (CapEff): $(printf '%s\n' "$ST" | grep CapEff)"
printf '%s\n' "$ST" | grep -Eq '^CapPrm:[[:space:]]+0+$' || fail "capabilities left (CapPrm)"
printf '%s\n' "$ST" | grep -Eq '^NoNewPrivs:[[:space:]]+1$' || fail "no_new_privs is not set"
printf '%s\n' "$ST" | grep -Eq '^Seccomp:[[:space:]]+2$' || fail "no seccomp filter: $(printf '%s\n' "$ST" | grep Seccomp:)"
[ "$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$C")" = true ] || fail "root file system is writable"
docker exec "$C" sh -c ': > /usr/local/bin/x' 2>/dev/null && fail "wrote to the root file system"
docker exec "$C" sh -c ': > /data/x && rm /data/x' || fail "/data is not writable"
ok "no capabilities, no_new_privs, seccomp filter, read-only root file system"
# The health check is the image's own probe: it fails against a server that is not there.
docker exec "$C" oliviadb-server --health 127.0.0.1:1 2>/dev/null && fail "the health probe passed on a closed port"
docker exec "$C" oliviadb-server --health 127.0.0.1:8443 --tcp 127.0.0.1:5432 || fail "the health probe of the running server"
ok "oliviadb-server --health: ready on the API port and the SQL port, unhealthy on a closed port"
KEY=$(docker exec "$C" cat /data/api-key)
SQLPW=$(docker exec "$C" cat /data/sql-password)

# HTTP from a container on the same network (curl of $CURL_IMAGE).
curlc() { docker run --rm --network "$NET" --entrypoint curl "$CURL_IMAGE" -sk "$@"; }
[ "$(curlc -o /dev/null -w '%{http_code}' "https://$C:8443/healthz")" = "200" ] || fail "/healthz"
[ "$(curlc -o /dev/null -w '%{http_code}' "https://$C:8443/readyz")" = "200" ] || fail "/readyz"
curlc --max-time 5 -o /dev/null "http://$C:8443/healthz" && fail "plain HTTP answered"
ok "health and readiness over TLS; plain HTTP refused"
# The self-signed certificate of the first start is an end-entity certificate: a CA
# certificate (OpenSSL's req -x509 default) is refused as a server's by rustls-based clients.
docker exec "$C" openssl x509 -in /data/tls/server.pem -noout -ext basicConstraints | grep -q "CA:FALSE" ||
  fail "the generated certificate is not CA:FALSE"
docker exec "$C" openssl x509 -in /data/tls/server.pem -noout -ext extendedKeyUsage | grep -q "TLS Web Server Authentication" ||
  fail "the generated certificate is not for server authentication"
ok "the generated certificate is an end-entity certificate for server authentication"
curlc "https://$C:8443/console" | grep -q "OliviaDB" || fail "console page"
curlc -D - -o /dev/null "https://$C:8443/console" | grep -qi "content-security-policy" || fail "console policy"
ok "console page"
[ "$(curlc -o /dev/null -w '%{http_code}' -X POST "https://$C:8443/v1/memory/recall")" = "401" ] || fail "memory without a key"
curlc -H "authorization: Bearer $KEY" -H 'content-type: application/json' -H 'idempotency-key: docker-1' \
  -d '{"step_id": "docker-1", "thread": "t", "text": "Bob lives in Oslo.", "entities": ["Bob"], "facts": [{"entity": "Bob", "attr": "city", "value": "Oslo"}]}' \
  "https://$C:8443/v1/memory/remember" -o /dev/null -w '%{http_code}' | grep -q 200 || fail "remember"
curlc -H "authorization: Bearer $KEY" -H 'content-type: application/json' -d '{"query": "Bob city", "budget": 300}' \
  "https://$C:8443/v1/memory/recall" | grep -q 'Oslo' || fail "recall"
ok "agent memory: remember, recall"
MCP='{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}'
curlc -H "authorization: Bearer $KEY" -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
  -H 'mcp-protocol-version: 2026-07-28' -H 'mcp-method: tools/list' \
  -d "$MCP" "https://$C:8443/mcp" | grep -q 'memory_recall' || fail "MCP tools/list"
ok "MCP over HTTP"

# SQL with a real psql, TLS required.
psqlc() { docker run --rm --network "$NET" -e PGPASSWORD="$SQLPW" "$PSQL_IMAGE" psql "host=$C port=5432 user=oliviadb dbname=oliviadb sslmode=require" -At -c "$1"; }
# The SQL projection starts beside the network API: wait until it answers.
wait_sql() { i=0; until psqlc 'SELECT 1' >/dev/null 2>&1; do i=$((i + 1)); [ $i -lt 60 ] || fail "SQL projection not answering"; sleep 1; done; }
wait_sql
[ "$(psqlc 'SELECT count(*) FROM bankdb.cust')" = "$CUSTOMERS" ] || fail "SQL customer count"
BAD=$(psqlc "SELECT count(*) FROM bankdb.acct a JOIN (SELECT cust_custno, acct_acctno, sum(amtcents) AS s FROM bankdb.txn GROUP BY cust_custno, acct_acctno) t ON t.cust_custno = a.cust_custno AND t.acct_acctno = a.acctno WHERE t.s <> a.balcents")
[ "$BAD" = "0" ] || fail "SQL: $BAD accounts whose balance is not the sum of their transactions"
JOINED=$(psqlc "SELECT count(*) FROM bankdb.acct a JOIN (SELECT cust_custno, acct_acctno, sum(amtcents) AS s FROM bankdb.txn GROUP BY cust_custno, acct_acctno) t ON t.cust_custno = a.cust_custno AND t.acct_acctno = a.acctno")
[ "$JOINED" -ge "$CUSTOMERS" ] || fail "SQL: only $JOINED accounts joined with their transactions"
ok "SQL projection over TLS: $CUSTOMERS customers, $JOINED accounts, every balance the sum of its transactions"

# A restart keeps the data and the key; the demo is not generated again.
docker rm -f "$C" >/dev/null
start
wait_sql
curlc -H "authorization: Bearer $KEY" -H 'content-type: application/json' -d '{"query": "Bob city", "budget": 300}' \
  "https://$C:8443/v1/memory/recall" | grep -q 'Oslo' || fail "memory lost across a restart"
[ "$(psqlc 'SELECT count(*) FROM bankdb.cust')" = "$CUSTOMERS" ] || fail "SQL data lost across a restart"
ok "restart: same key, same memory and data"

# Run with a schema that grants aggregate writes but does not declare cross scope.
docker rm -f "$C" >/dev/null
start -e OLIVIADB_SQL=0 -e OLIVIADB_PRINCIPAL=app -v "$ROOT/tools/release-smoke/bank.olv:/bank.olv:ro" -e OLIVIADB_SCHEMA=/bank.olv \
  -e OLIVIADB_CROSS_TXN=0 -e OLIVIADB_MCP_DATA=0 \
  -e OLIVIADB_TXN_DEFAULT_RECORDS=2 -e OLIVIADB_TXN_MAX_RECORDS=3 -e OLIVIADB_TXN_MAX_BYTES=1
docker exec "$C" grep -q '"cross_txn": false' /data/server.json || fail "OLIVIADB_CROSS_TXN not in server.json"
docker exec "$C" grep -q '"txn_limits": {"default_records": 2, "max_records": 3, "max_bytes": 1}' /data/server.json ||
  fail "OLIVIADB_TXN_* not in server.json"
OUT=$(curlc -H "authorization: Bearer $KEY" -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
  -H 'mcp-protocol-version: 2026-07-28' -H 'mcp-method: tools/list' -d "$MCP" "https://$C:8443/mcp")
printf '%s' "$OUT" | grep -q 'memory_recall' || fail "memory tools missing with OLIVIADB_MCP_DATA=0"
if printf '%s' "$OUT" | grep -q 'aggregate_'; then fail "aggregate tools listed with OLIVIADB_MCP_DATA=0"; fi
# The HTTP write route still works, but even one insert buffers more than one byte.
OUT=$(curlc -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  -d '{"ops":[{"op":"insert","path":"Customer/C1","fields":{"name":"Ann","branch":"B1"}}]}' "https://$C:8443/v1/txn")
printf '%s' "$OUT" | grep -q '"status":413' || fail "aggregate transaction did not return 413: $OUT"
# The bound that stops it is the one of a running transaction, 16 times max_bytes, and the text names
# it (spec server-limits.md, "carries that bound").
printf '%s' "$OUT" | grep -q 'txn_limits.max_bytes of 1' || fail "aggregate transaction byte limit: $OUT"
ok "aggregate transaction limits and MCP data switch from the environment"

# Models behind a service (OLIVIADB_MODELS_BLOCK, docs/models.md "Your own models"): the
# server's container shares the network of a container running tools/models-mock.py (the
# OpenAI embeddings API's shape) on 127.0.0.1:4000, as a proxy on the same host would be; the
# server probes the embedder at start and asks it for the vectors of what is remembered.
PY_IMAGE="${OLIVIADB_PYTHON_IMAGE:-python:3.12-slim}"
docker run -d --name "$M" -v "$ROOT/tools/models-mock.py:/mock.py:ro" "$PY_IMAGE" python3 /mock.py 4000=64 >/dev/null
i=0
until docker logs "$M" 2>&1 | grep -q "models-mock: listening"; do
  i=$((i + 1)); [ $i -lt 60 ] || fail "the models stand-in did not start: $(docker logs "$M" 2>&1 | tail -5)"
  sleep 1
done
docker volume create "$VOL2" >/dev/null
# The built-in models are off: a block that leaves "reranker" out asks for the built-in one,
# whose weights the image does not hold (the server stops naming them).
BLOCK='{"guard": false, "masker": false, "reranker": false, "embedder": {"provider": "openai", "url": "http://127.0.0.1:4000/v1/embeddings", "model": "mock-embed", "dims": 64}}'
docker run -d --name "$C2" --network "container:$M" -v "$VOL2:/data" --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  --cap-drop ALL --security-opt no-new-privileges \
  -e OLIVIADB_DEMO_CUSTOMERS=5 -e OLIVIADB_DEMO_DAYS=3 -e OLIVIADB_MODELS_BLOCK="$BLOCK" "$IMAGE" >/dev/null
i=0
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$C2")" = "healthy" ]; do
  i=$((i + 1)); [ $i -lt 120 ] || { docker logs "$C2" 2>&1 | tail -20 >&2; fail "the server with OLIVIADB_MODELS_BLOCK is not healthy after 120 s"; }
  [ "$(docker inspect -f '{{.State.Running}}' "$C2")" = "true" ] || { docker logs "$C2" 2>&1 | tail -20 >&2; fail "the server with OLIVIADB_MODELS_BLOCK stopped"; }
  sleep 1
done
docker exec "$C2" grep -q '"provider": "openai"' /data/server.json || fail "OLIVIADB_MODELS_BLOCK not in server.json"
KEY2=$(docker exec "$C2" cat /data/api-key)
BEFORE=$(docker logs "$M" 2>&1 | grep -c embeddings || true)
docker run --rm --network "container:$C2" --entrypoint curl "$CURL_IMAGE" -sk -H "authorization: Bearer $KEY2" -H 'content-type: application/json' \
  -d '{"step_id": "m-1", "thread": "t", "text": "Ann lives in Bergen.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "city", "value": "Bergen"}]}' \
  https://127.0.0.1:8443/v1/memory/remember -o /dev/null -w '%{http_code}' | grep -q 200 || fail "remember with the embedder behind a service"
docker run --rm --network "container:$C2" --entrypoint curl "$CURL_IMAGE" -sk -H "authorization: Bearer $KEY2" -H 'content-type: application/json' -d '{"query": "Ann city", "budget": 300}' \
  https://127.0.0.1:8443/v1/memory/recall | grep -q Bergen || fail "recall with the embedder behind a service"
AFTER=$(docker logs "$M" 2>&1 | grep -c embeddings || true)
[ "$AFTER" -gt "$BEFORE" ] || fail "the embedder behind the service was not asked (requests $BEFORE then $AFTER)"
ok "OLIVIADB_MODELS_BLOCK: the embedder behind a service probed at start and asked for vectors ($((AFTER - BEFORE)) requests)"
docker rm -f "$C2" >/dev/null
# The block and the built-in models' directory together: refused at start, naming both.
OUT=$(docker run --rm -e OLIVIADB_MODELS_BLOCK="$BLOCK" -e OLIVIADB_MODELS=/models "$IMAGE" 2>&1) && fail "OLIVIADB_MODELS_BLOCK with OLIVIADB_MODELS started"
printf '%s' "$OUT" | grep -q "OLIVIADB_MODELS_BLOCK and OLIVIADB_MODELS: give one" || fail "no message naming both: $OUT"
ok "OLIVIADB_MODELS_BLOCK with OLIVIADB_MODELS refused"

# DL/I programs through the server (docs/dli-quickstart.md, "Run the program through a
# server"), with an HDAM database (tools/docker-dli/lib/hdb.dbd, RMNAME=DFSHDC40) whose
# randomizing module the installation names: OLIVIADB_DLI_RANDOMIZERS. The program is C on
# liboliviadb_dli in client mode, in a container sharing the server's volume for its socket.
docker build -q -f "$ROOT/tools/docker-dli/Dockerfile" -t "$DLI_IMAGE" "$ROOT" >/dev/null || fail "the DL/I client image did not build"
docker volume create "$VOL3" >/dev/null
dli_server() {
  docker run -d --name "$C3" -v "$VOL3:/data" -v "$ROOT/tools/docker-dli:/dli:ro" --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
    --cap-drop ALL --security-opt no-new-privileges -e OLIVIADB_DEMO_CUSTOMERS=5 -e OLIVIADB_DEMO_DAYS=3 -e OLIVIADB_NATIVE=1 \
    -e OLIVIADB_DLI_STORE=/data/dli -e OLIVIADB_DLI_LIBRARY=/dli/lib -e OLIVIADB_DLI_PSB=/dli/view.psb \
    -e OLIVIADB_DLI_PROGRAMS=HPSB -e OLIVIADB_DLI_SOCKET=/data/dli.sock -e OLIVIADB_DLI_RUNTIME=ascii-le "$@" "$IMAGE" >/dev/null
}
# Without the variable the module is registered nowhere: the server stops, naming it.
dli_server
i=0
while [ "$(docker inspect -f '{{.State.Running}}' "$C3")" = "true" ]; do
  i=$((i + 1)); [ $i -lt 120 ] || fail "the DL/I server without OLIVIADB_DLI_RANDOMIZERS still runs after 120 s"
  sleep 1
done
docker logs "$C3" 2>&1 | grep -q "randomizing module DFSHDC40 is not registered" ||
  { docker logs "$C3" 2>&1 | tail -10 >&2; fail "the DL/I server stopped without naming the module"; }
docker rm -f "$C3" >/dev/null
ok "OLIVIADB_DLI_RANDOMIZERS unset: an HDAM database whose module is not registered stops the server, naming DFSHDC40"
# A malformed entry is refused at start.
OUT=$(docker run --rm -e OLIVIADB_DEMO=0 -e OLIVIADB_DLI_STORE=/data/dli -e OLIVIADB_DLI_LIBRARY=/dli/lib -e OLIVIADB_DLI_PSB=/dli/view.psb \
  -e OLIVIADB_DLI_RANDOMIZERS=DFSHDC40 "$IMAGE" 2>&1) && fail "OLIVIADB_DLI_RANDOMIZERS=DFSHDC40 started"
printf '%s' "$OUT" | grep -q "OLIVIADB_DLI_RANDOMIZERS: 'DFSHDC40' is not MODULE=" || fail "no message for a malformed entry: $OUT"
ok "OLIVIADB_DLI_RANDOMIZERS: an entry without a value refused"
# The values the Kubernetes page gives for these files, rendered through the chart (needs helm).
python3 "$ROOT/tools/kubernetes_dli_page.py" "$IMAGE" || fail "docs/kubernetes.md, Files for DL/I"
dli_server -e OLIVIADB_DLI_RANDOMIZERS=DFSHDC40=OLVHASH1
i=0
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$C3")" = "healthy" ]; do
  i=$((i + 1)); [ $i -lt 120 ] || { docker logs "$C3" 2>&1 | tail -20 >&2; fail "the DL/I server is not healthy after 120 s"; }
  [ "$(docker inspect -f '{{.State.Running}}' "$C3")" = "true" ] || { docker logs "$C3" 2>&1 | tail -20 >&2; fail "the DL/I server stopped"; }
  sleep 1
done
docker exec "$C3" grep -q '"randomizers": {"DFSHDC40": "OLVHASH1"}' /data/server.json || fail "OLIVIADB_DLI_RANDOMIZERS not in server.json"
KEY3=$(docker exec "$C3" cat /data/api-key)
dli_program() {
  docker run --rm -v "$VOL3:/data" -v "$ROOT/tools/docker-dli:/dli:ro" -e OLIVIADB_DLI_SERVER=unix:/data/dli.sock \
    -e OLIVIADB_DLI_KEY="$KEY3" "$DLI_IMAGE" /dli/lib 2>&1
}
OUT=$(dli_program) || fail "the DL/I program failed: $OUT"
# Three inserts with a blank status, the GU's root, all three roots by GN, then GB.
[ "$(printf '%s\n' "$OUT" | grep -cE '^ISRT K00[123]   $')" = 3 ] || fail "the inserts: $OUT"
printf '%s\n' "$OUT" | grep -q '^GU      K002BETA    $' || fail "the GU: $OUT"
[ "$(printf '%s\n' "$OUT" | grep '^ROOT ' | sort | tr '\n' ' ')" = "ROOT K001ALPHA    ROOT K002BETA     ROOT K003GAMMA    " ] || fail "the roots: $OUT"
printf '%s\n' "$OUT" | grep -q '^GN   GB$' || fail "the end of the database: $OUT"
# The data is the server's: a second run finds the roots there (II on each insert).
OUT=$(dli_program) || fail "the second DL/I run failed: $OUT"
[ "$(printf '%s\n' "$OUT" | grep -cE '^ISRT K00[123] II$')" = 3 ] || fail "the second run's inserts: $OUT"
ok "DL/I program through the server's socket: HDAM roots placed by OLVHASH1 as OLIVIADB_DLI_RANDOMIZERS registers it, kept in the server"
# The offline check reads those roots with the module the server used, and without it says which
# database it could not read and why (OliviaDB/oliviadb#1174).
dli_check() {
  docker run --rm -v "$VOL3:/data" -v "$ROOT/tools/docker-dli:/dli:ro" "$@" "$IMAGE" oliviadb check --store /data/dli --lib /dli/lib --online --ascii 2>&1
}
OUT=$(dli_check -e OLIVIADB_DLI_RANDOMIZERS=DFSHDC40=OLVHASH1) || fail "oliviadb check of the DL/I store: $OUT"
printf '%s\n' "$OUT" | grep -q 'result: clean' || fail "oliviadb check of the DL/I store is not clean: $OUT"
CODE=0; OUT=$(dli_check) || CODE=$?
[ "$CODE" = 3 ] || fail "oliviadb check without the randomizing module: exit $CODE, not 3: $OUT"
printf '%s\n' "$OUT" | grep -q 'database-unusable store [0-9]* HDB:' || fail "oliviadb check without the module does not name database HDB: $OUT"
printf '%s\n' "$OUT" | grep -q 'DFSHDC40 is not registered' || fail "oliviadb check without the module does not name DFSHDC40: $OUT"
ok "oliviadb check: a store with HDAM roots is clean with the module, database-unusable without it"
# API keys of two tenants (docs/docker.md "DL/I and API keys of several tenants"): with
# OLIVIADB_DLI_TENANT=acme the key of acme reads the view and the key of globex gets 403.
# The same server and data, with an identity file in the volume instead of the generated key.
docker rm -f "$C3" >/dev/null
hash() { docker run --rm --entrypoint oliviadb-server "$IMAGE" --hash-key "$1"; }
ACME=acme-key-0123456789abcdef
GLOBEX=globex-key-0123456789abcdef
printf '{"api_keys": [{"sha256": "%s", "tenant": "acme", "principal": "operator", "profiles": ["read"]}, {"sha256": "%s", "tenant": "globex", "principal": "operator", "profiles": ["read"]}]}' \
  "$(hash "$ACME")" "$(hash "$GLOBEX")" |
  docker run --rm -i -v "$VOL3:/data" --entrypoint sh "$IMAGE" -c 'cat > /data/two-tenants.json'
dli_server -e OLIVIADB_DLI_RANDOMIZERS=DFSHDC40=OLVHASH1 -e OLIVIADB_AUTH=external \
  -e OLIVIADB_AUTH_FILE=/data/two-tenants.json -e OLIVIADB_DLI_TENANT=acme
i=0
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$C3")" = "healthy" ]; do
  i=$((i + 1)); [ $i -lt 120 ] || { docker logs "$C3" 2>&1 | tail -20 >&2; fail "the DL/I server with two tenants is not healthy after 120 s"; }
  [ "$(docker inspect -f '{{.State.Running}}' "$C3")" = "true" ] || { docker logs "$C3" 2>&1 | tail -20 >&2; fail "the DL/I server with two tenants stopped"; }
  sleep 1
done
dli_read() { # key: the root K002, status last
  docker run --rm --network "container:$C3" "$CURL_IMAGE" -sk -H "authorization: Bearer $1" -w ' %{http_code}' \
    https://127.0.0.1:8443/v1/dli/HDB/ROOT/K002
}
OUT=$(dli_read "$ACME")
case "$OUT" in *'"RK":"K002"'*" 200") ;; *) fail "the key of the tenant named did not read the root: $OUT" ;; esac
OUT=$(dli_read "$GLOBEX")
case "$OUT" in *'"RK"'*) fail "the key of another tenant read the root: $OUT" ;; *" 403") ;; *) fail "the key of another tenant: $OUT" ;; esac
ok "OLIVIADB_DLI_TENANT: the view reads for the tenant named (200), 403 for another"

# API keys replaced and revoked without a restart (docs/docker.md "Your own configuration",
# docs/operations.md "Rotate keys"): the server runs on a configuration of its own in the
# volume; the file changes; SIGHUP (docker kill --signal=HUP, forwarded by tini) makes it read
# the keys again. Only the keys change: the container, the process and its data stay.
docker volume create "$VOL4" >/dev/null
rotate_conf() { # id key: the configuration with that one key
  printf '{"dir": "/data/state", "listen": "127.0.0.1:8443", "api_keys": [{"id": "%s", "sha256": "%s", "tenant": "acme", "principal": "app", "profiles": ["read", "memory"]}]}' \
    "$1" "$(hash "$2")" | docker run --rm -i -v "$VOL4:/data" --entrypoint sh "$IMAGE" -c 'cat > /data/server.json'
}
rotate_conf key-2026-q3 old-secret-key
docker run -d --name "$C4" -v "$VOL4:/data" --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  --cap-drop ALL --security-opt no-new-privileges --entrypoint /usr/bin/tini "$IMAGE" -- oliviadb-server --config /data/server.json >/dev/null
rotc() { docker run --rm --network "container:$C4" --entrypoint curl "$CURL_IMAGE" -s -o /dev/null -w '%{http_code}' -X POST \
  -H "authorization: Bearer $1" -H 'content-type: application/json' -d '{"query": "x"}' http://127.0.0.1:8443/v1/memory/recall; }
i=0
until [ "$(rotc old-secret-key 2>/dev/null)" = 200 ]; do
  i=$((i + 1)); [ $i -lt 60 ] || { docker logs "$C4" 2>&1 | tail -10 >&2; fail "the server on its own configuration did not answer"; }
  sleep 1
done
[ "$(rotc new-secret-key)" = 401 ] || fail "the new key was accepted before it was configured"
STARTED=$(docker inspect -f '{{.State.StartedAt}}' "$C4")
rotate_conf key-2026-q4 new-secret-key
docker kill --signal=HUP "$C4" >/dev/null
i=0
until [ "$(rotc new-secret-key)" = 200 ] && [ "$(rotc old-secret-key)" = 401 ]; do
  i=$((i + 1)); [ $i -lt 30 ] || { docker logs "$C4" 2>&1 | tail -10 >&2; fail "SIGHUP did not replace the key"; }
  sleep 1
done
[ "$(docker inspect -f '{{.State.StartedAt}}' "$C4")" = "$STARTED" ] || fail "the container restarted"
docker logs "$C4" 2>&1 | grep -q 'reload of the API keys (SIGHUP): 1 keys, added \["key-2026-q4"\], removed \["key-2026-q3"\]' || fail "the reload is not in the log"
if docker logs "$C4" 2>&1 | grep -q -e old-secret-key -e new-secret-key; then fail "a key reached the log"; fi
ok "SIGHUP: the key replaced and the old one revoked in a running container, by id in the log"
echo "all checks passed"
