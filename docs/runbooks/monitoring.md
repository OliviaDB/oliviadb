<!-- SPDX-License-Identifier: Apache-2.0 -->
# 5. Monitoring and alerting

## When to use it

You are setting up what tells you that OliviaDB is healthy, and what wakes you when it is not;
or an alert fired and you want to know what the signal means. The incident procedures that an
alert leads to are in [incident playbooks](incidents.md).

## Prerequisites

* A running server ([install](install.md)) and an **operator key** (scope `admin`): the
  metrics and the statistics need it, the health routes do not.
* A scraper (Prometheus or any tool that reads the Prometheus text format) and an alert manager,
  or a script run by your scheduler. The examples show Prometheus syntax; the signals are the same
  in any tool.
* The server's standard error in a persistent log (the supervisor's journal): panics and fatal
  errors are reported only there.

## Basics

A server offers four kinds of signal:

| Signal | Route | Who may call it | Answers |
|---|---|---|---|
| Alive | `GET /healthz` | anyone | `{"status":"ok"}`; `"frozen"` (with a `detail` naming the store, the failed operation and the error) when writes are frozen: alive, reads work, writes are refused |
| Ready for traffic | `GET /readyz` | anyone | 200 when it should get traffic; 503 while shutting down or while writes are frozen; on an HA node, 503 unless it is the primary and not frozen |
| Counters and gauges | `GET /metrics` | `admin` | Prometheus text: requests by route and status, requests in flight, transactions, native protocol, API key expiry, JWKS state, per-type sizes |
| Storage state | `GET /v1/admin/stats`, `GET /v1/admin/check` | `admin` | per tree: commits, bytes logged, flushed and compacted, last version, block cache hits and misses, `frozen`; the integrity check reads every block |

