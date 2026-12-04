#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
# Start of the core image (docs/docker.md). Everything lives under /data:
#   /data/demo        the demo bank (generated at the first start unless OLIVIADB_DEMO=0)
#   /data/tls         server.pem and server.key (self-signed at the first start unless
#                     mounted: mount your own certificate and key there)
#   /data/state       agent memory and its master key
#   /data/api-key     the generated API key (when OLIVIADB_API_KEY is not given)
#   /data/sql-password the generated SQL password (when OLIVIADB_SQL_PASSWORD is not given)
#   /data/server.json the network API's configuration, /data/sql.json the SQL projection's,
#                     written at every start from the environment
set -eu
umask 077
D=/data
cd "$D"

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
KEY="${OLIVIADB_API_KEY:-$(secret "$D/api-key")}"
SQLPW="${OLIVIADB_SQL_PASSWORD:-$(secret "$D/sql-password")}"
DIGEST=$(printf %s "$KEY" | sha256sum | cut -d' ' -f1)
VERIFIER=$(printf '%s\n' "$SQLPW" | oliviadb-sql-server --scram)

mkdir -p "$D/tls"
if [ ! -s "$D/tls/server.pem" ] || [ ! -s "$D/tls/server.key" ]; then
  # An end-entity certificate (CA:FALSE, for server authentication): OpenSSL's req -x509 makes
  # a CA certificate by default, which rustls-based clients refuse as a server's
  # (CaUsedAsEndEntity). Clients trust this file itself as the CA file.
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 825 \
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
# One block cache for every tree (OLIVIADB_CACHE_MB); else each tree its own 64 MiB.
if [ -n "${OLIVIADB_CACHE_MB:-}" ]; then
  SCHEMA="$SCHEMA, \"cache_mb\": $OLIVIADB_CACHE_MB"
fi
# The agent memory's recall index budget (OLIVIADB_RECALL_INDEX_MB); else 256 MiB.
if [ -n "${OLIVIADB_RECALL_INDEX_MB:-}" ]; then
  SCHEMA="$SCHEMA, \"recall_index_mb\": $OLIVIADB_RECALL_INDEX_MB"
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
  VIEWS=""
  if [ -n "${OLIVIADB_DLI_PSB:-}" ]; then
    VIEWS="\"${OLIVIADB_PRINCIPAL:-operator}\": \"$OLIVIADB_DLI_PSB\""
  fi
  PROGRAMS=""
  if [ -n "${OLIVIADB_DLI_PROGRAMS:-}" ]; then
    PSBS=$(printf %s "$OLIVIADB_DLI_PROGRAMS" | tr ', ' '\n\n' | sed '/^$/d; s/.*/"&"/' | paste -sd, -)
    PROGRAMS=", \"programs\": {\"grants\": {\"${OLIVIADB_PRINCIPAL:-operator}\": [$PSBS]}"
    if [ -n "${OLIVIADB_DLI_SOCKET:-}" ]; then
      PROGRAMS="$PROGRAMS, \"unix\": \"$OLIVIADB_DLI_SOCKET\""
    fi
    if [ -n "${OLIVIADB_DLI_LOCK_TIMEOUT:-}" ]; then
      PROGRAMS="$PROGRAMS, \"lock_timeout_s\": $OLIVIADB_DLI_LOCK_TIMEOUT"
    fi
    PROGRAMS="$PROGRAMS}"
  fi
  SCHEMA="$SCHEMA, \"dli\": {\"store\": \"$OLIVIADB_DLI_STORE\", \"library\": \"$OLIVIADB_DLI_LIBRARY\", \"runtime\": \"${OLIVIADB_DLI_RUNTIME:-ebcdic}\", \"databases\": {$DBS}, \"views\": {$VIEWS}$PROGRAMS}"
fi
# The built-in CPU models of the agent memory (docs/models.md): OLIVIADB_MODELS, the directory
# in the container that holds the weights (a volume filled by tools/fetch-models.sh --server);
# OLIVIADB_MODELS_EMBEDDER (bge-small-en-v1.5, all-MiniLM-L6-v2 or lexical) and
# OLIVIADB_MODELS_RERANKER, _GUARD, _MASKER (1 on, the default; 0 off). Without OLIVIADB_MODELS
# the lexical embedder and no model.
if [ -n "${OLIVIADB_MODELS:-}" ]; then
  for _v in OLIVIADB_MODELS_RERANKER OLIVIADB_MODELS_GUARD OLIVIADB_MODELS_MASKER; do
    eval "_x=\${$_v:-1}"
    case "$_x" in 0|1) ;; *) echo "$_v: 1 or 0, not $_x" >&2; exit 2 ;; esac
  done
  onoff() { if [ "${1:-1}" = 1 ]; then echo true; else echo false; fi; }
  SCHEMA="$SCHEMA, \"models\": {\"dir\": \"$OLIVIADB_MODELS\", \"embedder\": \"${OLIVIADB_MODELS_EMBEDDER:-bge-small-en-v1.5}\", \"reranker\": $(onoff "${OLIVIADB_MODELS_RERANKER:-1}" OLIVIADB_MODELS_RERANKER), \"guard\": $(onoff "${OLIVIADB_MODELS_GUARD:-1}" OLIVIADB_MODELS_GUARD), \"masker\": $(onoff "${OLIVIADB_MODELS_MASKER:-1}" OLIVIADB_MODELS_MASKER)}"
fi
cat > "$D/server.json" <<JSON
{"listen": "0.0.0.0:8443", "dir": "state"$SCHEMA,
 "tls": {"cert": "tls/server.pem", "key": "tls/server.key"},
 "api_keys": [{"sha256": "$DIGEST", "tenant": "${OLIVIADB_TENANT:-demo}", "principal": "${OLIVIADB_PRINCIPAL:-operator}", "profiles": ["read", "memory", "admin"]}]}
JSON
cat > "$D/sql.json" <<JSON
{"listen": "0.0.0.0:5432", "replica": "$REPLICA", "library": "$LIBRARY",
 "tls": {"cert": "tls/server.pem", "key": "tls/server.key"},
 "users": [{"name": "${OLIVIADB_SQL_USER:-oliviadb}", "password": "$VERIFIER", "psb": "$PSB"}]}
JSON
# The SQL projection runs beside the network API (tini, PID 1, reaps both), unless
# OLIVIADB_SQL=0.
if [ "${OLIVIADB_SQL:-1}" != "0" ]; then
  oliviadb-sql-server --config "$D/sql.json" &
fi
exec oliviadb-server --config "$D/server.json"
