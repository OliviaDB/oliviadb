#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Repeatable container test of the monitoring assets and guides (deploy/monitoring/,
# docs/monitoring/*.md, docs/runbooks/monitoring.md):
# - Offline validation (--network none, in parallel):
#   * promtool check config / check rules / test rules on deploy/monitoring/prometheus/
#   * promtool check config / check rules on docs/runbooks/monitoring.md and
#     docs/monitoring/cloudwatch.md
#   * amtool check-config on the PagerDuty Alertmanager config in docs/monitoring/pagerduty.md
#   * otelcol validate on every OpenTelemetry Collector config extracted from docs/monitoring/*.md
# - Live stack (side by side with offline validation, PID-scoped containers/network/volume,
#   Docker-chosen loopback ports, bounded waits):
#   * Live OliviaDB container scraped over HTTPS by Prometheus using our verbatim
#     deploy/monitoring/prometheus/prometheus.yml and alerts.yml; target is up and every metric
#     used by the dashboard, alert rules and runbook is scraped or in the shared conditional list
#     (open/crates/oliviadb-server/tests/monitoring_assets.json)
#   * Grafana provisioned verbatim from deploy/monitoring/grafana/: dashboard found via its API,
#     and every panel query accepted by Prometheus via Grafana's datasource proxy (no error;
#     empty allowed only where conditional)
#   * OpenTelemetry Collector receiving OTLP traces and metrics from the live server (and
#     scraping /metrics over HTTPS) and forwarding both to a second local OTLP receiver;
#     nothing leaves the machine.
#
#   tools/monitoring-test.sh [IMAGE]
#   OLIVIADB_IMAGE=name tools/monitoring-test.sh
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE="${1:-${OLIVIADB_IMAGE:-oliviadb-allinone:test}}"
PROM_IMAGE="${OLIVIADB_PROM_IMAGE:-prom/prometheus:v3.2.1}"
ALERTMANAGER_IMAGE="${OLIVIADB_ALERTMANAGER_IMAGE:-prom/alertmanager:v0.28.1}"
GRAFANA_IMAGE="${OLIVIADB_GRAFANA_IMAGE:-grafana/grafana-oss:11.5.2}"
OTEL_IMAGE="${OLIVIADB_OTEL_IMAGE:-otel/opentelemetry-collector-contrib:0.167.0}"
MANIFEST="$ROOT/open/crates/oliviadb-server/tests/monitoring_assets.json"

TAG="oliviadbmon$$"
NET="$TAG-net"
VOL="$TAG-data"
C_OLIVIA="$TAG-oliviadb"
C_PROM="$TAG-prometheus"
C_GRAF="$TAG-grafana"
C_OTEL="$TAG-otel"
C_SINK="$TAG-sink"
WORK=$(mktemp -d "${TMPDIR:-/tmp}/$TAG.XXXXXX")
OFFLINE_PID=""

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
ok() { echo "ok   $*"; }

