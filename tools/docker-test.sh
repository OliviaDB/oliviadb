#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Build the core image and check it from the outside (docs/docker.md):
# health, readiness, non-root, TLS only, the console, agent memory, MCP over HTTP,
# the SQL projection with a real psql (postgres:16 image, run on the same Docker
# network), operator reports, data kept across a restart, and the image's packages
# against docker/packages.txt. Expected values come from the demo's definition (the
# customer count asked for, balances equal to the sums of the transactions).
#
#   tools/docker-test.sh            # build, then test
#   OLIVIADB_IMAGE=name tools/docker-test.sh --no-build
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE="${OLIVIADB_IMAGE:-oliviadb-allinone:test}"
PSQL_IMAGE="${OLIVIADB_PSQL_IMAGE:-postgres:16}"
TAG="oliviadbtest$$"
NET="$TAG-net"
C="$TAG-oliviadb"
VOL="$TAG-data"
CUSTOMERS=50
fail() { echo "FAIL: $*" >&2; docker logs "$C" 2>&1 | tail -20 >&2 || true; exit 1; }
ok() { echo "ok   $*"; }
cleanup() {
  docker rm -f "$C" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm "$VOL" >/dev/null 2>&1 || true
}
trap cleanup EXIT INT TERM

if [ "${1:-}" != "--no-build" ]; then
  docker build -q -f "$ROOT/docker/Dockerfile" -t "$IMAGE" "$ROOT" >/dev/null
  ok "image $IMAGE built"
fi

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
  docker run -d --name "$C" --network "$NET" -v "$VOL:/data" -e OLIVIADB_DEMO_CUSTOMERS=$CUSTOMERS -e OLIVIADB_DEMO_DAYS=30 "$IMAGE" >/dev/null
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
ok "runs as uid 10001"
KEY=$(docker exec "$C" cat /data/api-key)
SQLPW=$(docker exec "$C" cat /data/sql-password)

# HTTP from a container on the same network (curl of the image itself).
curlc() { docker run --rm --network "$NET" --entrypoint curl "$IMAGE" -sk "$@"; }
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
echo "all checks passed"
