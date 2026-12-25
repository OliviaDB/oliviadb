<!-- SPDX-License-Identifier: Apache-2.0 -->
# Splunk Observability Cloud

Collect OliviaDB metrics and traces with the OpenTelemetry Collector (or the Splunk Distribution of the OpenTelemetry Collector) by scraping `/metrics` over HTTPS and forwarding OTLP traces to your Splunk Observability Cloud realm.

See the Splunk documentation for [sending OTLP data to Splunk Observability Cloud](https://help.splunk.com/en/splunk-observability-cloud/manage-data/other-data-ingestion-methods/other-data-ingestion-methods/send-traces-to-splunk-observability-cloud-using-the-grpc-endpoint) for realm names (`us0`, `us1`, `eu0`, etc.) and `X-SF-Token` ingest token authentication.

Traces go over OTLP/HTTP and metrics through the `signalfx` exporter, as in the [Splunk distribution's own configuration](https://github.com/signalfx/splunk-otel-collector/blob/main/cmd/otelcol/config/collector/otlp_config_linux.yaml): the OTLP gRPC endpoint takes traces only. Nothing on this page was sent to a Splunk account.

## 1. Collector configuration

Store the OliviaDB `admin` API key in a read-only file (`chmod 0400`) and supply your Splunk realm and ingest access token through `SPLUNK_REALM` and `SPLUNK_ACCESS_TOKEN`.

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
  otlphttp/splunk:
    traces_endpoint: "https://ingest.${env:SPLUNK_REALM}.observability.splunkcloud.com/v2/trace/otlp"
    headers:
      X-SF-Token: "${env:SPLUNK_ACCESS_TOKEN}"
  signalfx:
    realm: "${env:SPLUNK_REALM}"
    access_token: "${env:SPLUNK_ACCESS_TOKEN}"

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/splunk]
    metrics:
      receivers: [prometheus]
      processors: [batch]
      exporters: [signalfx]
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

Tested by validating the collector configuration with `otel/opentelemetry-collector-contrib validate` and verifying HTTPS `/metrics` scraping and OTLP trace receipt against a live OliviaDB container.