cleanup() {
  if [ -n "$OFFLINE_PID" ]; then
    kill "$OFFLINE_PID" >/dev/null 2>&1 || true
    wait "$OFFLINE_PID" >/dev/null 2>&1 || true
  fi
  # Remove only this run's containers (including any short-lived validation containers).
  VAL_NAMES=$(cat "$WORK/val-containers.txt" 2>/dev/null || true)
  # shellcheck disable=SC2086
  docker rm -f "$C_OLIVIA" "$C_PROM" "$C_GRAF" "$C_OTEL" "$C_SINK" $VAL_NAMES >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm "$VOL" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

[ -f "$MANIFEST" ] || fail "missing shared manifest $MANIFEST"
docker image inspect "$IMAGE" >/dev/null 2>&1 ||
  fail "image $IMAGE not found locally (build it with tools/docker-test.sh or pass an image name)"

START_EPOCH=$(python3 -c 'import time; print(f"{time.monotonic():.3f}")')

# ---------------------------------------------------------------------------
# Branch A (background): offline promtool / amtool / otelcol validations
# All run with --network none so nothing leaves the machine.
# ---------------------------------------------------------------------------
python3 - "$ROOT" "$WORK" "$TAG" "$MANIFEST" "$PROM_IMAGE" "$ALERTMANAGER_IMAGE" "$OTEL_IMAGE" >"$WORK/offline.log" 2>&1 <<'PY' &
import concurrent.futures
import json
import pathlib
import re
import subprocess
import sys

root = pathlib.Path(sys.argv[1])
work = pathlib.Path(sys.argv[2])
tag = sys.argv[3]
manifest = json.loads(pathlib.Path(sys.argv[4]).read_text(encoding="utf-8"))
prom_img, am_img, otel_img = sys.argv[5], sys.argv[6], sys.argv[7]

val_dir = work / "val"
val_dir.mkdir(parents=True, exist_ok=True)
(val_dir / "admin-key").write_text("example-admin-key-not-a-secret\n", encoding="utf-8")
(val_dir / "ca.pem").write_text("example-ca-placeholder\n", encoding="utf-8")
(val_dir / "routing-key").write_text("00000000000000000000000000000000\n", encoding="utf-8")

# Track exact validation container names so the EXIT/INT trap can remove them on interrupt.
val_containers = []
def cname(suffix):
    n = f"{tag}-val-{suffix}"
    val_containers.append(n)
    return n

def extract_yaml_blocks(md_text):
    return re.findall(r"```yaml\r?\n(.*?)```", md_text, re.S)

def extract_tagged_block(md_text, marker):
    m = re.search(rf"<!--\s*test:\s*{re.escape(marker)}\s*-->\s*```yaml\r?\n(.*?)```", md_text, re.S)
    return m.group(1) if m else None

jobs = []  # list of (label, source_file, cmd)

# 1. deploy/monitoring/prometheus/
jobs.append((
    "promtool check config deploy/monitoring/prometheus/prometheus.yml",
    "deploy/monitoring/prometheus/prometheus.yml",
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("prom-cfg"),
        "--entrypoint", "/bin/promtool",
        "-v", f"{root}/deploy/monitoring/prometheus:/etc/prometheus:ro",
        "-v", f"{val_dir}/admin-key:/run/oliviadb/admin-key:ro",
        "-v", f"{val_dir}/ca.pem:/run/oliviadb/tls/server.pem:ro",
        prom_img, "check", "config", "/etc/prometheus/prometheus.yml",
    ],
))
jobs.append((
    "promtool check rules deploy/monitoring/prometheus/alerts.yml",
    "deploy/monitoring/prometheus/alerts.yml",
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("prom-rules"),
        "--entrypoint", "/bin/promtool",
        "-v", f"{root}/deploy/monitoring/prometheus:/etc/prometheus:ro",
        prom_img, "check", "rules", "/etc/prometheus/alerts.yml",
    ],
))
jobs.append((
    "promtool test rules deploy/monitoring/prometheus/alerts_test.yml",
    "deploy/monitoring/prometheus/alerts_test.yml",
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("prom-test"),
        "--entrypoint", "/bin/promtool",
        "-v", f"{root}/deploy/monitoring/prometheus:/etc/prometheus:ro",
        prom_img, "test", "rules", "/etc/prometheus/alerts_test.yml",
    ],
))

# 2. docs/runbooks/monitoring.md scrape.yml and alerts.yml
rb_rel = "docs/runbooks/monitoring.md"
rb_text = (root / rb_rel).read_text(encoding="utf-8")
rb_scrape = extract_tagged_block(rb_text, "guide-rb-monitor/scrape.yml")
rb_alerts = extract_tagged_block(rb_text, "guide-rb-monitor/alerts.yml")
if not rb_scrape:
    sys.exit(f"FAIL: {rb_rel}: missing guide-rb-monitor/scrape.yml YAML block")
if not rb_alerts:
    sys.exit(f"FAIL: {rb_rel}: missing guide-rb-monitor/alerts.yml YAML block")
(val_dir / "rb-scrape.yml").write_text(rb_scrape, encoding="utf-8")
(val_dir / "rb-alerts.yml").write_text(rb_alerts, encoding="utf-8")
jobs.append((
    f"promtool check config {rb_rel} (scrape.yml)",
    rb_rel,
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("rb-scrape"),
        "--entrypoint", "/bin/promtool",
        "-v", f"{val_dir}/rb-scrape.yml:/etc/prometheus/scrape.yml:ro",
        "-v", f"{val_dir}/admin-key:/etc/prometheus/oliviadb-ops-key:ro",
        "-v", f"{val_dir}/ca.pem:/etc/prometheus/oliviadb-ca.pem:ro",
        prom_img, "check", "config", "/etc/prometheus/scrape.yml",
    ],
))
jobs.append((
    f"promtool check rules {rb_rel} (alerts.yml)",
    rb_rel,
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("rb-alerts"),
        "--entrypoint", "/bin/promtool",
        "-v", f"{val_dir}/rb-alerts.yml:/etc/prometheus/alerts.yml:ro",
        prom_img, "check", "rules", "/etc/prometheus/alerts.yml",
    ],
))

