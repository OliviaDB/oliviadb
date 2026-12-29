<!-- SPDX-License-Identifier: Apache-2.0 -->
# Dynatrace

Forward OliviaDB metrics and traces to the Dynatrace OTLP/HTTP ingest API using an OpenTelemetry Collector that scrapes `/metrics` over HTTPS and receives OTLP traces.

See the [Dynatrace OpenTelemetry OTLP API documentation](https://docs.dynatrace.com/latest/ingest/opentelemetry/otlp-api) for SaaS and ActiveGate base URLs and the required token scopes (`openTelemetryTrace.ingest` and `metrics.ingest`, or platform token equivalents).

## 1. Collector configuration

Store the OliviaDB `admin` key in a read-only file (`chmod 0400`) and pass the Dynatrace environment URL and API token via `DYNATRACE_OTLP_ENDPOINT` (for example `https://{environment-id}.live.dynatrace.com/api/v2/otlp`) and `DYNATRACE_API_TOKEN`. Dynatrace's OTLP metrics ingest expects delta temporality, so apply `cumulativetodelta`.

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
  otlphttp/dynatrace:
    endpoint: "${env:DYNATRACE_OTLP_ENDPOINT}"
    headers:
      Authorization: "Api-Token ${env:DYNATRACE_API_TOKEN}"

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/dynatrace]
    metrics:
      receivers: [prometheus]
      processors: [cumulativetodelta, batch]
      exporters: [otlphttp/dynatrace]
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

Key metrics exported from `/metrics` include `oliviadb_http_requests_total`, `oliviadb_storage_frozen`, `oliviadb_txn_commits_total`, and `oliviadb_tree_stalls_total`.

## Verification

Tested by validating the collector configuration with `otel/opentelemetry-collector-contrib:0.167.0 validate` and verifying HTTPS `/metrics` scraping and OTLP trace receipt against a live OliviaDB container.