Two more sources are not routes: the **audit log** (`audit_log`, one JSON line per request) and the
server's **standard error**. The audit log is 0600: a collector of another account needs the file made
for its group first ([who can read it](../operations.md#the-audit-log)).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-monitor.svg"

<figcaption>The load balancer asks readyz, the supervisor healthz, Prometheus scrapes metrics and the statistics with an operator key; the alerts come from those signals</figcaption>
</figure>

## Steps

### 1. Probe health and readiness

The load balancer's health check is `/readyz`; the supervisor's liveness check is `/healthz`. In
a container use the image's own probe, `oliviadb-server --health 127.0.0.1:8443` (exit status 0
when `/readyz` answers 200).

The example starts a scratch server, and shows what the probes say:

<!-- test: guide-rb-monitor/01-health.sh -->
```sh
(umask 077; openssl rand -hex 24 > ops-key; openssl rand -hex 24 > app-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data",
 "api_keys": [
  {"id": "ops-1", "sha256": "$(oliviadb-server --hash-key - < ops-key)", "tenant": "acme",
   "principal": "ops", "scopes": ["read", "write", "admin"], "expires": "2027-12-31T00:00:00Z"},
  {"id": "app-1", "sha256": "$(oliviadb-server --hash-key - < app-key)", "tenant": "acme",
   "principal": "app", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS http://127.0.0.1:8080/healthz; echo
curl -fsS http://127.0.0.1:8080/readyz; echo
```

```text
{"status":"ok"}
{"status":"ok"}
```

What the probe must do with the answer: `/readyz` 200 puts the node in rotation, anything else takes it
out; a `/healthz` that does not answer at all means the process is down or not listening (read its
standard error); a `"status":"frozen"` means the node stopped writing after an I/O error or a
checksum failure ([write freeze](incidents.md#disk-full-and-write-freeze)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, add health checks for our OliviaDB server: the load balancer
    checks GET /readyz, the supervisor GET /healthz, and a cron job every minute alerts if /healthz
    does not answer, or answers a status other than "ok". Verify by stopping a staging server and
    checking that the alert fires, then by starting it and checking that it clears.
    ```

### 2. Scrape the metrics

`GET /metrics` needs an operator key. A Prometheus scrape job:

<!-- test: guide-rb-monitor/scrape.yml -->
```yaml
scrape_configs:
  - job_name: oliviadb
    scheme: https
    metrics_path: /metrics
    authorization: {type: Bearer, credentials_file: /etc/prometheus/oliviadb-ops-key}
    tls_config: {ca_file: /etc/prometheus/oliviadb-ca.pem}
    static_configs: [{targets: ["oliviadb.example.com:8443"]}]
```

`credentials_file` holds the operator key and nothing else; `ca_file` is the authority of the
server's certificate. The example makes some requests (one refused for a wrong key, one for a missing
scope) and reads what the counters say:

<!-- test: guide-rb-monitor/02-metrics.sh -->
```sh
curl -sS -o /dev/null -H "Authorization: Bearer wrong" http://127.0.0.1:8080/v1/admin/stats || true
curl -sS -o /dev/null -H "Authorization: Bearer $(cat app-key)" http://127.0.0.1:8080/metrics || true
curl -fsS -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/metrics > metrics.txt
grep -E '^oliviadb_http_requests_total' metrics.txt
grep -E '^oliviadb_(http_in_flight|api_keys|txn_commits_total|api_key_expires_in_seconds)' metrics.txt
grep -q 'route="/v1/admin/stats",status="401"' metrics.txt && echo "a refused key is counted by status"
```

```text
oliviadb_http_requests_total{route="/healthz",status="200"} 1
oliviadb_http_requests_total{route="/metrics",status="403"} 1
oliviadb_http_requests_total{route="/readyz",status="200"} 2
oliviadb_http_requests_total{route="/v1/admin/stats",status="401"} 1
oliviadb_http_in_flight 1
oliviadb_api_keys 2
oliviadb_txn_commits_total{records="one"} 0
oliviadb_txn_commits_total{records="several"} 0
oliviadb_api_key_expires_in_seconds{key="ops-1"} 32943656
a refused key is counted by status
```

The metrics that matter (all in the server's own scrape; the labels name route templates or
operations, never paths or callers):

| Metric | What it tells you |
|---|---|
| `oliviadb_http_requests_total{route,status}` | every HTTP request by route template and status; the share of `5xx`, `429` (rate-limited) and `503` is the first health signal |
| `oliviadb_http_in_flight` | requests being worked on now |
| `oliviadb_txn_commits_total`, `_attempts_total`, `_pessimistic_total` (label `records="one"\|"several"`) | transactions that wrote aggregates: attempts over commits is the retry factor; pessimistic attempts rise with hot keys |
| `oliviadb_txn_refused_total{status="403"\|"413"}` | transactions refused for scope or size |
| `oliviadb_native_requests_total{op,status}`, `oliviadb_native_in_flight`, `oliviadb_native_connections`, `oliviadb_native_refusals_total{reason}` | the native protocol (needs `native_listen`); refusals by `connections` or `streams` mean a limit was hit |
| `oliviadb_unauthenticated_refusals_total{listener}` | connections refused because too many had not authenticated yet (`native`, `resp`, `sql`) |
| `oliviadb_api_key_expires_in_seconds{key}` | seconds until a key with an `expires` expires; negative once expired |
| `oliviadb_api_key_reloads_total{result="ok"\|"refused"}` | reloads of `api_keys`; `refused` means the file did not load |
| `oliviadb_jwks_expired`, `oliviadb_jwks_age_seconds`, `oliviadb_jwks_fetches_total{result}`, `oliviadb_jwks_keys` | the issuer's signing keys when `jwt.jwks_url` is set; `oliviadb_jwks_expired == 1` means every token is refused |
| `oliviadb_jwks_reloads_total{result="ok"\|"refused"}` | reloads of `jwt.jwks_file`; `refused` means the file did not load and the previous keys stay in force |
| `oliviadb_tls_cert_expires_in_seconds` | seconds until the first certificate of the served chain ends; negative once ended |
| `oliviadb_backup_last_success_age_seconds` | seconds since the last successful server-run backup |
| `oliviadb_storage_frozen` | `1` when writes are frozen after an I/O or checksum error (`0` when writable); alert immediately |
| `oliviadb_type_records`, `oliviadb_type_bytes`, `oliviadb_type_stats_age_seconds` | records and bytes per node type and index, sampled every `type_stats_interval_secs` (default 300, `0` turns it off) |

!!! info "Ready-made files and what is not in `/metrics`"
    A single-node Grafana dashboard, tested Prometheus alert rules, and a local Docker Compose stack
    are in `deploy/monitoring/` of the repository. Product-specific setup guides live under
    [Observability integrations](../integrations.md#observability) (Datadog, Elastic, New Relic,
    Dynatrace, Honeycomb, Splunk Observability, Amazon CloudWatch, Google Cloud Monitoring, and
    PagerDuty via Alertmanager).

    Free disk space (`oliviadb_disk_free_bytes`), HTTP request latency histograms
    (`oliviadb_http_request_duration_seconds`), the TLS certificate's expiry
    (`oliviadb_tls_cert_expires_in_seconds`) and the last server-run backup
    (`oliviadb_backup_last_success_age_seconds`) are there too. The age of an offline
    `oliviadb backup` is **not** a server Prometheus metric:
    watch backups from your scheduler. OpenTelemetry export of traces and
    request/transaction counters is in [observability](../observability.md).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, add a Prometheus scrape job for our OliviaDB server over HTTPS
    with the operator key in a file (mode 0600, never in the config) and the CA file. Verify in the
    Prometheus UI that the target is up and that oliviadb_http_requests_total and oliviadb_api_keys
    return series, and that the application's key (without admin) gets 403 from /metrics.
    ```

### 3. Read the statistics and check the storage

`GET /v1/admin/stats` gives, per tree (`durable`, `session`, `state`), its commits, `bytes_logged`,
`bytes_flushed`, `bytes_compacted`, `last_version`, `gc_watermark`, block cache `hits` and `misses`
and `frozen` (`null` when not frozen); the server's `block_cache`, `transactions`
(`transactions`, `attempts`, `pessimistic_attempts`, `failed`), the recall index
(`memory.index.budget_bytes` and `resident_bytes`) and a top-level `frozen`. `GET /v1/admin/check`
reads every block at one version and answers `clean` or lists findings.

<!-- test: guide-rb-monitor/03-stats.sh -->
```sh
K="Authorization: Bearer $(cat ops-key)"
curl -fsS -H "$K" http://127.0.0.1:8080/v1/admin/stats > stats.json
python3 - <<'EOF'
import json
s = json.load(open("stats.json"))
print("frozen:", s["frozen"])
for t in s["trees"]:
    c = t["block_cache"]; n = c["hits"] + c["misses"]
    print(t["tree"], "commits", t["commits"], "cache hit ratio", round(c["hits"] / n, 2) if n else "n/a")
print("index resident/budget bytes:", s["memory"]["index"]["resident_bytes"], s["memory"]["index"]["budget_bytes"])
EOF
curl -fsS -H "$K" http://127.0.0.1:8080/v1/admin/check | grep -o '"result":"[a-z]*"'
```

```text
frozen: False
durable commits 0 cache hit ratio 0.88
session commits 0 cache hit ratio 0.93
state commits 0 cache hit ratio n/a
index resident/budget bytes: 64 268435456
"result":"clean"
```

Run the check on a schedule (weekly is plenty: every block also checks itself when it is read). With
the server down, `oliviadb check --server-dir DIR` does the same ([check the
storage](../operations.md#check-the-storage)); exit 0 is clean, 3 errors found, 1 warnings or it could not run.

For the freeze, a small probe script for your scheduler; it exits non-zero with the reason:

<!-- test: guide-rb-monitor/04-probe.sh -->
```sh
cat > check-oliviadb.sh <<'EOS'
#!/bin/sh
# check-oliviadb.sh URL KEYFILE: exit 0 when ready, writable and the storage check is clean.
url=$1; key=$(cat "$2")
st=$(curl -fsS "$url/healthz" | python3 -c 'import json,sys; print(json.load(sys.stdin)["status"])') || { echo "not alive"; exit 2; }
[ "$st" = ok ] || { echo "healthz says $st"; exit 2; }
curl -fsS "$url/readyz" >/dev/null || { echo "not ready"; exit 2; }
curl -fsS -H "Authorization: Bearer $key" "$url/v1/admin/stats" | python3 -c '
import json,sys
s = json.load(sys.stdin)
if s["frozen"] or any(t["frozen"] for t in s["trees"]): print("writes frozen"); sys.exit(2)' || exit 2
curl -fsS -H "Authorization: Bearer $key" "$url/v1/admin/check" | grep -q '"result":"clean"' || { echo "storage check not clean"; exit 2; }
echo "ok"
EOS
sh check-oliviadb.sh http://127.0.0.1:8080 ops-key
```

```text
ok
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, put a check on our OliviaDB server into our scheduler: every
    minute GET /healthz, /readyz and /v1/admin/stats (operator key from a 0600 file), failing when
    healthz is not "ok" or "frozen" is true; and every Sunday GET /v1/admin/check, failing unless
    "result" is "clean". Test by pointing it at the staging server before and after stopping it.
    ```

### 4. Alert on the signals that matter

Suggested alerts, each with the first thing to do. Thresholds are starting points; tune them to
your traffic (they are not limits):

<!-- test: guide-rb-monitor/alerts.yml -->
```yaml
groups:
  - name: oliviadb
    rules:
      - alert: OliviaDBDown
        expr: up{job="oliviadb"} == 0
        for: 1m
        annotations: {summary: "The server does not answer the scrape: see the incident playbooks"}
      - alert: OliviaDBErrors
        expr: sum(rate(oliviadb_http_requests_total{status=~"5.."}[5m])) / sum(rate(oliviadb_http_requests_total[5m])) > 0.01
        for: 5m
      - alert: OliviaDBRateLimited
        expr: sum(rate(oliviadb_http_requests_total{status="429"}[5m])) > 0
        for: 10m
      - alert: OliviaDBKeyExpiresSoon
        expr: oliviadb_api_key_expires_in_seconds < 14 * 86400
        for: 1h
      - alert: OliviaDBReloadRefused
        expr: increase(oliviadb_api_key_reloads_total{result="refused"}[10m]) > 0
      - alert: OliviaDBJwksExpired
        expr: oliviadb_jwks_expired == 1
      - alert: OliviaDBRetryFactor
        expr: sum(rate(oliviadb_txn_attempts_total[10m])) / sum(rate(oliviadb_txn_commits_total[10m])) > 2
        for: 15m
      - alert: OliviaDBNativeRefusals
        expr: sum(rate(oliviadb_native_refusals_total[5m])) > 0
        for: 10m
      - alert: OliviaDBUnauthenticatedRefusals
        expr: sum by (listener) (rate(oliviadb_unauthenticated_refusals_total[5m])) > 0
        for: 10m
```

| Alert | Means | Do |
|---|---|---|
| OliviaDBDown | the process is down or not listening | [incident playbooks](incidents.md): read the server's standard error |
| OliviaDBErrors | a rising share of 5xx statuses | find the route in `oliviadb_http_requests_total`, then the standard error; 503 `busy` or `shutting-down` are retryable refusals |
| OliviaDBRateLimited | callers exceed `http_limits` | find the caller (audit log), or raise the limit ([capacity](capacity.md)) |
| OliviaDBKeyExpiresSoon | a key with an `expires` runs out | [rotate the key](incidents.md#a-key-rotation) |
| OliviaDBReloadRefused | a reload of `api_keys` was refused: the file does not load | the keys stayed as they were; fix the file and reload |
| OliviaDBJwksExpired | tokens are refused for want of a key set | check the issuer's URL and `jwks_max_stale_s` |
| OliviaDBRetryFactor | transactions retry more than twice on average | a hot key: see [lock waits and conflicts](incidents.md#lock-waits-and-conflicts) |
| OliviaDBNativeRefusals | the native protocol hit its connection or stream limit | see [capacity](capacity.md) |
| OliviaDBUnauthenticatedRefusals (in the example above, not in the shipped `alerts.yml`) | a listener refused connections that had not authenticated yet | find the source address on standard error; the limit is in [limits](../limits.md) |
| OliviaDBAsyncIndexBehind | an asynchronous or vector index is more than 60 s behind its data | [asynchronous indexes that fall behind](capacity.md#7-asynchronous-indexes-that-fall-behind) |
| OliviaDBDiskSpaceLow / OliviaDBDiskSpaceCritical | data directory free space dropped below 15% / 5% (`oliviadb_disk_free_bytes / oliviadb_disk_total_bytes`) | free space before storage freezes writes ([disk full](incidents.md#disk-full-and-write-freeze)) |
| OliviaDBTlsCertExpiresSoon / OliviaDBTlsChainExpiresSoon | leaf or chain TLS certificate expires in less than 14 days | rotate the certificate and reload with `SIGHUP` ([certificate expired](incidents.md#a-certificate-expired)) |
| OliviaDBBackupFailed | last server-run online baseline backup (`POST /v1/admin/pitr/begin`) failed | inspect server stderr and destination storage ([backup-restore](backup-restore.md#what-can-go-wrong)) |

**Check** the two files against your server before Prometheus loads them: the scrape path answers
the operator key, and the server has the metrics the rules name.

<!-- test: guide-rb-monitor/05-config.sh -->
```sh
path=$(sed -n 's/^ *metrics_path: *//p' scrape.yml)
curl -fsS -H "Authorization: Bearer $(cat ops-key)" "http://127.0.0.1:8080$path" > metrics.txt
for name in $(grep -o 'oliviadb_[a-z_]*' alerts.yml | sort -u); do
  grep -q "$name" metrics.txt || echo "not reported by this server now: $name"
done
```

For scheduled CLI runs of `oliviadb backup` (which run outside `oliviadb-server` and cannot be
observed by the server process), export their timestamp, duration, and exit status through a
`node_exporter` textfile collector as shown in [Observability](../observability.md#monitoring-offline-oliviadb-backup-runs).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, load these alert rules for OliviaDB into our Prometheus (the
    rule file of docs/runbooks/monitoring.md, step 4) and run promtool check rules on it. Add a
    disk-space alert on the data directory and an alert on the age of the newest backup. Test one
    alert end to end: make oliviadb_api_key_expires_in_seconds small on staging with a key that
    expires tomorrow, and confirm the alert fires and reaches the pager.
    ```

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| `/metrics` answers 403 | the key has no `admin` scope | scrape with the operator key |
| `/metrics` answers 401 | the key is wrong or expired | check `oliviadb_api_key_expires_in_seconds` from another key, or the audit log |
| no `oliviadb_native_*` traffic although clients use it | `native_listen` is off, or the clients use HTTP | check the configuration |
| `oliviadb_type_*` missing or stale | `type_stats_interval_secs` is 0, or the first sample has not run | set an interval from 10 to 86400 seconds |
| the check reports `frozen` as a warning | writes are frozen | see [write freeze](incidents.md#disk-full-and-write-freeze) |

Stop the example server with `kill $(cat oliviadb.pid)`; the runner does it after the group.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, set up monitoring for our OliviaDB server from
    docs/runbooks/monitoring.md: health probes, a Prometheus scrape with the operator key, the weekly
    storage check, the alert rules, and a dashboard of http request rates by status, in-flight
    requests, the transaction retry factor and the block cache hit ratio from /v1/admin/stats. Test
    each alert by causing its condition on staging. Report what you could not test.
    ```
