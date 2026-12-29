#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Start of the core image (docs/docker.md). Everything lives under /data:
#   /data/demo        the demo bank (generated at the first start unless OLIVIADB_DEMO=0)
#   /data/tls         server.pem and server.key (self-signed at the first start unless
#                     mounted: mount your own certificate and key there)
#   /data/state       agent memory and its master key
#   /data/api-key     the generated API key (when OLIVIADB_API_KEY is not given): scopes
#                     read and write, no admin
#   /data/admin-key   the operator key (scopes read and admin), only with
#                     OLIVIADB_ADMIN_KEY=1 or a key given in OLIVIADB_ADMIN_KEY
#   /data/sql-password the generated SQL password (when OLIVIADB_SQL_PASSWORD is not given)
#   /data/server.json the network API's configuration, written from the environment at each start
#   /data/sql.json    the SQL projection's configuration, written when it runs separately
set -eu
umask 077
D=/data

# Arguments after the image name (issue 1150): one of the image's programs runs in place of the
# start from the variables; anything else is refused and not ignored.
case "${1:-}" in
  ""|--health) ;;
  oliviadb|oliviadb-server|oliviadb-sql-server|oliviadb-mcp) exec "$@" ;;
  *) echo "oliviadb-entrypoint: unknown argument '$1': give no argument (the variables configure the server) or a program of the image: oliviadb, oliviadb-server, oliviadb-sql-server, oliviadb-mcp" >&2; exit 2 ;;
esac

# A value a variable does not take is refused here, naming the variable (issue 915): taken as
# "off" or as the default, the setting would silently not apply.
refuse() { echo "$1" >&2; exit 2; }
one_of() { # variable, value, accepted words...
  _n=$1 _x=$2
  shift 2
  [ -n "$_x" ] || return 0
  for _w in "$@"; do [ "$_x" != "$_w" ] || return 0; done
  refuse "$_n: expected $(echo "$*" | sed 's/ / or /g'), not '$_x'"
}
whole() { # variable, value, smallest, largest
  [ -n "$2" ] || return 0
  case "$2" in *[!0-9]*) ;; *) [ ${#2} -le 18 ] && [ "$2" -ge "$3" ] && [ "$2" -le "$4" ] && return 0 ;; esac
  refuse "$1: a whole number, $3 to $4, not '$2'"
}
# Strings are written into server.json and sql.json between quotes: a quote, a backslash or a
# control character in one would change the configuration, so it is refused.
# (OLIVIADB_MODELS_BLOCK is JSON by definition.)
for _v in OLIVIADB_TENANT OLIVIADB_PRINCIPAL OLIVIADB_ADMIN_PRINCIPAL OLIVIADB_SCHEMA OLIVIADB_SQL_USER \
  OLIVIADB_REPLICA OLIVIADB_LIBRARY OLIVIADB_AGENT_PSB OLIVIADB_DLI_STORE OLIVIADB_DLI_LIBRARY \
  OLIVIADB_DLI_PSB OLIVIADB_DLI_PROGRAMS OLIVIADB_DLI_TENANT OLIVIADB_DLI_SOCKET OLIVIADB_DLI_DATABASES \
  OLIVIADB_DLI_RANDOMIZERS OLIVIADB_MODELS OLIVIADB_AUDIT_LOG; do
  eval "_x=\${$_v:-}"
  case "$_x" in *[\"\\]*|*[[:cntrl:]]*) refuse "$_v: a quote, a backslash and control characters are not accepted" ;; esac
done
one_of OLIVIADB_NATIVE "${OLIVIADB_NATIVE:-}" 1 0
one_of OLIVIADB_AUDIT_FAIL "${OLIVIADB_AUDIT_FAIL:-}" open closed
[ "${OLIVIADB_AUDIT_FAIL:-}" != closed ] || [ -n "${OLIVIADB_AUDIT_LOG:-}" ] ||
  refuse "OLIVIADB_AUDIT_FAIL=closed needs OLIVIADB_AUDIT_LOG (stdout or a file)"
one_of OLIVIADB_DEMO "${OLIVIADB_DEMO:-}" 1 0
one_of OLIVIADB_UPGRADE_FORMAT "${OLIVIADB_UPGRADE_FORMAT:-}" 1 0
case "${OLIVIADB_HTTP_LIMITS:-}" in
  ""|0|1|[Oo][Ff][Ff]) ;; # "off" in any case, as the words of OLIVIADB_ADMIN_KEY
  *) refuse "OLIVIADB_HTTP_LIMITS: expected off or 0 or 1, not '$OLIVIADB_HTTP_LIMITS'" ;;
