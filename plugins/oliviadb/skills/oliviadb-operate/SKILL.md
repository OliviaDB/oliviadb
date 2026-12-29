---
name: oliviadb-operate
description: Run OliviaDB, the hierarchical database, in production. Use when deploying the container image or the binaries (hardened run line, environment variables, turning features off), backing up and restoring (oliviadb backup/restore), point-in-time recovery (oliviadb pitr), compacting tables online (oliviadb reorg), bulk export and load (oliviadb bulk, export, import), upgrading, rotating API keys, JWT keys and TLS certificates, monitoring (/healthz, /readyz, /metrics, /v1/admin/stats and check, the audit log), a write freeze, server limits and sizing, the SQL projection server (including SQL writes as DL/I calls), serving DL/I programs, or an Enterprise high-availability pair.
---

# Operating OliviaDB

Read the oliviadb-develop skill for what the server is. Docs pages are written as `slug/` and live at
`https://docs.olivia-db.com/latest/<slug>/`: `operate/`, `docker/`, `operations/` (every procedure
below), `limits/`, `ha/`, `sql/`.

Principles: check every change by running it (a health check, a storage check, a restore read
back); wait for `/readyz`, never a fixed time; keep the operator key, master key and backups apart
from the application. A refusal about policy (key parts, `as_of`, PROCOPT, `MASK`) is the policy
speaking: ask its owner, do not work around it.

## 1. Deploy

Image `ghcr.io/oliviadb/oliviadb:<version>` (Linux amd64/arm64; pin the exact release tag, the
`0.7` tag moves), hardened:

```sh
docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 \
  --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  --cap-drop ALL --security-opt no-new-privileges \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_DEMO=0 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
```

Runs as uid 10001, writes only `/data`. Kubernetes and OpenShift: Helm chart `deploy/helm/oliviadb` (`kubernetes/`,
`kubernetes-gke/`, `kubernetes-eks/`, `kubernetes-openshift/`). Image variants Debian, `minimal` (distroless) and `ubi`
(chart `image.variant`). `OLIVIADB_AUTH=external`: no generated keys or certificate, identities and TLS from mounted
files. Support: `support-policy/`. Ports: 8443 HTTPS (API, `/console`, `/mcp`, health, `/metrics`), 7655 native, 5432 SQL
(off with `OLIVIADB_DEMO=0`). Your certificate: `server.pem` (chain) and `server.key` in `/data/tls`, else self-signed
(`OLIVIADB_TLS_NAME`). A bad variable stops the container naming it (`docker logs`). Every variable: `docker/`. To decide on:

| Variable | Default | Note |
|---|---|---|
| `OLIVIADB_API_KEY`, `_TENANT`, `_PRINCIPAL` | generated `/data/api-key` (read, memory), `demo`, `operator` | one identity; several keys need your own configuration |
| `OLIVIADB_ADMIN_KEY` | none | `1`: operator key (read, admin) in `/data/admin-key` |
| `OLIVIADB_NATIVE`, `OLIVIADB_SCHEMA` | `0`, none | `1`: native protocol; a mounted `.olv` file |
| `OLIVIADB_CACHE_MB`, `OLIVIADB_RECALL_INDEX_MB` | 64 MiB per tree, 256 | memory sizing |
| `OLIVIADB_TABLE_COMPRESSION` | `none` | `lz4`: smaller tables; once a tree holds one, 0.6.0 and earlier cannot open it |
| `OLIVIADB_MODELS`, `OLIVIADB_MODELS_BLOCK` | none (lexical embedder) | built-in or external models |
| `OLIVIADB_DEMO`; `OLIVIADB_SQL` (+ `_USER`, `_PASSWORD`, `_WRITES`) | `1`; with demo or custom SQL paths | `OLIVIADB_DEMO=0` in production; `OLIVIADB_SQL=0` off; `_WRITES=1`: section 7 |
| `OLIVIADB_DLI_STORE`, `_LIBRARY`, `_PSB`, `_PROGRAMS`, `_SOCKET`, `_LOCK_TIMEOUT`, `_DATABASES`, `_RUNTIME`, `_RANDOMIZERS` | none | DL/I databases and programs served by the server |

