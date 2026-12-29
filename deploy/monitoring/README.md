<!-- SPDX-License-Identifier: Apache-2.0 -->
# Monitoring an OliviaDB node

Ready-to-use monitoring files for one OliviaDB server node:

* `grafana/dashboards/oliviadb-node.json`: single-node Grafana dashboard (health, requests and errors, native protocol latency, transactions, storage and block cache, compaction and write stalls, continuous PITR archive).
* `prometheus/alerts.yml`: Prometheus alert rules, each linked to a section of the [runbooks](../../docs/runbooks/monitoring.md).
* `prometheus/alerts_test.yml`: unit tests for every alert rule (`promtool test rules`).
* `prometheus/prometheus.yml`: HTTPS scrape configuration reading the admin key from a file and verifying the server certificate.
* `datadog/oliviadb/`: Datadog dashboard, monitors, metric descriptions and an optional Agent check, in the layout of Datadog's integrations-extras repository ([guide](../../docs/monitoring/datadog.md)).
* `docker-compose.yml`: local stack with OliviaDB, Prometheus, and Grafana.

## Try it on a laptop

```sh
cd deploy/monitoring
docker compose up -d
```

Open Grafana at `http://127.0.0.1:3000` (the **OliviaDB — Single Node** dashboard is the home page) and Prometheus at `http://127.0.0.1:9090/alerts`.

To send sample traffic to the local node:

```sh
docker compose cp oliviadb:/data/tls/server.pem /tmp/oliviadb-ca.pem
KEY=$(docker compose exec -T oliviadb cat /data/api-key)
curl -fsS --cacert /tmp/oliviadb-ca.pem -H "Authorization: Bearer $KEY" \
  -H 'Content-Type: application/json' https://127.0.0.1:8443/v1/memory/remember \
  -d '{"step_id":"demo-1","thread":"demo","text":"Ann Lee moved to Lyon.","entities":["Ann Lee"]}'
```

Stop and remove the stack and its volume when done:

```sh
docker compose down -v
```

## Validate alert rules

```sh
docker run --rm --entrypoint /bin/promtool \
  -v "$PWD/prometheus:/etc/prometheus:ro" prom/prometheus:v3.2.1 \
  check rules /etc/prometheus/alerts.yml

docker run --rm --entrypoint /bin/promtool \
  -v "$PWD/prometheus:/etc/prometheus:ro" prom/prometheus:v3.2.1 \
  test rules /etc/prometheus/alerts_test.yml
```

To run the full container suite from the repository root (offline `promtool`, `amtool`, and `otelcol validate` checks plus live Prometheus, Grafana, and OpenTelemetry Collector forwarding against an OliviaDB container):

```sh
sh tools/monitoring-test.sh ghcr.io/oliviadb/oliviadb:0.7.1
```

## Production notes

* Keep the admin key in a separate file owned by the Prometheus user (`chmod 0400`) and mount only that file and the CA certificate into Prometheus, not the whole `/data` volume.
* Disable `GF_AUTH_ANONYMOUS_ENABLED` and set persistent storage for Prometheus and Grafana.
* `/metrics` already has the data directory's disk space (`oliviadb_disk_free_bytes`), the process gauges (`process_*`) and the certificate expiry (`oliviadb_tls_cert_expires_in_seconds`); add `node_exporter` or cAdvisor for the rest of the host. An offline `oliviadb backup` job runs in its own process: monitor it from your scheduler ([textfile metrics](../../docs/observability.md#monitoring-offline-oliviadb-backup-runs)).