esac
one_of OLIVIADB_DLI_RUNTIME "${OLIVIADB_DLI_RUNTIME:-}" ebcdic ascii-be ascii-le
one_of OLIVIADB_MODELS_EMBEDDER "${OLIVIADB_MODELS_EMBEDDER:-}" bge-small-en-v1.5 all-MiniLM-L6-v2 lexical
one_of OLIVIADB_MODELS_RERANKER "${OLIVIADB_MODELS_RERANKER:-}" 1 0
one_of OLIVIADB_MODELS_GUARD "${OLIVIADB_MODELS_GUARD:-}" 1 0
one_of OLIVIADB_MODELS_MASKER "${OLIVIADB_MODELS_MASKER:-}" 1 0
# Any other value is the operator key itself: a word meant as a switch must not become one, in
# any spelling. A word for "no" is no operator key; a word for "yes" is refused.
ADMIN_WORD=$(printf %s "${OLIVIADB_ADMIN_KEY:-}" | tr '[:upper:]' '[:lower:]')
case "$ADMIN_WORD" in
  true|yes|on) refuse "OLIVIADB_ADMIN_KEY: 1 (make a key), 0 (none) or the key itself, not '$OLIVIADB_ADMIN_KEY'" ;;
esac
whole OLIVIADB_CACHE_MB "${OLIVIADB_CACHE_MB:-}" 1 1048576
whole OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS "${OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS:-}" 0 4294967295
whole OLIVIADB_MEMTABLE_MB "${OLIVIADB_MEMTABLE_MB:-}" 1 1048576
whole OLIVIADB_RECALL_INDEX_MB "${OLIVIADB_RECALL_INDEX_MB:-}" 1 1048576
whole OLIVIADB_CHANGE_INTERVAL_MS "${OLIVIADB_CHANGE_INTERVAL_MS:-}" 10 60000
whole OLIVIADB_TXN_DEFAULT_RECORDS "${OLIVIADB_TXN_DEFAULT_RECORDS:-}" 1 4294967295
whole OLIVIADB_TXN_MAX_RECORDS "${OLIVIADB_TXN_MAX_RECORDS:-}" 1 4294967295
whole OLIVIADB_TXN_MAX_BYTES "${OLIVIADB_TXN_MAX_BYTES:-}" 1 999999999999999999
# The server's defaults are 100 and 256 (docs/network-api.md).
[ "${OLIVIADB_TXN_DEFAULT_RECORDS:-0}" -le "${OLIVIADB_TXN_MAX_RECORDS:-256}" ] ||
  refuse "OLIVIADB_TXN_DEFAULT_RECORDS ($OLIVIADB_TXN_DEFAULT_RECORDS) must be at most OLIVIADB_TXN_MAX_RECORDS (${OLIVIADB_TXN_MAX_RECORDS:-256, its default})"
case "${OLIVIADB_DLI_LOCK_TIMEOUT:-}" in
  "") ;;
  *[!0-9.]*|*.*.*|.*|*.) refuse "OLIVIADB_DLI_LOCK_TIMEOUT: a number of seconds above 0, not '$OLIVIADB_DLI_LOCK_TIMEOUT'" ;;
  *[1-9]*) ;;
  *) refuse "OLIVIADB_DLI_LOCK_TIMEOUT: a number of seconds above 0, not '$OLIVIADB_DLI_LOCK_TIMEOUT'" ;;
esac
whole OLIVIADB_DEMO_CUSTOMERS "${OLIVIADB_DEMO_CUSTOMERS:-}" 1 100000
whole OLIVIADB_DEMO_DAYS "${OLIVIADB_DEMO_DAYS:-}" 1 364
whole OLIVIADB_DEMO_SEED "${OLIVIADB_DEMO_SEED:-}" 0 999999999999999999
# Comma-separated MCP tool groups (mcp_tools in server.json, OliviaDB/oliviadb#1195).
MCP_TOOLS=""
if [ -n "${OLIVIADB_MCP_TOOLS:-}" ]; then
  case "$OLIVIADB_MCP_TOOLS" in *[\"\\]*|*[[:cntrl:]]*) refuse "OLIVIADB_MCP_TOOLS: a quote, a backslash and control characters are not accepted" ;; esac
  _rest="$OLIVIADB_MCP_TOOLS,"
  while [ -n "$_rest" ]; do
    _item=${_rest%%,*}
    _rest=${_rest#*,}
    _item=$(printf %s "$_item" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
    case "$_item" in
      memory|memory-core|state|swarm) MCP_TOOLS="$MCP_TOOLS${MCP_TOOLS:+, }\"$_item\"" ;;
      *) refuse "OLIVIADB_MCP_TOOLS: unknown tool group '$_item'; expected a comma-separated list of memory, memory-core, state, swarm" ;;
    esac
  done
  [ -n "$MCP_TOOLS" ] || refuse "OLIVIADB_MCP_TOOLS: name at least one tool group of memory, memory-core, state, swarm"
fi

# OLIVIADB_AUTH=external (docs/docker.md, "Credentials by reference"; the Helm chart's mode): the
# container generates no key and no password and has no default credential. The identities
# (API-key hashes, an OIDC issuer) come from a file the customer mounts (a Kubernetes Secret),
# the TLS certificate and key from /data/tls, the SQL password verifier from a file. Plain
# secret values in the environment are refused: a value in the environment is a credential
# kept in the pod's specification.
AUTH="${OLIVIADB_AUTH:-generated}"
case "$AUTH" in
  generated) ;;
  external)
    AUTH_FILE="${OLIVIADB_AUTH_FILE:-/etc/oliviadb/auth/auth.json}"
    for _v in OLIVIADB_API_KEY OLIVIADB_ADMIN_KEY OLIVIADB_SQL_PASSWORD; do
      eval "_x=\${$_v:-}"
      if [ -n "$_x" ]; then
        echo "$_v: not accepted with OLIVIADB_AUTH=external (no credential in the environment; use OLIVIADB_AUTH_FILE)" >&2
        exit 2
      fi
    done
    [ "${OLIVIADB_DEMO:-0}" = 0 ] || { echo "OLIVIADB_DEMO=1 needs generated credentials: not with OLIVIADB_AUTH=external" >&2; exit 2; }
    OLIVIADB_DEMO=0
    export OLIVIADB_DEMO ;;
  *) echo "OLIVIADB_AUTH: expected generated or external" >&2; exit 2 ;;