# 3. docs/monitoring/pagerduty.md -> amtool check-config
pd_rel = "docs/monitoring/pagerduty.md"
pd_blocks = extract_yaml_blocks((root / pd_rel).read_text(encoding="utf-8"))
am_blocks = [b for b in pd_blocks if "receivers:" in b and "route:" in b]
if not am_blocks:
    sys.exit(f"FAIL: {pd_rel}: no Alertmanager YAML configuration block found")
(val_dir / "alertmanager.yml").write_text(am_blocks[0], encoding="utf-8")
jobs.append((
    f"amtool check-config {pd_rel}",
    pd_rel,
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("am-cfg"),
        "--entrypoint", "/bin/amtool",
        "-v", f"{val_dir}/alertmanager.yml:/etc/alertmanager/alertmanager.yml:ro",
        "-v", f"{val_dir}/routing-key:/etc/alertmanager/secrets/pagerduty-routing-key:ro",
        am_img, "check-config", "/etc/alertmanager/alertmanager.yml",
    ],
))

# 4. docs/monitoring/cloudwatch.md section 1 -> promtool check config
cw_rel = "docs/monitoring/cloudwatch.md"
cw_blocks = extract_yaml_blocks((root / cw_rel).read_text(encoding="utf-8"))
cw_prom = [b for b in cw_blocks if "scrape_configs:" in b and "exporters:" not in b and "pipelines:" not in b]
if not cw_prom:
    sys.exit(f"FAIL: {cw_rel}: no Prometheus scrape YAML block found")
(val_dir / "cw-prom.yml").write_text(cw_prom[0], encoding="utf-8")
jobs.append((
    f"promtool check config {cw_rel}",
    cw_rel,
    [
        "docker", "run", "--rm", "--network", "none", "--name", cname("cw-prom"),
        "--entrypoint", "/bin/promtool",
        "-v", f"{val_dir}/cw-prom.yml:/etc/prometheus/prometheus.yaml:ro",
        "-v", f"{val_dir}/admin-key:/opt/aws/amazon-cloudwatch-agent/etc/oliviadb-admin-key:ro",
        "-v", f"{val_dir}/ca.pem:/opt/aws/amazon-cloudwatch-agent/etc/oliviadb-ca.pem:ro",
        prom_img, "check", "config", "/etc/prometheus/prometheus.yaml",
    ],
))

# 5. Every OpenTelemetry Collector YAML block across docs/monitoring/*.md
expected_guides = manifest["expected_guides"]
otel_guides = set(manifest["otel_collector_guides"])
for g in expected_guides:
    gp = root / "docs/monitoring" / g
    if not gp.is_file():
        sys.exit(f"FAIL: docs/monitoring/{g}: guide listed in monitoring_assets.json is missing")

otel_env = [
    "-e", "AWS_REGION=us-east-1",
    "-e", "AWS_ACCESS_KEY_ID=example",
    "-e", "AWS_SECRET_ACCESS_KEY=example",
    "-e", "DYNATRACE_OTLP_ENDPOINT=https://example.live.dynatrace.com/api/v2/otlp",
    "-e", "DYNATRACE_API_TOKEN=example-token",
    "-e", "ELASTICSEARCH_ENDPOINT=https://elastic.example.com:9200",
    "-e", "ELASTIC_API_KEY=example-key",
    "-e", "HONEYCOMB_API_KEY=example-key",
    "-e", "NEW_RELIC_LICENSE_KEY=example-key",
    "-e", "SPLUNK_REALM=us0",
    "-e", "SPLUNK_ACCESS_TOKEN=example-token",
]

def is_otel_block(block):
    # Exclude Google Cloud Ops Agent config (top-level `metrics:` wrapper) and Alertmanager config.
    if re.search(r"^metrics:\s*$", block, re.M):
        return False
    if re.search(r"^route:\s*$", block, re.M):
        return False
    return bool(re.search(r"^(?:exporters|processors|extensions|pipelines):", block, re.M)
                or ("pipelines:" in block and "service:" in block))

