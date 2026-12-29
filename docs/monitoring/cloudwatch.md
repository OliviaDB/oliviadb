<!-- SPDX-License-Identifier: Apache-2.0 -->
# Amazon CloudWatch

Collect OliviaDB metrics in Amazon CloudWatch with the CloudWatch Agent's Prometheus scraper, and forward OTLP metrics and traces to the CloudWatch and X-Ray OTLP endpoints authenticated with AWS Signature Version 4 (IAM role).

See the AWS documentation for [scraping Prometheus metrics with the CloudWatch agent](https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/CloudWatch-Agent-PrometheusEC2.html) and [Amazon CloudWatch OTLP endpoints](https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/CloudWatch-OTLPEndpoint.html).

## 1. Scrape `/metrics` with the CloudWatch Agent

Place the OliviaDB `admin` key in a file readable only by the agent user (`chmod 0400`) and verify the server certificate with `ca_file`.

The `opentelemetry` section below needs CloudWatch agent 1.300070.0 or later.

Save `/opt/aws/amazon-cloudwatch-agent/etc/prometheus.yaml`:

```yaml
global:
  scrape_interval: 1m
  scrape_timeout: 10s

scrape_configs:
  - job_name: oliviadb
    scheme: https
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials_file: /opt/aws/amazon-cloudwatch-agent/etc/oliviadb-admin-key
    tls_config:
      ca_file: /opt/aws/amazon-cloudwatch-agent/etc/oliviadb-ca.pem
    static_configs:
      - targets: ["127.0.0.1:8443"]
```

Reference it from `/opt/aws/amazon-cloudwatch-agent/etc/amazon-cloudwatch-agent.json`:

```json
{
  "opentelemetry": {
    "collect": {
      "prometheus": {
        "config_path": "/opt/aws/amazon-cloudwatch-agent/etc/prometheus.yaml"
      }
    }
  }
}
```

Apply and start the agent on Linux:

```sh
sudo /opt/aws/amazon-cloudwatch-agent/bin/amazon-cloudwatch-agent-ctl \
  -a fetch-config -m ec2 \
  -c file:/opt/aws/amazon-cloudwatch-agent/etc/amazon-cloudwatch-agent.json -s
```

In CloudWatch Query Studio, query metrics such as `oliviadb_http_requests_total`, `oliviadb_storage_frozen`, and `oliviadb_txn_commits_total` with PromQL.

## 2. Forward OTLP traces and metrics with SigV4 (OpenTelemetry Collector)

If you run an OpenTelemetry Collector on AWS with an IAM role, sign OTLP/HTTP exports with the `sigv4auth` extension (no static access keys in the configuration):

```yaml
extensions:
  sigv4auth/monitoring:
    region: "${env:AWS_REGION}"
    service: monitoring
  sigv4auth/xray:
    region: "${env:AWS_REGION}"
    service: xray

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
  otlphttp/cw-metrics:
    endpoint: "https://monitoring.${env:AWS_REGION}.amazonaws.com"
    auth:
      authenticator: sigv4auth/monitoring
  otlphttp/cw-traces:
    endpoint: "https://xray.${env:AWS_REGION}.amazonaws.com"
    auth:
      authenticator: sigv4auth/xray

service:
  extensions: [sigv4auth/monitoring, sigv4auth/xray]
  pipelines:
    metrics:
      receivers: [prometheus]
      processors: [batch]
      exporters: [otlphttp/cw-metrics]
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/cw-traces]
```

## Verification

Tested by validating the Prometheus scrape configuration with `promtool check config` and the SigV4 OpenTelemetry Collector configuration with `otel/opentelemetry-collector-contrib:0.167.0 validate`, and verifying HTTPS `/metrics` scraping against a live OliviaDB container.
