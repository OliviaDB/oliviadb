<!-- SPDX-License-Identifier: Apache-2.0 -->
# PagerDuty (via Alertmanager)

Route alerts from OliviaDB's Prometheus rules (`deploy/monitoring/prometheus/alerts.yml`) to PagerDuty Events API v2 through Prometheus Alertmanager.

See the [Prometheus Alertmanager configuration reference](https://prometheus.io/docs/alerting/latest/configuration/#pagerduty_config) and the [PagerDuty Prometheus integration guide](https://www.pagerduty.com/docs/guides/prometheus-integration-guide/).

## 1. Store the PagerDuty routing key in a file

In PagerDuty, add a **Prometheus** integration to your service and copy its Events API v2 integration (routing) key into a file owned by the Alertmanager user (`chmod 0400`):

```sh
install -m 0400 -o alertmanager /dev/null /etc/alertmanager/secrets/pagerduty-routing-key
# Write the integration key into that file without committing it to version control.
```

## 2. Configure Alertmanager

Use `routing_key_file` so the secret never appears in `alertmanager.yml`. Every alert rule in `deploy/monitoring/prometheus/alerts.yml` carries `severity` (`critical` or `warning`) and a `runbook_url` annotation pointing to the matching runbook section.

```yaml
global:
  resolve_timeout: 5m

route:
  receiver: pagerduty-oliviadb
  group_by: ["alertname", "instance"]
  group_wait: 30s
  group_interval: 5m
  repeat_interval: 4h
  routes:
    - matchers:
        - severity="critical"
      receiver: pagerduty-oliviadb
      repeat_interval: 1h

receivers:
  - name: pagerduty-oliviadb
    pagerduty_configs:
      - routing_key_file: /etc/alertmanager/secrets/pagerduty-routing-key
        send_resolved: true
        severity: '{{ if eq .CommonLabels.severity "critical" }}critical{{ else }}warning{{ end }}'
        description: '{{ .CommonAnnotations.summary }}'
        details:
          instance: '{{ .CommonLabels.instance }}'
          runbook: '{{ .CommonAnnotations.runbook_url }}'
          firing: '{{ .Alerts.Firing | len }}'
```

## 3. Point Prometheus at Alertmanager

Add `alerting` and `rule_files` to `prometheus.yml` alongside the `/metrics` scrape job:

```yaml
alerting:
  alertmanagers:
    - static_configs:
        - targets: ["alertmanager.example.com:9093"]

rule_files:
  - /etc/prometheus/alerts.yml
```

## 4. Validate the configuration

```sh
amtool check-config /etc/alertmanager/alertmanager.yml
promtool check rules /etc/prometheus/alerts.yml
promtool test rules /etc/prometheus/alerts_test.yml
```

## Verification

Tested by validating `alertmanager.yml` with `amtool check-config` (`prom/alertmanager:v0.28.1`) and exercising the alert rules in `deploy/monitoring/prometheus/alerts.yml` with `promtool test rules` (`prom/prometheus:v3.2.1`).