esac

# The keys given for HTTP (issue 915). A blank around one is trimmed from the Authorization
# header, so the key could never be sent; a short one is easy to guess. The value is not printed.
own_key() { # variable, value
  case "$2" in
    [[:space:]]*|*[[:space:]]) refuse "$1: a blank before or after the value; HTTP removes it, so no client could send this key: set the value without the blank" ;;
  esac
  [ -z "$2" ] || [ ${#2} -ge 16 ] ||
    refuse "$1: a shorter key is easy to guess; set at least 16 characters (openssl rand -hex 24) and give the same key to the clients"
}
if [ "$AUTH" = generated ]; then
  own_key OLIVIADB_API_KEY "${OLIVIADB_API_KEY:-}"
  case "$ADMIN_WORD" in
    ""|0|1|false|no|off) ;; # a switch, not a key
    *) own_key OLIVIADB_ADMIN_KEY "${OLIVIADB_ADMIN_KEY:-}" ;;
  esac
fi

# Without the demo, do not fall back to its paths, even if an old volume still has them.
# A complete set of custom paths opts in; an explicit but incomplete request is an error.
SQLW="${OLIVIADB_SQL_WRITES:-0}"
one_of OLIVIADB_SQL_WRITES "$SQLW" 1 0
SQL=1
case "${OLIVIADB_SQL:-}" in
  0) SQL=0 ;;
  1|'')
    if [ "${OLIVIADB_DEMO:-1}" = 0 ]; then
      if [ "${OLIVIADB_SQL:-}" = 1 ] || [ "$SQLW" = 1 ] ||
         [ -n "${OLIVIADB_REPLICA:-}${OLIVIADB_LIBRARY:-}${OLIVIADB_AGENT_PSB:-}" ]; then
        if [ -z "${OLIVIADB_REPLICA:-}" ] || [ -z "${OLIVIADB_LIBRARY:-}" ] || [ -z "${OLIVIADB_AGENT_PSB:-}" ]; then
          echo "SQL with OLIVIADB_DEMO=0 requires OLIVIADB_REPLICA, OLIVIADB_LIBRARY and OLIVIADB_AGENT_PSB" >&2
          exit 2
        fi
      else
        SQL=0
      fi
    fi ;;
  *) refuse "OLIVIADB_SQL: expected 1 or 0, not '$OLIVIADB_SQL'" ;;
esac

if [ "${1:-}" = --health ]; then
  # oliviadb-server asks /readyz over TLS on the loopback interface (src/health.rs), and with
  # --tcp opens the SQL port: the image holds no curl. The Docker healthcheck bounds the probe.
  if [ "$SQL" = 1 ]; then
    exec oliviadb-server --health 127.0.0.1:8443 --tcp 127.0.0.1:5432
  fi
  exec oliviadb-server --health 127.0.0.1:8443
fi

cd "$D"
if [ "$AUTH" = external ]; then
  # No credential until the customer supplies it: wait, and say so in the log. /readyz does not
  # answer meanwhile, so the pod is not ready.
  trap 'exit 0' TERM INT
  SQLV_FILE="${OLIVIADB_SQL_VERIFIER_FILE:-}"
  while :; do
    MISSING=""
    [ -s "$AUTH_FILE" ] || MISSING="$MISSING $AUTH_FILE"
    { [ -s "$D/tls/server.pem" ] && [ -s "$D/tls/server.key" ]; } || MISSING="$MISSING $D/tls/server.pem+server.key"
    if [ "$SQL" = 1 ]; then
      [ -n "$SQLV_FILE" ] || { echo "SQL needs OLIVIADB_SQL_VERIFIER_FILE with OLIVIADB_AUTH=external (or OLIVIADB_SQL=0)" >&2; exit 2; }
      [ -s "$SQLV_FILE" ] || MISSING="$MISSING $SQLV_FILE"
    fi
    [ -z "$MISSING" ] && break
    echo "oliviadb: no credential configured, not serving; waiting for:$MISSING" >&2
    sleep 10 &
    wait $! || true
  done
  trap - TERM INT
  FRAG=$(tr -d '\n\r' < "$AUTH_FILE" | sed 's/^[[:space:]]*{//; s/}[[:space:]]*$//')
  case "$FRAG" in
    *'"api_keys"'*|*'"jwt"'*) ;;
    *) echo "$AUTH_FILE: expected a JSON object with api_keys (SHA-256 hashes) and/or jwt (an OIDC issuer)" >&2; exit 2 ;;
  esac
