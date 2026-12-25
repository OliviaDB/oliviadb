<!-- SPDX-License-Identifier: Apache-2.0 -->
# Demo: an agent, its database and Datadog

About five minutes: a small agent application writes and reads memories, Datadog shows one trace
per turn from the application through the server to its storage reads, and a request that is slow
on purpose is found on the dashboard. Every command is run from the root of the repository. The
demo server holds test data only.

You need Docker, Python 3.11 or later, a Rust toolchain, the [Python client and LangGraph
adapter](https://github.com/OliviaDB/oliviadb-python), and a file `datadog.env` with the line
`DD_API_KEY=...` of your account.

## 1. Server, keys and certificate

```sh
cargo build --bin oliviadb-server
export DEMO=$(mktemp -d) HERE=$PWD/deploy/monitoring/datadog/demo
mkdir $DEMO/dli-library
cp $HERE/schema.olv $HERE/view.psb $HERE/openmetrics.yaml $DEMO/
cp $HERE/acctdb.dbd $DEMO/dli-library/
openssl req -x509 -newkey rsa:2048 -nodes -days 7 -subj /CN=localhost \
  -addext 'subjectAltName=DNS:localhost,DNS:host.docker.internal' \
  -keyout $DEMO/server.key -out $DEMO/server.pem
for k in admin reader; do openssl rand -hex 32 > $DEMO/$k.key; done
openssl rand -hex 16 > $DEMO/sql.password
chmod 644 $DEMO/admin.key    # the Agent in the container reads it
hash() { tr -d '\n' < $DEMO/$1.key | shasum -a 256 | cut -d' ' -f1; }
cat > $DEMO/server.json <<JSON
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "audit_log": "audit.log", "schema": "schema.olv", "memtable_mb": 256,
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [
   {"id": "demo", "sha256": "$(hash admin)", "tenant": "demo", "principal": "demo", "scopes": ["read", "write", "admin"]},
   {"id": "reader", "sha256": "$(hash reader)", "tenant": "demo", "principal": "reader", "scopes": ["read"]}],
 "sql": {"listen": "127.0.0.1:5433",
         "users": [{"name": "analyst", "password": "plain:$(cat $DEMO/sql.password)", "tenant": "demo", "principal": "demo"}]},
 "dli": {"store": "dli-store", "library": "dli-library", "runtime": "ascii-be", "views": {"demo": "view.psb"}}}
JSON
cat > $DEMO/env.sh <<ENV
export DEMO=$DEMO
export OLIVIADB_SERVER_URL=https://localhost:8443 OLIVIADB_NATIVE_PORT=7655 OLIVIADB_SQL_PORT=5433
export OLIVIADB_CA=$DEMO/server.pem OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
export OLIVIADB_API_KEY=\$(cat $DEMO/admin.key) OLIVIADB_READER_KEY=\$(cat $DEMO/reader.key)
export OLIVIADB_SQL_PASSWORD=\$(cat $DEMO/sql.password)
ENV
```

## 2. Datadog Agent

Set `DD_SITE` to the site of your account.

```sh
docker run -d --name oliviadb-test-agent --env-file datadog.env \
  -e DD_SITE=datadoghq.eu -e DD_HOSTNAME=oliviadb-test-demo -e DD_APM_ENABLED=true \
  -e DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318 \
  -p 127.0.0.1:4318:4318 \
  -v $DEMO/openmetrics.yaml:/etc/datadog-agent/conf.d/openmetrics.d/conf.yaml:ro \
  -v $DEMO:/demo:ro \
  gcr.io/datadoghq/agent:7
```

## 3. Start the server

In a second terminal (with the same `DEMO`):

```sh
BIN=$PWD/target/debug/oliviadb-server
cd $DEMO && OLIVIADB_OTLP=http/protobuf OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
  OLIVIADB_OTLP_METRICS=0 OLIVIADB_TRACE_RATIO=1 OTEL_SERVICE_NAME=oliviadb \
  $BIN --config server.json
```

## 4. The agent, and the rest of the day

```sh
python3 -m venv $DEMO/venv
$DEMO/venv/bin/pip install ../oliviadb-python/oliviadb-client ../oliviadb-python/adapters/langgraph \
  opentelemetry-sdk opentelemetry-exporter-otlp-proto-http "psycopg[binary]"
. $DEMO/env.sh
$DEMO/venv/bin/python $HERE/agent.py
$DEMO/venv/bin/python $HERE/traffic.py
```

`agent.py` uses an MCP tool, the native protocol and the LangGraph store; `traffic.py` adds an SQL
query, DL/I reads, two refused requests and a backup. In Datadog, **APM > Traces**, search
`service:support-agent`: one `agent turn` trace holds the server's spans (`service:oliviadb`), each
with its storage phases.

## 5. The slow request

```sh
$DEMO/venv/bin/python $HERE/slow.py
```

It writes 50,000 documents in batches of 1,000 (`TICKETS` changes the number), then searches them
by a field that no index covers, so the server reads them all: 100,002 reads and 7 seconds in the
run that was tried (a debug build on a busy laptop; a release build is faster, so raise `TICKETS`
if you use one). On the dashboard of the
[guide](../../../../docs/monitoring/datadog.md) the request shows in the latency graphs of the
route `/v1/state/search`; in its trace the `storage.read` span gives the number of reads.

## Clean up

Stop the server with Ctrl-C, then `docker rm -f oliviadb-test-agent` and `rm -rf $DEMO`.
