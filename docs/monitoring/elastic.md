<!-- SPDX-License-Identifier: Apache-2.0 -->
# Elastic

Send OliviaDB metrics and traces to Elasticsearch using an OpenTelemetry Collector (or Elastic Agent configured as an OTel Collector) that scrapes `/metrics` over HTTPS and receives OTLP traces.

See the Elastic documentation for [Elastic Agent as an OTel Collector](https://www.elastic.co/docs/reference/edot-collector), [Prometheus Scrape via OTel (Custom Config)](https://www.elastic.co/docs/reference/integrations/prometheus_input_otel_raw), and the [Elasticsearch OTLP endpoint](https://www.elastic.co/docs/manage-data/ingest/otlp-endpoint).

## 1. Collector configuration

Store the OliviaDB `admin` API key in a read-only secret file (`chmod 0400`) and pass the Elasticsearch API key through an environment variable (`ELASTIC_API_KEY`, base64-encoded `id:api_key`) rather than writing it into the YAML file.

For self-managed Elasticsearch (8.x and 9.x) using the `elasticsearch` exporter:

```yaml
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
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
  elasticsearch:
    endpoints:
      - "${env:ELASTICSEARCH_ENDPOINT}"
    api_key: "${env:ELASTIC_API_KEY}"
    tls:
      ca_file: /etc/otel/certs/elastic-ca.pem

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [elasticsearch]
    metrics:
      receivers: [prometheus]
      processors: [batch]
      exporters: [elasticsearch]
```

On Elastic Cloud Hosted or Elastic Cloud Serverless, replace the `elasticsearch` exporter with an `otlphttp` exporter targeting your Elastic Cloud Managed OTLP Endpoint and passing `Authorization: "ApiKey ${env:ELASTIC_API_KEY}"`.

Using the `prometheus` receiver collects the full `/metrics` surface—including `oliviadb_http_requests_total`, `oliviadb_storage_frozen`, `oliviadb_txn_commits_total`, and `oliviadb_tree_sst_bytes`—while the `otlp` receiver collects request traces.

The exporter writes to Elasticsearch's `traces-*` and `metrics-*` data streams in its default (`otel`) mapping mode, which needs Elasticsearch 8.12 or later.

## 2. Enable OTLP traces on OliviaDB

Point `oliviadb-server` at the collector (set `OLIVIADB_OTLP_METRICS=0` when the collector already scrapes `/metrics`):

```sh
OLIVIADB_OTLP=http/protobuf \
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
OLIVIADB_OTLP_METRICS=0 \
OLIVIADB_TRACE_RATIO=0.1 \
OTEL_SERVICE_NAME=oliviadb \
oliviadb-server --config server.json
```

## Verification

Tested end-to-end in containers with a live OliviaDB server, the OpenTelemetry Collector Contrib container (`otel/opentelemetry-collector-contrib:0.167.0`) scraping `/metrics` over HTTPS and receiving OTLP traces, and an Elasticsearch 9.0.1 container storing the ingested documents in the `traces-*` and `metrics-*` data streams (collector 0.167.0).
