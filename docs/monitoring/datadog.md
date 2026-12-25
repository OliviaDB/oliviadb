<!-- SPDX-License-Identifier: Apache-2.0 -->
# Datadog

Collect metrics and traces from OliviaDB with the Datadog Agent: scrape `/metrics` with the OpenMetrics check for the full metric set (including storage trees, write freeze, key expiry, and PITR archive), and send OTLP traces and metrics to the Agent's local OTLP receiver. Tested with the Datadog Agent 7.87 and a Datadog account (metrics and traces).

## 1. Scrape `/metrics` (OpenMetrics check)

`/metrics` requires an operator API key with the `admin` scope. Store the key in a root- or `dd-agent`-owned file (`chmod 0400`) and verify the server certificate with `tls_ca_cert`.

Create `/etc/datadog-agent/conf.d/openmetrics.d/conf.yaml` (see the [Datadog OpenMetrics integration documentation](https://docs.datadoghq.com/integrations/openmetrics/) and the [OpenMetrics configuration reference](https://github.com/DataDog/integrations-core/blob/master/openmetrics/datadog_checks/openmetrics/data/conf.yaml.example)):

```yaml
init_config:

instances:
  - openmetrics_endpoint: "https://oliviadb.example.com:8443/metrics"
    namespace: "oliviadb"
    raw_metric_prefix: "oliviadb_"
    metrics:
      - ".+"
    auth_token:
      reader:
        type: file
        path: "/etc/datadog-agent/secrets/oliviadb-admin-key"
      writer:
        type: header
        name: "Authorization"
        value: "Bearer <TOKEN>"
    tls_verify: true
    tls_ca_cert: "/etc/datadog-agent/certs/oliviadb-ca.pem"
```

Setting `raw_metric_prefix: "oliviadb_"` strips the raw `oliviadb_` prefix before Datadog prepends `namespace: "oliviadb"`, avoiding doubled names such as `oliviadb.oliviadb_*`. With `metrics: [".+"]`, every server metric arrives cleanly as `oliviadb.http_requests.count`, `oliviadb.storage_frozen`, `oliviadb.txn_commits.count`, `oliviadb.tree_compaction_debt_bytes`, and `oliviadb.native_request_duration_seconds.*`.

## 2. Receive OTLP traces and metrics in the Datadog Agent

Set your Datadog `site` (for example `datadoghq.com`, `datadoghq.eu`, `us3.datadoghq.com`, `us5.datadoghq.com`, `ap1.datadoghq.com`, or `ddog-gov.com`) and enable the Agent's embedded OTLP receiver in `/etc/datadog-agent/datadog.yaml` (see [OTLP Ingestion by the Datadog Agent](https://docs.datadoghq.com/opentelemetry/setup/otlp_ingest_in_the_agent/)):

```yaml
site: "datadoghq.com"   # or "datadoghq.eu", etc.
otlp_config:
  receiver:
    protocols:
      http:
        endpoint: "127.0.0.1:4318"
      grpc:
        endpoint: "127.0.0.1:4317"
```

When running the Datadog Agent in a container, pass the equivalent environment variables instead of editing `datadog.yaml`:

```sh
docker run -d --name datadog-agent \
  -e DD_API_KEY="$DD_API_KEY" \
  -e DD_SITE="datadoghq.eu" \
  -e DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT="0.0.0.0:4318" \
  -e DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_GRPC_ENDPOINT="0.0.0.0:4317" \
  -p 127.0.0.1:4318:4318 \
  -p 127.0.0.1:4317:4317 \
  -v /path/to/openmetrics.d/conf.yaml:/etc/datadog-agent/conf.d/openmetrics.d/conf.yaml:ro \
  -v /path/to/secrets/oliviadb-admin-key:/etc/datadog-agent/secrets/oliviadb-admin-key:ro \
  -v /path/to/certs/oliviadb-ca.pem:/etc/datadog-agent/certs/oliviadb-ca.pem:ro \
  gcr.io/datadoghq/agent:7
```

Start `oliviadb-server` pointing at the Agent (see [Observability and profiling](../observability.md)):

```sh
OLIVIADB_OTLP=http/protobuf \
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
OLIVIADB_TRACE_RATIO=0.1 \
OTEL_SERVICE_NAME=oliviadb \
oliviadb-server --config server.json
```

When using the OpenMetrics check for all server metrics, you can set `OLIVIADB_OTLP_METRICS=0` so only traces go over OTLP and counters are not collected twice. Health probes and scrapes (`/healthz`, `/livez`, `/readyz`, `/metrics`) are excluded from tracing by default so they do not drown application spans; set `OLIVIADB_TRACE_HEALTH=1` to include them.

## Dashboard, monitors and check

`deploy/monitoring/datadog/oliviadb/` holds an integration package in the layout of Datadog's
[integrations-extras](https://github.com/DataDog/integrations-extras) repository. It is not part
of Datadog's catalogue: you take the files from the OliviaDB repository.

| File | What it is |
|---|---|
| `assets/dashboards/overview.json` | Health, requests and errors, latency, transactions and retries, stalls, storage and compaction, disk, backups, certificates. Choose a server with the `endpoint` variable |
| `assets/monitors/*.json` | Endpoint down, writes frozen, disk space, share of 5xx, slow requests, backup too old or failed, certificate expiry, compaction debt, stalls, audit write errors, archive lag |
| `datadog_checks/oliviadb/` | An Agent check, optional: the same metric names as the generic OpenMetrics check above |
| `metadata.csv` | Every metric with its unit and description |

Load the dashboard and the monitors with the script next to the package; it reads the keys from
the environment, so keep them in a file only you can read:

```sh
set -a; . ./datadog.env; set +a      # DD_API_KEY, DD_APP_KEY, DD_SITE
python3 deploy/monitoring/datadog/import.py --dry-run   # Datadog checks the monitors
python3 deploy/monitoring/datadog/import.py          # --mute creates the monitors muted
```

The application key must be an application key of your organization. The monitor messages have no notification handles: add your own. By hand, the dashboard
file can be imported with **Configure > Import dashboard JSON** on a new dashboard. The dashboard
and the monitors work with the generic OpenMetrics check of section 1
(`namespace: "oliviadb"`, `raw_metric_prefix: "oliviadb_"`). A [demo](https://github.com/OliviaDB/oliviadb/tree/main/deploy/monitoring/datadog/demo)
traces an agent application end to end (MCP, the native protocol, SQL, DL/I, a refused request and
a backup). The dashboard shows the certificate in days and the backup age in hours.

Limits:

* The thresholds of the latency and compaction monitors are starting points, not limits.
* The time requests wait for locks is in traces (`storage.lock_wait`), not in a metric.
* Backup metrics cover backups the server runs, not the `oliviadb backup` command.
* A single server has no replication to show.

## Verification

Tested with the Datadog Agent 7.87 and a Datadog account (metrics and traces): `/metrics` scraped over TLS with an admin key from a file and OTLP/HTTP traces exported under `service:oliviadb`.

The names of the dashboard, the monitors and `metadata.csv` are compared with the `/metrics` of
a running server by a test (`oliviadb-server/tests/monitoring_assets.rs`). The package passes
Datadog's `ddev validate all` (11 validations) and its own tests with `ddev` 21.0.0. The
dashboard and the 14 monitors were loaded into a Datadog account with `import.py`. A panel stays
empty when the server has nothing to report for it: no native, MCP, SQL or DL/I traffic, no
errors, no backup, archive or audit log, no memtable budget.

The demo was run with a Datadog Agent in a container against a Datadog account: its OpenMetrics
check reported `[OK]` with 168 samples per run, and the Agent sent the traces of the application
and of the server to Datadog without errors. Read back through the API, each turn is one trace with
the application's span, the server's request span under it and the storage spans under that.