For several keys, JWT, an audit log or limits run `oliviadb-server --config FILE` (release archive;
members documented in `network-api/`). Config keys: `listen`, `dir`, `tls`, `api_keys`, `jwt`, `schema`, `environment`, `audit_log`,
`cache_mb`, `memtable_mb`, `compression`, `native_listen`, `native_socket`, `resp_listen`,
`http_limits`, `native_limits`, `txn_limits`, `watch_limits`, `stream_limits`, `shutdown_grace_ms`,
`pitr_archive`, `cdc_sinks`, `mcp_data`, `mcp_tools` (MCP tool groups), `proposals`, `dli`, `sql`, `public_url`, `models`. Hash an
API key with `oliviadb-server --hash-key - < key-file`.

Start as in oliviadb-develop section 1 (`oliviadb-server --config FILE >> server.log 2>&1 &`, wait for
`/readyz`). Configuration is read at start: a change needs a restart (SIGTERM drains requests,
`shutdown_grace_ms`). Exceptions: `api_keys` and the TLS certificate are re-read on SIGHUP or
`POST /v1/admin/reload`, a JWKS file within a second. Plain HTTP only on loopback.

## 2. Back up and restore

```sh
oliviadb backup --server-dir data --out backup           # while the server runs
oliviadb restore --backup backup --server-dir restored   # into a NEW directory
oliviadb restore --backup backup --verify-only           # compare the files, restore nothing
```

`--server-dir` is the server's `dir` (`/data/state` in the image): trees consistent at one version, keys and master key.
Restore verifies the backup first and refuses one that differs (`--accept-incomplete` restores what is there); a backup
of 0.6.7 or earlier cannot be verified in full (a warning: take a new one). It never writes into an existing directory:
stop, move the restored one in place, start, read back. `--at VERSION`: as far as history was kept. DL/I stores:
`--store DIR [--map NAME=DIR]...` on both. A start needs free disk for one copy of the largest log or manifest. `load
--replace` refuses an extract with no segment unless `--allow-empty`. Erasure destroys a subject's key: keep key backups
no longer than your erasure promise, `master.key` apart.

**Point in time** (`oliviadb pitr`, docs `operations/#recover-to-a-point-in-time`): `pitr begin
--server-dir DIR --out BASE` (also `--store`, `--map DBD=DIR`; or `--server unix:SOCKET` for a running
DL/I server), `pitr archive` or `pitr ship --at VERSION [--s3 s3://BUCKET/PREFIX]` (a running
server can seal and ship itself: `pitr_archive`), `pitr fetch`, `pitr check-archive`, `pitr
restore --backup BASE --log LOG --at VERSION|--timestamp-ms MS --out NEW --keys-from DIR` (current
key state; never keys from before an erasure), `pitr verify --restored NEW --server-dir
REFERENCE`, `pitr end`. The WAL grows until `pitr end`. Rehearse on a copy; read `NEW/RECOVERY.json`.

**Reorganize online**: `oliviadb reorg --native-socket FILE`, then `--status --id ID` (or MCP `admin_reorg_start`,
`admin_reorg_status`); the operator key on standard input, never a flag. Free disk first: old and new tables coexist
until published; busy writers may stall.

**Bulk export and load**: `oliviadb bulk export|load|convert` over the native socket (`--native-socket
FILE`, key on standard input; `admin` plus `read` for export or `write` for load). Aggregates: the
profile must allow `list`, `as_of allowed`, and for a load `insert` with `txn scope cross max 256
records`. DL/I (`--kind dli`): a view PSB with read PROCOPT and no `SENFLD`/`MASK` on the segments,
load needs PROCOPT `I` or `A`. Formats `ndjson|csv|csv-table|parquet|ims-unload`. After a stop run the
same command again (never delete the output directory; a load resumes at its `--job` checkpoint).
Files hold data as masked by the profile: store them like a backup. Server to server: `oliviadb
export|import --server URL`. MCP: `admin_bulk_export`, `admin_bulk_load_status`, `admin_bulk_load_batch`.

