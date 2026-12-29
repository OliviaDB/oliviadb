<!-- SPDX-License-Identifier: Apache-2.0 -->
# Honeycomb

Send OliviaDB traces and metrics to Honeycomb over OTLP using an OpenTelemetry Collector that scrapes `/metrics` over HTTPS (for storage tree, freeze, key expiry, and latency metrics) and forwards OTLP traces.

See [Honeycomb's OpenTelemetry documentation](https://docs.honeycomb.io/send-data/opentelemetry) for US (`https://api.honeycomb.io`) and EU (`https://api.eu1.honeycomb.io`) endpoints and `x-honeycomb-team` authentication.

## 1. Collector configuration

Keep the OliviaDB `admin` key in a read-only file (`chmod 0400`) and pass the Honeycomb API key through `HONEYCOMB_API_KEY`.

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
  batch: {}

exporters:
  otlphttp/honeycomb:
    endpoint: https://api.honeycomb.io
    headers:
      x-honeycomb-team: "${env:HONEYCOMB_API_KEY}"

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/honeycomb]
    metrics:
      receivers: [prometheus]
      processors: [batch]
      exporters: [otlphttp/honeycomb]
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

Without a collector (the server's OTLP export carries the same metric set as `/metrics`), set `OTEL_EXPORTER_OTLP_ENDPOINT=https://api.honeycomb.io` and inject `OTEL_EXPORTER_OTLP_HEADERS="x-honeycomb-team=..."` from your secret manager into the `oliviadb-server` process environment.

## Verification

Tested by validating the collector configuration with `otel/opentelemetry-collector-contrib:0.167.0 validate` and verifying HTTPS `/metrics` scraping and OTLP trace receipt against a live OliviaDB container.