for md in sorted((root / "docs/monitoring").glob("*.md")):
    rel = f"docs/monitoring/{md.name}"
    blocks = extract_yaml_blocks(md.read_text(encoding="utf-8"))
    found = 0
    for idx, b in enumerate(blocks):
        if not is_otel_block(b):
            continue
        found += 1
        cfg = val_dir / f"otel-{md.stem}-{idx}.yaml"
        cfg.write_text(b, encoding="utf-8")
        jobs.append((
            f"otelcol validate {rel} (block {idx + 1})",
            rel,
            [
                "docker", "run", "--rm", "--network", "none",
                "--name", cname(f"otel-{md.stem}-{idx}"),
                *otel_env,
                "-v", f"{cfg}:/etc/otel/config.yaml:ro",
                "-v", f"{val_dir}/admin-key:/etc/otel/secrets/oliviadb-admin-key:ro",
                "-v", f"{val_dir}/ca.pem:/etc/otel/certs/oliviadb-ca.pem:ro",
                "-v", f"{val_dir}/ca.pem:/etc/otel/certs/elastic-ca.pem:ro",
                otel_img, "validate", "--config=/etc/otel/config.yaml",
            ],
        ))
    if md.name in otel_guides and found == 0:
        sys.exit(f"FAIL: {rel}: expected an OpenTelemetry Collector YAML configuration block, found none")

(work / "val-containers.txt").write_text(" ".join(val_containers), encoding="utf-8")

def run_job(job):
    label, src, cmd = job
    r = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    return label, src, r.returncode, (r.stdout + r.stderr).strip()

failures = []
with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
    for label, src, rc, out in pool.map(run_job, jobs):
        if rc != 0:
            failures.append(f"FAIL: {src}: {label} exited {rc}:\n{out}")
        else:
            print(f"ok   {label}")

if failures:
    for f in failures:
        print(f, file=sys.stderr)
    sys.exit(1)
PY
OFFLINE_PID=$!

# ---------------------------------------------------------------------------
# Branch B (foreground, concurrent with Branch A): live container stack
# ---------------------------------------------------------------------------
mkdir -p "$WORK/sink-out"
chmod 777 "$WORK/sink-out"