**What the database holds**: `oliviadb stats --native-socket FILE [--refresh] [--json]` (a sample; refresh at most once
a minute), gauges `oliviadb_type_bytes`, `oliviadb_type_records`, `oliviadb_index_bytes`, `oliviadb_index_entries`, MCP
`admin_type_stats`. Index advice: `oliviadb indexes advise --native-socket FILE` or MCP `admin_index_advice` (counters
start with the server: do not drop an index on an hour of traffic).

## 3. Upgrade

Read the release notes. Back up; stop; replace the binaries or image on the same volume; check `/readyz` and `GET
/v1/admin/check` (`"result":"clean"`). The `/v1/` API and C ABI only grow. When a release needs a step the server
refuses to start and names it: `oliviadb-server memory-index reindex --config FILE` (stopped; in the image `docker run
--rm --entrypoint oliviadb-server -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:<version> memory-index reindex
--config /data/server.json`), or `oliviadb upgrade --server-dir DIR --backup DIR` for a directory without a format mark.
On failure restore the backup to a new directory and start the previous binaries on it, never on a directory the new
version ran on.

## 4. Rotate keys and certificates

* **API keys**: add the new hash beside the old in `api_keys`, reload (SIGHUP, `docker kill
  --signal=HUP NAME`, or `POST /v1/admin/reload` with the operator key), move callers, remove the
  old, reload. Give keys an `id` and the old one `expires` (RFC 3339): after it 401 `API key <id>
  expired`; the audit log names keys by `id`. Generate with `openssl rand -hex 24`.
* The operator key is separate and has `admin`; the application's key never does.
* **JWT** (`jwt.jwks_file`): re-read within a second; `jwt.jwks_url` is fetched in the background.
* **TLS** (`tls.cert`, `tls.key`, `/data/tls`): re-read on reload; check `openssl s_client -connect`.
* **SQL passwords**: `printf '%s\n' "$PW" | oliviadb-sql-server --scram` into `sql.json`; restart.

## 5. Monitor

| Watch | Route | Key |
|---|---|---|
| alive; takes traffic | `GET /healthz`; `GET /readyz` (HA: 200 only on the primary, not frozen) | none |
| requests, statuses, transactions | `GET /metrics` (`oliviadb_http_requests_total`, `oliviadb_http_in_flight`, `oliviadb_txn_*`) | `admin` |
| trees, caches, write freeze | `GET /v1/admin/stats` (`frozen`) | `admin` |
| storage integrity | `GET /v1/admin/check`, or `oliviadb check --server-dir DIR [--online]` / `--store DIR --lib DIR` | `admin` |
| who did what | `audit_log`: one JSON line per request (`tenant`, `principal`, `key` id, `method`, `path`, `status`, `traceparent`); rotate with `copytruncate`. An agent's memory: a key with profile `memory_audit` and `POST /v1/admin/memory/view/...` (read only, through the agent's masks, one `memory.view` line per access; refused without `audit_log`) | file readers |

OTLP is off by default: `OLIVIADB_OTLP=grpc|http/protobuf`, `OTEL_EXPORTER_OTLP_ENDPOINT`,
`OLIVIADB_TRACE_RATIO` (0: metrics only); never put collector headers into logs. Diagnose with
`OLIVIADB_SLOW_REQUEST_MS`, `OLIVIADB_DLI_TRACE=1`, `OLIVIADB_HOT_PROFILE=1` (MCP `profile_hot`).

Alert on `/readyz` failing, a rising share of 5xx, `"frozen": true`, disk space. **Write freeze**
(after an I/O error or checksum failure; reads go on): read the cause in `/v1/admin/stats`, fix the
disk, run the storage check; clean: restart (DL/I server: `oliviadb unfreeze --server unix:SOCKET`, as its user; `oliviadb
status --server ADDR` exits 1 when frozen); not clean: restore.

## 6. Limits and sizing

Defaults (docs `limits/`): `http_limits` (1,024 connections, 256 per address; 20,000 requests/s per
address, bursts of 40,000; 10,000/s per caller, bursts of 20,000: 429 with `retry-after-ms`; 256
requests in work, 5 s wait: 503 `busy`; 0 disables a limit), `native_limits` (1,024 connections,
`max_streams` 1,024), `txn_limits` (256 records and 4 MiB per transaction; 100 records for `txn scope
cross` without `max`), `watch_limits`, `stream_limits`. Request bodies: 1 MiB, fixed.

