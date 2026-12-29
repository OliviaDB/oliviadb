<!-- SPDX-License-Identifier: Apache-2.0 -->
# Google Cloud Monitoring

Collect OliviaDB metrics in Google Cloud Monitoring using the Ops Agent's Prometheus receiver, or forward both scraped metrics and OTLP traces to the Google Cloud Telemetry (OTLP) API using an OpenTelemetry Collector with Application Default Credentials.

See the Google Cloud documentation for the [Ops Agent Prometheus receiver](https://docs.cloud.google.com/monitoring/agent/ops-agent/prometheus) and the [Telemetry (OTLP) API overview](https://docs.cloud.google.com/stackdriver/docs/reference/telemetry/overview).

## 1. Scrape `/metrics` with the Google Cloud Ops Agent

Store the OliviaDB `admin` API key in a file readable only by the Ops Agent user (`chmod 0400`) and verify the server certificate with `tls_config.ca_file`.

Add to `/etc/google-cloud-ops-agent/config.yaml`:

```yaml
metrics:
  receivers:
    prom_oliviadb:
      type: prometheus
      config:
        scrape_configs:
          - job_name: oliviadb
            scrape_interval: 30s
            metrics_path: /metrics
            scheme: https
            authorization:
              type: Bearer
              credentials_file: /etc/google-cloud-ops-agent/oliviadb-admin-key
            tls_config:
              ca_file: /etc/google-cloud-ops-agent/oliviadb-ca.pem
            static_configs:
              - targets: ["127.0.0.1:8443"]
  service:
    pipelines:
      prom_pipeline:
        receivers:
          - prom_oliviadb
```

Restart the Ops Agent (`sudo systemctl restart google-cloud-ops-agent`). Scraped metrics such as `oliviadb_http_requests_total`, `oliviadb_storage_frozen`, `oliviadb_txn_commits_total`, and `oliviadb_tree_sst_bytes` become queryable with PromQL in Cloud Monitoring.

## 2. Forward OTLP traces and metrics to `telemetry.googleapis.com`

Enable the Telemetry API (`gcloud services enable telemetry.googleapis.com`) and run an OpenTelemetry Collector authenticated via Workload Identity or the instance's service account (`googleclientauth`):

```yaml
extensions:
  googleclientauth: {}

receivers:
  otlp:
    protocols:
      http:
        endpoint: 127.0.0.1:4318
  prometheus:
    config:
      scrape_configs:
        - job_name: oliviadb
          scrape_interval: 30s
          metrics_path: /metrics
          scheme: https
          authorization:
            type: Bearer
            credentials_file: /etc/otel/secrets/oliviadb-admin-key
          tls_config:
            ca_file: /etc/otel/certs/oliviadb-ca.pem
          static_configs:
            - targets: ["127.0.0.1:8443"]

processors:
  batch: {}

exporters:
  otlphttp/gcp:
    encoding: proto
    endpoint: https://telemetry.googleapis.com
    auth:
      authenticator: googleclientauth

service:
  extensions: [googleclientauth]
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/gcp]
    metrics:
      receivers: [prometheus]
      processors: [batch]
      exporters: [otlphttp/gcp]
```

## Verification

Tested by validating the collector configuration with `otel/opentelemetry-collector-contrib:0.167.0 validate` and verifying HTTPS `/metrics` scraping and OTLP trace receipt against a live OliviaDB container.