fi
if [ "${OLIVIADB_DEMO:-1}" != "0" ] && [ ! -d "$D/demo/replica" ]; then
  oliviadb demo --out "$D/demo" --customers "${OLIVIADB_DEMO_CUSTOMERS:-200}" --days "${OLIVIADB_DEMO_DAYS:-60}" --seed "${OLIVIADB_DEMO_SEED:-1}"
fi
REPLICA="${OLIVIADB_REPLICA:-demo/replica}"
LIBRARY="${OLIVIADB_LIBRARY:-demo/library}"
PSB="${OLIVIADB_AGENT_PSB:-demo/psb/teller.psb}"

secret() { # file: a value kept there, made once
  if [ ! -s "$1" ]; then
    head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$1"
    echo "oliviadb: generated $1 (read it with: docker exec <container> cat $1)" >&2
  fi
  cat "$1"
}
# A short SQL password starts, with a warning. The value is not printed.
warn_short() { # variable, value
  [ -z "$2" ] || [ ${#2} -ge 16 ] ||
    echo "oliviadb: warning: $1 is shorter than 16 characters and easy to guess; use a random value (openssl rand -hex 24)" >&2
}
KEY=""
DIGEST=""
if [ "$AUTH" = generated ]; then
  KEY="${OLIVIADB_API_KEY:-$(secret "$D/api-key")}"
  # A key written into the volume by hand is held to the same rules as one given in the variable.
  [ -n "${OLIVIADB_API_KEY:-}" ] || own_key "$D/api-key" "$KEY"
  DIGEST=$(printf %s "$KEY" | sha256sum | cut -d' ' -f1)
fi
# The application's key has no admin profile: an operator key is a second key, opt in.
# OLIVIADB_ADMIN_KEY=1 makes one in /data/admin-key; any other value is the key itself. Its
# principal is OLIVIADB_ADMIN_PRINCIPAL (default admin), in the same tenant.
ADMIN=""
ADMIN_KEY=""
case "$ADMIN_WORD" in
  ""|0|false|no|off)
    [ -z "${OLIVIADB_ADMIN_KEY+set}" ] || echo "oliviadb: OLIVIADB_ADMIN_KEY is '$OLIVIADB_ADMIN_KEY': no operator key" >&2 ;;
  1) ADMIN_KEY=$(secret "$D/admin-key")
     [ "$AUTH" != generated ] || own_key "$D/admin-key" "$ADMIN_KEY" ;;
  *) ADMIN_KEY=$OLIVIADB_ADMIN_KEY ;;
esac
if [ -n "${ADMIN_KEY:-}" ]; then
  [ "$ADMIN_KEY" != "$KEY" ] || { echo "OLIVIADB_ADMIN_KEY must differ from the API key" >&2; exit 2; }
  ADMIN_DIGEST=$(printf %s "$ADMIN_KEY" | sha256sum | cut -d' ' -f1)
  ADMIN=", {\"sha256\": \"$ADMIN_DIGEST\", \"tenant\": \"${OLIVIADB_TENANT:-demo}\", \"principal\": \"${OLIVIADB_ADMIN_PRINCIPAL:-admin}\", \"scopes\": [\"read\", \"admin\"]}"
fi
if [ "$SQL" = 1 ] && [ "$AUTH" = external ]; then
  VERIFIER=$(tr -d '\n\r' < "$SQLV_FILE")
elif [ "$SQL" = 1 ]; then
  warn_short OLIVIADB_SQL_PASSWORD "${OLIVIADB_SQL_PASSWORD:-}"
  SQLPW="${OLIVIADB_SQL_PASSWORD:-$(secret "$D/sql-password")}"
  VERIFIER=$(printf '%s\n' "$SQLPW" | oliviadb-sql-server --scram)
fi

mkdir -p "$D/tls"
if [ "$AUTH" = generated ] && { [ ! -s "$D/tls/server.pem" ] || [ ! -s "$D/tls/server.key" ]; }; then
  # An end-entity certificate (CA:FALSE, for server authentication): OpenSSL's req -x509 makes
  # a CA certificate by default, which rustls-based clients refuse as a server's
  # (CaUsedAsEndEntity). Clients trust this file itself as the CA file.
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 825 \
    -subj "/CN=${OLIVIADB_TLS_NAME:-localhost}" \
    -addext "subjectAltName=DNS:${OLIVIADB_TLS_NAME:-localhost},DNS:localhost,IP:127.0.0.1" \
    -addext "basicConstraints=critical,CA:FALSE" -addext "keyUsage=critical,digitalSignature" \
    -addext "extendedKeyUsage=serverAuth" \
    -keyout "$D/tls/server.key" -out "$D/tls/server.pem" 2>/dev/null
  echo "oliviadb: generated a self-signed certificate in $D/tls (mount your own server.pem and server.key there)" >&2