Sizing: memory = block caches (64 MiB per tree, or `cache_mb`) + recall index (256 MiB) + models when
on (guard and masker about 500 MB each) + requests in flight; disk at least twice the data.

## 7. SQL projection and DL/I programs

`"mcp_data": false` keeps `/mcp` to memory and agent state. SQL over the PostgreSQL protocol is
read only by default (`sql/`):

* **OliviaDB schema**: the `sql` section of the server config (`listen`, `users` with `name`,
  `password` verifier from `oliviadb-sql-server --scram`, `tenant`, `principal`, `attrs`,
  `scan_rows`, `timeout_ms`; `max_connections`, `auth_timeout_ms`, `idle_timeout_ms`). Rights are the
  principal's access profile. Remove the section to turn it off.
* **DBD/PSB beside DL/I programs**: the same `sql` section of the server that holds the store (its
  `dli` section); a user has `"psb": FILE` (agent PSB) in place of `tenant`/`principal`, plus
  `key_file` for TOKEN masks. Each statement reads one committed version and never waits for a
  program's locks. With `dli.mapping` the tables have one typed column per copybook field.
* **Writes as DL/I calls** (off by default): `"writes": true` in that `sql` section (image
  `OLIVIADB_SQL_WRITES=1`); without it writes are 25006 and a profile PSB with an update PROCOPT
  stops the server at start. Rights per PROCOPT (I, R, D, A; 42501 otherwise): a narrow PSB per
  writer; keep writes off in production unless a correction procedure needs them; set
  `dli.programs.lock_timeout_s` so a session never holds records indefinitely (55P03).
* **Store no server holds**: `oliviadb-sql-server --config sql.json` (`listen`, `replica`, `library`,
  `databases`, `users`, `tls`, `key_file`, `max_connections`); `OLIVIADB_SQL_LOG=1` logs statements.
  On an HA pair: `oliviadb-ha-node ... --sql sql.json` (standby serves, primary answers 57P03).
* **DL/I server for programs** (`dli` section, or `oliviadb serve --store DIR --lib DIR`): it holds
  the store exclusively; programs connect with `OLIVIADB_DLI_SERVER` (`oliviadb-dlirun`:
  oliviadb-migrate skill). `oliviadb dli COMMAND` = `oliviadb COMMAND` for serve, status, stats,
  unfreeze, check, load, extract, apply, backup, restore.

## 8. High availability (Enterprise)

Two data nodes and a witness, `oliviadb-ha-node` on each, mutual TLS (one CA; a certificate per
process whose DNS name is its id), the same 32-byte `master.key` on both data nodes:

```sh
oliviadb-ha-node --role witness --id witness --listen W:7700 --peer node-a=A:7700 --peer node-b=B:7700 \
  --state /srv/oliviadb/witness.state --ca ca.pem --cert witness.pem --key witness.key
oliviadb-ha-node --role data --id node-a --listen A:7700 --peer node-b=B:7700 --witness witness=W:7700 \
  --dir /srv/oliviadb --ca ca.pem --cert node-a.pem --key node-a.key \
  --memory --master-key master.key --serve server.json --peer-url https://B:8443 --initial
# node-b: the same without --initial, its own id, certificate and --peer-url
```

* One systemd unit each, `Restart=on-failure` (a node whose disk fails exits 3 and returns as
  standby). `--timing SYNC,LEASE,FAIL,MARGIN` ms, default `2000,5000,3000,500` (`LEASE > FAIL +
  MARGIN`, `SYNC < LEASE`, `LEASE > 2 * MARGIN`).
* Primary: `/readyz` 200; standby 503 `{"status":"standby"}`. Load balancer on `/readyz`; clients get
  both HTTP URLs. Failover is automatic after the lease; the old primary restarts as standby (no
  `--initial`). Failback: stop the current primary, restart the stopped one. With the standby away
  the primary refuses durable writes (503 `standby behind`).
* Clients see 503 `unavailable` (retryable, names the primary) and 504 `outcome-unknown`
  (committed, not confirmed: read before resending).
