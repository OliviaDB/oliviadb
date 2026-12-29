<!-- SPDX-License-Identifier: Apache-2.0 -->
# New Relic

Send OliviaDB traces and metrics to New Relic over OTLP/HTTP using an OpenTelemetry Collector that scrapes `/metrics` (for the complete server metric set) and forwards OTLP traces.

See [New Relic's OpenTelemetry OTLP endpoint documentation](https://docs.newrelic.com/docs/opentelemetry/best-practices/opentelemetry-otlp/) for regional endpoints (`https://otlp.nr-data.net` for US, `https://otlp.eu01.nr-data.net` for EU) and license key requirements.

## 1. Collector configuration

Keep the OliviaDB `admin` key in a secret file (`chmod 0400`) and supply the New Relic ingest license key via the `NEW_RELIC_LICENSE_KEY` environment variable (never inline in the file). New Relic expects delta metric temporality, so include the `cumulativetodelta` processor on the metrics pipeline.

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 127.0.0.1:4318
  prometheus:
    config:
      scrape_configs:
        - job_name: oliviadb
          scrape_interval: 15s
          metrics_path: /metrics
          scheme: https
          authorization:
            type: Bearer
            credentials_file: /etc/otel/secrets/oliviadb-admin-key
          tls_config:
            ca_file: /etc/otel/certs/oliviadb-ca.pem
          static_configs:
            - targets: ["oliviadb.example.com:8443"]

processors:
  cumulativetodelta: {}
  batch: {}

exporters:
  otlphttp/newrelic:
    endpoint: https://otlp.nr-data.net
    headers:
      api-key: "${env:NEW_RELIC_LICENSE_KEY}"

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/newrelic]
    metrics:
      receivers: [prometheus]
      processors: [cumulativetodelta, batch]
      exporters: [otlphttp/newrelic]
```

## 2. Enable OTLP traces on OliviaDB

```sh
OLIVIADB_OTLP=http/protobuf \
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
OLIVIADB_OTLP_METRICS=0 \
OLIVIADB_TRACE_RATIO=0.1 \
OTEL_SERVICE_NAME=oliviadb \
oliviadb-server --config server.json
```

Scraped metrics include `oliviadb_http_requests_total`, `oliviadb_storage_frozen`, `oliviadb_txn_commits_total`, `oliviadb_tree_compaction_debt_bytes`, and `oliviadb_native_request_duration_seconds`.

## Verification

Tested by validating the collector configuration with `otel/opentelemetry-collector-contrib:0.167.0 validate` and verifying HTTPS `/metrics` scraping and OTLP trace receipt against a live OliviaDB container.