fi

# A schema (OLIVIADB_SCHEMA, a path in the container): its aggregates served natively under its
# access profiles; the identity's principal names its profile.
SCHEMA=""
if [ -n "${OLIVIADB_SCHEMA:-}" ]; then
  SCHEMA=", \"schema\": \"$OLIVIADB_SCHEMA\""
fi
# The native protocol on port 7655 (OLIVIADB_NATIVE=1), TLS with the same certificate.
if [ "${OLIVIADB_NATIVE:-0}" = 1 ]; then
  SCHEMA="$SCHEMA, \"native_listen\": \"0.0.0.0:7655\""
fi
# The audit log (docs/operations.md, "The audit log"): stdout or a file, a relative one under /data.
if [ -n "${OLIVIADB_AUDIT_LOG:-}" ]; then
  SCHEMA="$SCHEMA, \"audit_log\": \"$OLIVIADB_AUDIT_LOG\""
  [ -z "${OLIVIADB_AUDIT_FAIL:-}" ] || SCHEMA="$SCHEMA, \"audit_fail\": \"$OLIVIADB_AUDIT_FAIL\""
  if [ "$SQL" = 1 ] && [ "$SQLW" = 0 ]; then
    echo "oliviadb: warning: OLIVIADB_AUDIT_LOG covers the network API; oliviadb-sql-server writes no audit log (OLIVIADB_SQL=0 turns it off)" >&2
  fi
fi
# One block cache for every tree (OLIVIADB_CACHE_MB); else each tree its own 64 MiB.
if [ -n "${OLIVIADB_CACHE_MB:-}" ]; then
  SCHEMA="$SCHEMA, \"cache_mb\": $OLIVIADB_CACHE_MB"
fi
# One memtable budget in MiB for every tree (OLIVIADB_MEMTABLE_MB); else each tree flushes at its own size.
if [ -n "${OLIVIADB_MEMTABLE_MB:-}" ]; then
  SCHEMA="$SCHEMA, \"memtable_mb\": $OLIVIADB_MEMTABLE_MB"
fi
# OLIVIADB_HTTP_LIMITS=off: no request-rate limits on the HTTP listener (the defaults, 1 000 requests
# a second from one address, would answer 429 to a load generator or a benchmark behind Docker's one gateway
# address); only for measuring or when a gateway in front of the server limits instead.
HTTP_KEYS=""
case "${OLIVIADB_HTTP_LIMITS:-}" in
  0|[Oo][Ff][Ff]) HTTP_KEYS="\"requests_per_second_per_address\": 0, \"requests_per_second_per_caller\": 0" ;;
esac
# OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS: connections of one client address that have not
# authenticated, on the Redis, native and SQL listeners (0, the default: no limit).
SQL_PER_ADDRESS=""
if [ -n "${OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS:-}" ]; then
  PER="\"max_unauthenticated_per_address\": $OLIVIADB_MAX_UNAUTHENTICATED_PER_ADDRESS"
  HTTP_KEYS="$HTTP_KEYS${HTTP_KEYS:+, }$PER"
  SCHEMA="$SCHEMA, \"native_limits\": {$PER}"
  SQL_PER_ADDRESS=", $PER"
fi
if [ -n "$HTTP_KEYS" ]; then
  SCHEMA="$SCHEMA, \"http_limits\": {$HTTP_KEYS}"
fi
# OLIVIADB_UPGRADE_FORMAT=1: the first start on a volume of an earlier version may take the
# pre-upgrade backup and raise its format mark (a start does not do that unasked, issue 300).
if [ "${OLIVIADB_UPGRADE_FORMAT:-0}" = 1 ]; then
  SCHEMA="$SCHEMA, \"upgrade_format\": true"
fi
# The agent memory's recall index budget (OLIVIADB_RECALL_INDEX_MB); else 256 MiB.
if [ -n "${OLIVIADB_RECALL_INDEX_MB:-}" ]; then
  SCHEMA="$SCHEMA, \"recall_index_mb\": $OLIVIADB_RECALL_INDEX_MB"
fi
# Switches for cross-record transactions and MCP data tools (1 on, 0 off; server defaults on).
config_switch() { # environment name, JSON key, value
  case "$3" in
    "") return 0 ;;
    0) SCHEMA="$SCHEMA, \"$2\": false" ;;
    1) SCHEMA="$SCHEMA, \"$2\": true" ;;
    *) refuse "$1: expected 1 or 0, not '$3'" ;;
  esac
}
config_switch OLIVIADB_CROSS_TXN cross_txn "${OLIVIADB_CROSS_TXN:-}"
config_switch OLIVIADB_MCP_DATA mcp_data "${OLIVIADB_MCP_DATA:-}"
if [ -n "$MCP_TOOLS" ]; then
  SCHEMA="$SCHEMA, \"mcp_tools\": [$MCP_TOOLS]"