cat >"$WORK/schema.olv" <<'OLV'
schema m version 1
aggregate Item {
    key id: string(16)
    1 label: string(32)
}
index item_by_label on Item(label) async
profile ops for service "ops" {
    get Item/{id}/**
    list Item limit 100
    insert Item
}
OLV

cat >"$WORK/sink-config.yaml" <<'YAML'
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
exporters:
  file/traces:
    path: /sink/traces.json
    flush_interval: 1s
  file/metrics:
    path: /sink/metrics.json
    flush_interval: 1s
service:
  pipelines:
    traces:
      receivers: [otlp]
      exporters: [file/traces]
    metrics:
      receivers: [otlp]
      exporters: [file/metrics]
YAML

cat >"$WORK/otel-config.yaml" <<'YAML'
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
  prometheus:
    config:
      scrape_configs:
        - job_name: oliviadb
          scrape_interval: 3s
          metrics_path: /metrics
          scheme: https
          authorization:
            type: Bearer
            credentials_file: /run/oliviadb/admin-key
          tls_config:
            ca_file: /run/oliviadb/tls/server.pem
          static_configs:
            - targets: ["oliviadb:8443"]
processors:
  batch:
    timeout: 1s
exporters:
  otlphttp/local:
    endpoint: http://otel-sink:4318
service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp/local]
    metrics:
      receivers: [otlp, prometheus]
      processors: [batch]
      exporters: [otlphttp/local]
YAML

docker network create "$NET" >/dev/null
docker volume create "$VOL" >/dev/null

# Start the second local OTLP receiver and the live OliviaDB node side by side.
docker run -d --name "$C_SINK" --network "$NET" --network-alias otel-sink \
  -v "$WORK/sink-config.yaml:/etc/otel/config.yaml:ro" \
  -v "$WORK/sink-out:/sink:rw" \
  "$OTEL_IMAGE" --config=/etc/otel/config.yaml >/dev/null

docker run -d --name "$C_OLIVIA" --network "$NET" --network-alias oliviadb \
  -p 127.0.0.1::8443 \
  -v "$VOL:/data" \
  -v "$WORK/schema.olv:/etc/oliviadb/schema.olv:ro" \
  -e OLIVIADB_ADMIN_KEY=1 \
  -e OLIVIADB_NATIVE=1 \
  -e OLIVIADB_TLS_NAME=oliviadb \
  -e OLIVIADB_DEMO=0 \
  -e OLIVIADB_SQL=0 \
  -e OLIVIADB_PRINCIPAL=ops \
  -e OLIVIADB_ADMIN_PRINCIPAL=ops \
  -e OLIVIADB_SCHEMA=/etc/oliviadb/schema.olv \
  -e OLIVIADB_MEMTABLE_MB=64 \
  -e OLIVIADB_AUDIT_LOG=audit.jsonl \
  -e OLIVIADB_OTLP=http/protobuf \
  -e OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318 \
  -e OLIVIADB_TRACE_RATIO=1 \
  -e OTEL_SERVICE_NAME=oliviadb \
  -e OTEL_METRIC_EXPORT_INTERVAL=2000 \
  "$IMAGE" >/dev/null

# Wait for OliviaDB to become healthy (60 s limit).
i=0
until [ "$(docker inspect -f '{{.State.Health.Status}}' "$C_OLIVIA")" = "healthy" ]; do
  i=$((i + 1))
  [ "$i" -lt 120 ] || { docker logs "$C_OLIVIA" 2>&1 | tail -20 >&2; fail "oliviadb not healthy after 60 s"; }
  [ "$(docker inspect -f '{{.State.Running}}' "$C_OLIVIA")" = "true" ] ||
    { docker logs "$C_OLIVIA" 2>&1 | tail -20 >&2; fail "oliviadb stopped"; }
  sleep 0.5
done
ok "live oliviadb container healthy ($IMAGE)"

# Start Prometheus (verbatim deploy/monitoring/prometheus/), Grafana (verbatim
# deploy/monitoring/grafana/), and the OpenTelemetry Collector side by side.
docker run -d --name "$C_PROM" --user 10001:10001 \
  --network "$NET" --network-alias prometheus \
  -p 127.0.0.1::9090 \
  -v "$ROOT/deploy/monitoring/prometheus/prometheus.yml:/etc/prometheus/prometheus.yml:ro" \
  -v "$ROOT/deploy/monitoring/prometheus/alerts.yml:/etc/prometheus/alerts.yml:ro" \
  -v "$VOL:/run/oliviadb:ro" \
  "$PROM_IMAGE" \
  --config.file=/etc/prometheus/prometheus.yml \
  --storage.tsdb.path=/tmp/prometheus >/dev/null

docker run -d --name "$C_GRAF" \
  --network "$NET" --network-alias grafana \
  -p 127.0.0.1::3000 \
  -e GF_AUTH_ANONYMOUS_ENABLED=true \
  -e GF_AUTH_ANONYMOUS_ORG_ROLE=Viewer \
  -e GF_DASHBOARDS_DEFAULT_HOME_DASHBOARD_PATH=/var/lib/grafana/dashboards/oliviadb-node.json \
  -v "$ROOT/deploy/monitoring/grafana/provisioning/datasources:/etc/grafana/provisioning/datasources:ro" \
  -v "$ROOT/deploy/monitoring/grafana/provisioning/dashboards:/etc/grafana/provisioning/dashboards:ro" \
  -v "$ROOT/deploy/monitoring/grafana/dashboards:/var/lib/grafana/dashboards:ro" \
  "$GRAFANA_IMAGE" >/dev/null

docker run -d --name "$C_OTEL" --user 10001:10001 \
  --network "$NET" --network-alias otel-collector \
  -v "$WORK/otel-config.yaml:/etc/otel/config.yaml:ro" \
  -v "$VOL:/run/oliviadb:ro" \
  "$OTEL_IMAGE" --config=/etc/otel/config.yaml >/dev/null

OLIVIA_ADDR=$(docker port "$C_OLIVIA" 8443/tcp | head -n 1)
PROM_ADDR=$(docker port "$C_PROM" 9090/tcp | head -n 1)
GRAF_ADDR=$(docker port "$C_GRAF" 3000/tcp | head -n 1)
docker cp "$C_OLIVIA:/data/tls/server.pem" "$WORK/server.pem" >/dev/null
API_KEY=$(docker exec "$C_OLIVIA" cat /data/api-key)
ADMIN_KEY=$(docker exec "$C_OLIVIA" cat /data/admin-key)

# Wait for both OTel collectors to be ready (30 s limit) before sending the traced request.
for CNAME in "$C_SINK" "$C_OTEL"; do
  i=0
  until docker logs "$CNAME" 2>&1 | grep -q "Everything is ready"; do
    i=$((i + 1))
    [ "$i" -lt 60 ] || { docker logs "$CNAME" 2>&1 | tail -20 >&2; fail "$CNAME not ready after 30 s"; }
    [ "$(docker inspect -f '{{.State.Running}}' "$CNAME")" = "true" ] ||
      { docker logs "$CNAME" 2>&1 | tail -20 >&2; fail "$CNAME stopped"; }
    sleep 0.5
  done
done

# Exercise HTTP (with W3C traceparent), aggregate + async index + type stats, SQL, DL/I, MCP,
# and online baseline backup so metrics and traces flow through the live stack.
TRACE_ID="4bf92f3577b34da6a3ce929d0e0e4736"
curl_olivia() {
  method=$1; path=$2; key=$3; shift 3
  curl -sS --max-time 10 --cacert "$WORK/server.pem" -X "$method" \
    -H "Authorization: Bearer $key" -H "Content-Type: application/json" \
    "$@" "https://$OLIVIA_ADDR$path"
}
[ "$(curl_olivia POST /v1/memory/remember "$API_KEY" \
  -H "traceparent: 00-$TRACE_ID-00f067aa0ba902b7-01" \
  -d '{"step_id":"mon-1","thread":"mon","text":"Monitoring check.","entities":["Monitor"]}' \
  -o /dev/null -w '%{http_code}')" = "200" ] || fail "POST /v1/memory/remember failed"
[ "$(curl_olivia POST /v1/aggregates/Item/i1 "$API_KEY" \
  -d '{"fields":{"label":"alpha"}}' \
  -o /dev/null -w '%{http_code}')" = "201" ] || fail "POST /v1/aggregates/Item/i1 failed"
[ "$(curl_olivia GET '/v1/admin/stats/types?refresh=1' "$ADMIN_KEY" \
  -o /dev/null -w '%{http_code}')" = "200" ] || fail "GET /v1/admin/stats/types?refresh=1 failed"
[ "$(curl_olivia POST /v1/memory/query "$API_KEY" \
  -d '{"sql":"SELECT id FROM memory.episodes"}' \
  -o /dev/null -w '%{http_code}')" = "200" ] || fail "POST /v1/memory/query failed"
curl_olivia GET /v1/dli/NOSUCH/SEG "$API_KEY" -o /dev/null || true
[ "$(curl_olivia POST /mcp "$API_KEY" \
  -H 'Accept: application/json, text/event-stream' \
  -H 'mcp-protocol-version: 2026-07-28' \
  -H 'mcp-method: tools/call' \
  -H 'mcp-name: memory_remember' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"},"name":"memory_remember","arguments":{"text":"mcp probe","thread":"t","step_id":"s"}}}' \
  -o /dev/null -w '%{http_code}')" = "200" ] || fail "POST /mcp tools/call failed"
[ "$(curl_olivia POST /v1/admin/pitr/begin "$ADMIN_KEY" \
  -d '{"out":"/tmp/pitr-base"}' \
  -o /dev/null -w '%{http_code}')" = "200" ] || fail "POST /v1/admin/pitr/begin failed"
ok "live traffic exercised (HTTP + traceparent, aggregate/type stats, SQL, DL/I, MCP, backup)"

# Wait for Prometheus target up and >= 2 scrapes after traffic (45 s limit), Grafana ready (45 s
# limit), and OTel sink trace + metrics receipt (30 s limit), then verify all assertions.
python3 - "$ROOT" "$WORK" "$MANIFEST" "$PROM_ADDR" "$GRAF_ADDR" "$TRACE_ID" "$C_OTEL" <<'PY'
import json
import pathlib
import re
import subprocess
import sys
import time
import urllib.parse
import urllib.request

root = pathlib.Path(sys.argv[1])
work = pathlib.Path(sys.argv[2])
manifest = json.loads(pathlib.Path(sys.argv[3]).read_text(encoding="utf-8"))
prom_addr = sys.argv[4]
graf_addr = sys.argv[5]
trace_id = sys.argv[6]
c_otel = sys.argv[7]

def http_get_json(url, timeout=5):
    with urllib.request.urlopen(url, timeout=timeout) as resp:
        return resp.status, json.loads(resp.read().decode("utf-8"))

def extract_oliviadb_tokens(text):
    # Matches extract_oliviadb_tokens() in open/crates/oliviadb-server/tests/monitoring_assets.rs.
    out = set()
    for m in re.finditer(r"(?<![A-Za-z0-9_])((?:oliviadb_|process_)[a-z0-9_]+)(\*?)", text):
        tok, star = m.group(1), m.group(2)
        if star or tok.endswith("_"):
            continue
        if tok == "oliviadb_cli_backup" or tok.startswith("oliviadb_cli_backup_"):
            continue
        out.add(tok)
    return out

# 1. Wait for Prometheus target up + >= 2 scrapes of post-traffic series (45 s limit).
deadline = time.monotonic() + 45
target_up = False
scrapes_ready = False
while time.monotonic() < deadline:
    try:
        if not target_up:
            _, td = http_get_json(f"http://{prom_addr}/api/v1/targets")
            for t in td.get("data", {}).get("activeTargets", []):
                if t.get("labels", {}).get("job") == "oliviadb" and t.get("health") == "up":
                    target_up = True
                    break
        if target_up:
            q = urllib.parse.quote("count_over_time(oliviadb_backup_last_timestamp_seconds[5m])")
            _, qd = http_get_json(f"http://{prom_addr}/api/v1/query?query={q}")
            res = qd.get("data", {}).get("result", [])
            if res and float(res[0]["value"][1]) >= 2:
                scrapes_ready = True
                break
    except Exception:
        pass
    time.sleep(0.5)

if not target_up:
    sys.exit("FAIL: Prometheus target job='oliviadb' did not become up within 45 s")
if not scrapes_ready:
    sys.exit("FAIL: Prometheus did not complete 2 scrapes of post-traffic metrics within 45 s")

_, rules_data = http_get_json(f"http://{prom_addr}/api/v1/rules")
rule_groups = rules_data.get("data", {}).get("groups", [])
loaded_rules = sum(len(g.get("rules", [])) for g in rule_groups)
if loaded_rules < 19:
    sys.exit(f"FAIL: deploy/monitoring/prometheus/alerts.yml: Prometheus loaded only {loaded_rules} rules (expected >= 19)")

_, names_data = http_get_json(f"http://{prom_addr}/api/v1/label/__name__/values")
scraped = set(names_data.get("data", []))
conditional = set(manifest["conditional_metrics"].keys())
print(f"ok   Prometheus target up, {loaded_rules} alert rules loaded, {len(scraped)} metrics scraped")

# Check every metric in dashboard, alert rules, and runbook alerts block against scraped + conditional.
missing = []
def check_file_metrics(rel_path, text):
    for tok in sorted(extract_oliviadb_tokens(text)):
        if tok not in scraped and tok not in conditional:
            missing.append(
                f"FAIL: {rel_path}: metric '{tok}' is neither scraped by Prometheus "
                f"nor listed as conditional in open/crates/oliviadb-server/tests/monitoring_assets.json"
            )

dash_rel = "deploy/monitoring/grafana/dashboards/oliviadb-node.json"
alerts_rel = "deploy/monitoring/prometheus/alerts.yml"
rb_rel = "docs/runbooks/monitoring.md"
dash_text = (root / dash_rel).read_text(encoding="utf-8")
alerts_text = (root / alerts_rel).read_text(encoding="utf-8")
rb_text = (root / rb_rel).read_text(encoding="utf-8")
rb_alerts_m = re.search(r"<!--\s*test:\s*guide-rb-monitor/alerts\.yml\s*-->\s*```yaml\r?\n(.*?)```", rb_text, re.S)
check_file_metrics(dash_rel, dash_text)
check_file_metrics(alerts_rel, alerts_text)
if rb_alerts_m:
    check_file_metrics(rb_rel, rb_alerts_m.group(1))
if missing:
    for line in missing:
        print(line, file=sys.stderr)
    sys.exit(1)
print("ok   every metric in dashboard, alerts.yml and runbook alerts is live in Prometheus or conditional")

# 2. Wait for Grafana ready and verify provisioned dashboard + every panel query via Grafana proxy.
deadline = time.monotonic() + 45
graf_ready = False
while time.monotonic() < deadline:
    try:
        st, _ = http_get_json(f"http://{graf_addr}/api/health")
        if st == 200:
            graf_ready = True
            break
    except Exception:
        pass
    time.sleep(0.5)
if not graf_ready:
    sys.exit("FAIL: Grafana did not become healthy within 45 s")

# Grafana answers /api/health before it has read its provisioned dashboards: ask until it has.
while True:
    _, search = http_get_json(f"http://{graf_addr}/api/search?query=OliviaDB")
    if any(d.get("uid") == "oliviadb-single-node" for d in search) or time.monotonic() >= deadline:
        break
    time.sleep(0.5)
if not any(d.get("uid") == "oliviadb-single-node" for d in search):
    sys.exit(f"FAIL: Grafana API did not find provisioned dashboard 'oliviadb-single-node' (got {search})")
_, dash_resp = http_get_json(f"http://{graf_addr}/api/dashboards/uid/oliviadb-single-node")
dash_obj = dash_resp.get("dashboard", {})
panels = [p for p in dash_obj.get("panels", []) if p.get("type") != "row"]
if len(panels) < 10:
    sys.exit(f"FAIL: {dash_rel}: Grafana returned only {len(panels)} non-row panels")

cond_filters = {(c["panel_id"], c["ref_id"]) for c in manifest.get("conditional_panel_filters", [])}
panel_failures = []
checked_targets = 0
non_empty_targets = 0
for p in panels:
    pid = p.get("id")
    title = p.get("title", "?")
    for t in p.get("targets", []):
        ref = t.get("refId", "?")
        expr = t.get("expr", "")
        checked_targets += 1
        q = expr.replace("$instance", ".*").replace("$__rate_interval", "1m")
        url = f"http://{graf_addr}/api/datasources/proxy/uid/prometheus/api/v1/query?query={urllib.parse.quote(q)}"
        try:
            st, res = http_get_json(url, timeout=10)
        except Exception as exc:
            panel_failures.append(f"FAIL: {dash_rel}: panel {pid} ({title}) [{ref}] query error: {exc} (expr: {expr})")
            continue
        if st != 200 or res.get("status") != "success":
            panel_failures.append(f"FAIL: {dash_rel}: panel {pid} ({title}) [{ref}] Prometheus error: {res} (expr: {expr})")
            continue
        series = res.get("data", {}).get("result", [])
        if series:
            non_empty_targets += 1
        else:
            q_metrics = extract_oliviadb_tokens(expr)
            is_cond = bool(q_metrics & conditional) or ((pid, ref) in cond_filters)
            if not is_cond:
                panel_failures.append(
                    f"FAIL: {dash_rel}: panel {pid} ({title}) [{ref}] returned empty result "
                    f"for non-conditional query: {expr}"
                )

if panel_failures:
    for line in panel_failures:
        print(line, file=sys.stderr)
    sys.exit(1)
print(
    f"ok   Grafana dashboard '{dash_obj.get('title')}' provisioned; "
    f"{checked_targets} panel queries accepted by Prometheus ({non_empty_targets} live, "
    f"{checked_targets - non_empty_targets} conditional)"
)

# 3. Verify OTel Collector forwarded both traces and metrics from OliviaDB to the second local receiver.
deadline = time.monotonic() + 30
got_trace = False
got_otlp_metric = False
got_prom_metric = False
traces_file = work / "sink-out" / "traces.json"
metrics_file = work / "sink-out" / "metrics.json"

def inspect_traces(path):
    if not path.is_file():
        return False
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        for rs in obj.get("resourceSpans", []):
            attrs = {a.get("key"): a.get("value", {}).get("stringValue") for a in rs.get("resource", {}).get("attributes", [])}
            if attrs.get("service.name") != "oliviadb":
                continue
            for ss in rs.get("scopeSpans", []):
                for sp in ss.get("spans", []):
                    if sp.get("traceId", "").lower() == trace_id.lower():
                        return True
    return False

def inspect_metrics(path):
    otlp_ok = False
    prom_ok = False
    if not path.is_file():
        return False, False
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        for rm in obj.get("resourceMetrics", []):
            for sm in rm.get("scopeMetrics", []):
                scope_name = sm.get("scope", {}).get("name", "")
                mnames = {m.get("name", "") for m in sm.get("metrics", [])}
                if "oliviadb_http_requests_total" in mnames or "oliviadb_storage_frozen" in mnames:
                    if "prometheus" in scope_name:
                        prom_ok = True
                    else:
                        otlp_ok = True
    return otlp_ok, prom_ok

while time.monotonic() < deadline:
    if not got_trace:
        got_trace = inspect_traces(traces_file)
    if not (got_otlp_metric and got_prom_metric):
        got_otlp_metric, got_prom_metric = inspect_metrics(metrics_file)
    if got_trace and got_otlp_metric and got_prom_metric:
        break
    time.sleep(0.5)

if not got_trace:
    logs = subprocess.run(["docker", "logs", c_otel], capture_output=True, text=True)
    sys.exit(f"FAIL: OTel sink did not receive trace {trace_id} from oliviadb within 30 s\n{logs.stderr[-800:]}")
if not (got_otlp_metric and got_prom_metric):
    logs = subprocess.run(["docker", "logs", c_otel], capture_output=True, text=True)
    sys.exit(
        f"FAIL: OTel sink missing metrics within 30 s "
        f"(otlp_export={got_otlp_metric}, prometheus_scrape={got_prom_metric})\n{logs.stderr[-800:]}"
    )
print("ok   OTel collector forwarded live trace (traceparent) and metrics (OTLP + HTTPS /metrics) to second local receiver")
PY

# Wait for Branch A (offline validations) and print its output.
OFFLINE_RC=0
wait "$OFFLINE_PID" || OFFLINE_RC=$?
OFFLINE_PID=""
cat "$WORK/offline.log"
[ "$OFFLINE_RC" -eq 0 ] || exit "$OFFLINE_RC"

ELAPSED=$(python3 -c "import time; print(f'{time.monotonic() - $START_EPOCH:.1f}s')")
echo "monitoring-test: all checks passed in $ELAPSED"