fi
# Override only the transaction limits given; the server supplies the rest.
TXN_LIMITS=""
txn_limit() { # environment name, JSON key, value
  case "$3" in
    "") return 0 ;;
    0*|*[!0-9]*) echo "$1: a positive decimal integer without leading zeros" >&2; exit 2 ;;
  esac
  TXN_LIMITS="$TXN_LIMITS${TXN_LIMITS:+, }\"$2\": $3"
}
txn_limit OLIVIADB_TXN_DEFAULT_RECORDS default_records "${OLIVIADB_TXN_DEFAULT_RECORDS:-}"
txn_limit OLIVIADB_TXN_MAX_RECORDS max_records "${OLIVIADB_TXN_MAX_RECORDS:-}"
txn_limit OLIVIADB_TXN_MAX_BYTES max_bytes "${OLIVIADB_TXN_MAX_BYTES:-}"
# How often open change streams look for new changes (change_interval_ms, 10 to 60000; default 250).
case "${OLIVIADB_CHANGE_INTERVAL_MS:-}" in
  "") ;;
  0*|*[!0-9]*) echo "OLIVIADB_CHANGE_INTERVAL_MS: a whole number of milliseconds, 10 to 60000" >&2; exit 2 ;;
  *) SCHEMA="$SCHEMA, \"change_interval_ms\": $OLIVIADB_CHANGE_INTERVAL_MS" ;;
esac
if [ -n "$TXN_LIMITS" ]; then
  SCHEMA="$SCHEMA, \"txn_limits\": {$TXN_LIMITS}"
fi
# DL/I databases served read only over GET /v1/dli/... and native route 0x07 (docs/network-api.md,
# "DL/I databases"): OLIVIADB_DLI_STORE (the DL/I system's directory), OLIVIADB_DLI_LIBRARY (DBD and
# PSB sources), OLIVIADB_DLI_PSB (the view PSB of the configured principal), OLIVIADB_DLI_DATABASES
# (DBD=directory,... for databases kept in stores of their own), OLIVIADB_DLI_RUNTIME (ebcdic,
# ascii-be or ascii-le). The server holds these stores exclusively while it runs.
# DL/I programs through the server (docs/network-api.md, "DL/I programs"; the client mode of
# liboliviadb_dli): OLIVIADB_DLI_PROGRAMS, the PSBs the configured principal may schedule
# (separated by spaces or commas), over the native protocol (OLIVIADB_NATIVE=1); with
# OLIVIADB_DLI_SOCKET also on that Unix socket; OLIVIADB_DLI_LOCK_TIMEOUT the lock wait limit in
# seconds (U3310). Either a view PSB or programs, or both.
# OLIVIADB_DLI_TENANT: the tenant the view and the grant are for, or several separated by spaces
# or commas, each getting the same. Unset: the entries name no tenant; the server takes them for
# the one tenant the identities name, and grants nothing when they name several.
# OLIVIADB_DLI_RANDOMIZERS: the installation's HDAM and PHDAM randomizing modules (the dli
# section's "randomizers", docs/dli-quickstart.md), MODULE=VALUE separated by commas: MODULE the
# DBD's RMNAME= module name or * for every module not named, VALUE OLVHASH1 (OliviaDB's own
# order of roots) or the path in the container of a shared library that exports
# oliviadb_randomizer. Without it a database whose module is not registered stops the server,
# naming the module.
if [ -n "${OLIVIADB_DLI_STORE:-}" ]; then
  : "${OLIVIADB_DLI_LIBRARY:?OLIVIADB_DLI_STORE needs OLIVIADB_DLI_LIBRARY}"
  if [ -z "${OLIVIADB_DLI_PSB:-}" ] && [ -z "${OLIVIADB_DLI_PROGRAMS:-}" ]; then
    echo "OLIVIADB_DLI_STORE needs OLIVIADB_DLI_PSB (the principal's view PSB), OLIVIADB_DLI_PROGRAMS, or both" >&2
    exit 2
  fi
  DBS=""
  if [ -n "${OLIVIADB_DLI_DATABASES:-}" ]; then
    DBS=$(printf %s "$OLIVIADB_DLI_DATABASES" | tr ',' '\n' | sed 's/^\([^=]*\)=\(.*\)$/"\1": "\2"/' | paste -sd, -)
  fi
  set -f # a tenant name is not a file pattern
  TENANTS=""
  for t in $(printf %s "${OLIVIADB_DLI_TENANT:-}" | tr ',' ' '); do
    case " $TENANTS " in *" $t "*) ;; *) TENANTS="$TENANTS $t" ;; esac
  done
  set +f
  [ -z "${OLIVIADB_DLI_TENANT:-}" ] || [ -n "$TENANTS" ] || refuse "OLIVIADB_DLI_TENANT: no tenant in '$OLIVIADB_DLI_TENANT'"
  per_tenant() { # the entry of the principal; written under each tenant, if tenants are named
    if [ -z "$TENANTS" ]; then printf %s "$1"; return; fi
    set -f
    sep=""
    for t in $TENANTS; do printf '%s"%s": {%s}' "$sep" "$t" "$1"; sep=", "; done
    set +f
  }
  VIEWS=""
  if [ -n "${OLIVIADB_DLI_PSB:-}" ]; then
    VIEWS=$(per_tenant "\"${OLIVIADB_PRINCIPAL:-operator}\": \"$OLIVIADB_DLI_PSB\"")
  fi
  PROGRAMS=""
  if [ -n "${OLIVIADB_DLI_PROGRAMS:-}" ]; then
    PSBS=$(printf %s "$OLIVIADB_DLI_PROGRAMS" | tr ', ' '\n\n' | sed '/^$/d; s/.*/"&"/' | paste -sd, -)
    PROGRAMS=", \"programs\": {\"grants\": {$(per_tenant "\"${OLIVIADB_PRINCIPAL:-operator}\": [$PSBS]")}"
    if [ -n "${OLIVIADB_DLI_SOCKET:-}" ]; then
      PROGRAMS="$PROGRAMS, \"unix\": \"$OLIVIADB_DLI_SOCKET\""
    fi
    if [ -n "${OLIVIADB_DLI_LOCK_TIMEOUT:-}" ]; then
      PROGRAMS="$PROGRAMS, \"lock_timeout_s\": $OLIVIADB_DLI_LOCK_TIMEOUT"
    fi
    PROGRAMS="$PROGRAMS}"
  fi
  RANDOMIZERS=""
  if [ -n "${OLIVIADB_DLI_RANDOMIZERS:-}" ]; then
    set -f # "*" is a module name here, not a file pattern
    for entry in $(printf %s "$OLIVIADB_DLI_RANDOMIZERS" | tr ',' ' '); do
      case "$entry" in
        ?*=?*) ;;
        *) echo "OLIVIADB_DLI_RANDOMIZERS: '$entry' is not MODULE=OLVHASH1 or MODULE=/path/lib.so" >&2; exit 2 ;;
      esac
    done
    set +f
    RANDOMIZERS=", \"randomizers\": {$(printf %s "$OLIVIADB_DLI_RANDOMIZERS" | tr ',' '\n' | sed 's/^\([^=]*\)=\(.*\)$/"\1": "\2"/' | paste -sd, -)}"
  fi
  SCHEMA="$SCHEMA, \"dli\": {\"store\": \"$OLIVIADB_DLI_STORE\", \"library\": \"$OLIVIADB_DLI_LIBRARY\", \"runtime\": \"${OLIVIADB_DLI_RUNTIME:-ebcdic}\", \"databases\": {$DBS}, \"views\": {$VIEWS}$RANDOMIZERS$PROGRAMS}"
fi
# The built-in CPU models of the agent memory (docs/models.md): OLIVIADB_MODELS, the directory
# in the container that holds the weights (a volume filled by tools/fetch-models.sh --server);
# OLIVIADB_MODELS_EMBEDDER (bge-small-en-v1.5, all-MiniLM-L6-v2 or lexical) and
# OLIVIADB_MODELS_RERANKER, _GUARD, _MASKER (1 on, the default; 0 off). Without OLIVIADB_MODELS
# the lexical embedder and no model.
# OLIVIADB_MODELS_BLOCK: the whole `models` block as JSON instead (models behind a service:
# an OpenAI-compatible embedder, a Cohere-compatible reranker; their keys in the variables the
# block's api_key_env names, given to the container with -e).
if [ -n "${OLIVIADB_MODELS_BLOCK:-}" ]; then
  [ -z "${OLIVIADB_MODELS:-}" ] || { echo "OLIVIADB_MODELS_BLOCK and OLIVIADB_MODELS: give one" >&2; exit 2; }
  SCHEMA="$SCHEMA, \"models\": $OLIVIADB_MODELS_BLOCK"
elif [ -n "${OLIVIADB_MODELS:-}" ]; then
  onoff() { if [ "${1:-1}" = 1 ]; then echo true; else echo false; fi; }
  SCHEMA="$SCHEMA, \"models\": {\"dir\": \"$OLIVIADB_MODELS\", \"embedder\": \"${OLIVIADB_MODELS_EMBEDDER:-bge-small-en-v1.5}\", \"reranker\": $(onoff "${OLIVIADB_MODELS_RERANKER:-1}" OLIVIADB_MODELS_RERANKER), \"guard\": $(onoff "${OLIVIADB_MODELS_GUARD:-1}" OLIVIADB_MODELS_GUARD), \"masker\": $(onoff "${OLIVIADB_MODELS_MASKER:-1}" OLIVIADB_MODELS_MASKER)}"
fi
# OLIVIADB_SQL_WRITES=1: the SQL projection runs inside the network server, beside the DL/I
# engine that holds the store, and takes INSERT, UPDATE and DELETE as DL/I calls for a profile
# PSB (OLIVIADB_AGENT_PSB) whose PROCOPT allows them (docs/sql.md, "Writes as DL/I calls").
# Off by default: oliviadb-sql-server serves the store read only.
if [ "$SQL" = 1 ] && [ "$SQLW" = 1 ]; then
  SCHEMA="$SCHEMA, \"dli\": {\"store\": \"$REPLICA\", \"library\": \"$LIBRARY\", \"programs\": {\"grants\": {}}},
 \"sql\": {\"listen\": \"0.0.0.0:5432\", \"writes\": true$SQL_PER_ADDRESS,
         \"users\": [{\"name\": \"${OLIVIADB_SQL_USER:-oliviadb}\", \"password\": \"$VERIFIER\", \"psb\": \"$PSB\"}]}"
fi
if [ "$AUTH" = external ]; then
  # By reference, not by copy: the server opens the file at start and at every reload, so that
  # a key taken out of it is refused after `SIGHUP` or `POST /v1/admin/reload`.
  case "$AUTH_FILE" in /*) ;; *) AUTH_FILE="$PWD/$AUTH_FILE" ;; esac
  IDENTITIES="\"identities_file\": \"$(printf %s "$AUTH_FILE" | sed 's/\\/\\\\/g; s/"/\\"/g')\""
else
  IDENTITIES="\"api_keys\": [{\"sha256\": \"$DIGEST\", \"tenant\": \"${OLIVIADB_TENANT:-demo}\", \"principal\": \"${OLIVIADB_PRINCIPAL:-operator}\", \"scopes\": [\"read\", \"write\"]}$ADMIN]"
fi
cat > "$D/server.json" <<JSON
{"listen": "0.0.0.0:8443", "dir": "state"$SCHEMA,
 "tls": {"cert": "tls/server.pem", "key": "tls/server.key"},
 $IDENTITIES}
JSON
# In read-only mode SQL runs beside the network API (tini, PID 1, reaps both).
if [ "$SQL" = 1 ] && [ "$SQLW" = 0 ]; then
  cat > "$D/sql.json" <<JSON
{"listen": "0.0.0.0:5432"$SQL_PER_ADDRESS, "replica": "$REPLICA", "library": "$LIBRARY",
 "tls": {"cert": "tls/server.pem", "key": "tls/server.key"},
 "users": [{"name": "${OLIVIADB_SQL_USER:-oliviadb}", "password": "$VERIFIER", "psb": "$PSB"}]}
JSON
  SQLUP=1
fi
if [ -z "${SQLUP:-}" ]; then
  exec oliviadb-server --config "$D/server.json"
fi
# Both run, and neither may die unnoticed (issue 289): the SQL server used to be started and
# forgotten, so that when it died nothing was logged, nothing restarted it, and the container only
# turned unhealthy. Now whichever ends first ends the container, with its reason in the log, and
# the orchestrator restarts it as one unit. SIGTERM and SIGINT go to both (the server drains);
# SIGHUP goes to the server, which reads its keys again and opens its audit log again.
# Each program runs in a subshell that leaves its exit status in a file (a plain `kill -0` cannot
# tell a finished child from a running one before it is waited for, and `wait -n` is not POSIX).
supervised() { # name, command...
  n=$1
  shift
  rm -f "$D/.exit-$n"
  (
    "$@" &
    P=$!
    SIG=0
    trap 'SIG=1; kill -TERM "$P" 2>/dev/null || true' TERM INT
    trap 'SIG=1; kill -HUP "$P" 2>/dev/null || true' HUP
    # A trapped signal ends a `wait` early: wait again for the program's own status.
    while :; do
      SIG=0
      RC=0
      wait "$P" 2>/dev/null || RC=$?
      [ "$SIG" = 1 ] || break
    done
    echo "$RC" > "$D/.exiting-$n"
    mv "$D/.exiting-$n" "$D/.exit-$n"
  ) &
}
supervised sql oliviadb-sql-server --config "$D/sql.json"
SQLW=$!
supervised srv oliviadb-server --config "$D/server.json"
SRVW=$!
STOPPING=0
trap 'STOPPING=1; kill -TERM "$SRVW" "$SQLW" 2>/dev/null || true' TERM INT
trap 'kill -HUP "$SRVW" 2>/dev/null || true' HUP
while [ ! -e "$D/.exit-srv" ]; do
  if [ "$STOPPING" = 0 ] && [ -e "$D/.exit-sql" ]; then
    echo "oliviadb-entrypoint: oliviadb-sql-server exited (status $(cat "$D/.exit-sql")) while oliviadb-server runs: stopping oliviadb-server, so that the container restarts as one unit" >&2
    kill -TERM "$SRVW" 2>/dev/null || true
    while [ ! -e "$D/.exit-srv" ]; do
      sleep 1 &
      wait $! || true
    done
    exit 1
  fi
  sleep 1 &
  wait $! || true
done
RC=$(cat "$D/.exit-srv")
kill -TERM "$SQLW" 2>/dev/null || true
wait "$SQLW" 2>/dev/null || true
exit "$RC"
