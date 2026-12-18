---
name: oliviadb-operate
description: Run OliviaDB, the hierarchical database, in production. Use when deploying the container image or the binaries (hardened run line, every environment variable, turning features off), backing up and restoring (oliviadb backup/restore --server-dir), rehearsing point-in-time recovery (oliviadb pitr), compacting installed tables online (oliviadb reorg), exporting and loading data in bulk (oliviadb bulk), upgrading, rotating API keys, JWT keys and TLS certificates (key ids and expiry), monitoring (/healthz, /readyz, /metrics, /v1/admin/stats and check, the audit log), handling a write freeze, tuning server limits (http_limits, native_limits, txn_limits), sizing memory and disk, running the SQL projection server, or running an Enterprise high-availability pair (setup, failover, failback, outcome-unknown).
---

# Operating OliviaDB

Read the oliviadb-develop skill for what the server is and how clients use it; this skill
is for the people (and agents) who run it. Docs: https://docs.olivia-db.com, section Operate
(pages "Operate", "The container image", "Operations", "High availability"), and "Limits".

Principles: every change is checked by running it (a health check, a storage check, a
restore that is read back); never wait a fixed time, wait for `/readyz`; keep the operator
key, the master key and the backups apart from the application.

## 1. Deploy

**The image** (`ghcr.io/oliviadb/oliviadb:<version>`, Linux amd64/arm64; pin `0.6.0`, the tag
`0.6` moves), hardened:

```sh
docker run -d --name oliviadb -p 8443:8443 -p 7655:7655 \
  --read-only --tmpfs /tmp:rw,noexec,nosuid,size=64m \
  --cap-drop ALL --security-opt no-new-privileges \
  -e OLIVIADB_NATIVE=1 -e OLIVIADB_DEMO=0 -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.6.0
```

It runs as uid 10001 and writes only `/data`. Ports: 8443 HTTPS (API, `/console`, `/mcp`,
health, `/metrics`; always on), 7655 native protocol (`OLIVIADB_NATIVE=1`), 5432 SQL
(off with `OLIVIADB_DEMO=0` unless all three custom SQL paths are set). Your certificate: `server.pem` (chain) and `server.key` in
`/data/tls` (or mount `-v /etc/oliviadb/tls:/data/tls:ro`); else a self-signed one is made
(`OLIVIADB_TLS_NAME`).

Variables (all on the docs page "The container image", "Every variable"; a bad value stops the
container naming it, see `docker logs`):

| Variable | Default | Off / alternative |
|---|---|---|
| `OLIVIADB_API_KEY`, `OLIVIADB_TENANT`, `OLIVIADB_PRINCIPAL` | generated `/data/api-key` (read, memory), `demo`, `operator` | your own configuration |
| `OLIVIADB_ADMIN_KEY` | none | `1`: an operator key (read, admin) in `/data/admin-key`; other value: the key; `OLIVIADB_ADMIN_PRINCIPAL` |
| `OLIVIADB_NATIVE` | `0` | `1` turns the native protocol on |
| `OLIVIADB_SCHEMA` | none | a mounted `.olv` file |
| `OLIVIADB_CACHE_MB`, `OLIVIADB_RECALL_INDEX_MB` | 64 MiB per tree, 256 | memory sizing |
| `OLIVIADB_MODELS` (+ `_EMBEDDER`, `_RERANKER`, `_GUARD`, `_MASKER`), `OLIVIADB_MODELS_BLOCK` | none: lexical embedder | built-in models, or external ones as a JSON `models` block |
| `OLIVIADB_SQL`, `OLIVIADB_SQL_USER`, `OLIVIADB_SQL_PASSWORD` | on with the demo or custom SQL paths, `oliviadb`, generated `/data/sql-password` | `OLIVIADB_SQL=0` |
| `OLIVIADB_REPLICA`, `OLIVIADB_LIBRARY`, `OLIVIADB_AGENT_PSB` | the demo's | what the SQL projection serves |
| `OLIVIADB_DEMO` (+ `_CUSTOMERS`, `_DAYS`, `_SEED`) | `1` | `0` in production |
| `OLIVIADB_DLI_STORE`, `_LIBRARY`, `_PSB`, `_PROGRAMS`, `_SOCKET`, `_LOCK_TIMEOUT`, `_DATABASES`, `_RUNTIME`, `_RANDOMIZERS` | none | DL/I databases served by the server |

For several keys, JWT, an audit log or limits, give your own configuration: the binary
`oliviadb-server --config FILE` (release archives `oliviadb-v<version>-<target>.tar.gz`), the
JSON members documented at the top of `open/crates/oliviadb-server/src/config.rs` and on
"Network API": `listen`, `dir`, `tls`, `api_keys` (`{"id", "sha256", "tenant", "principal",
"profiles", "attrs", "expires"}`, the hash from `oliviadb-server --hash-key KEY`), `jwt`,
`schema`, `environment`, `audit_log`, `cache_mb`, `native_listen`, `resp_listen`,
`http_limits`, `native_limits`, `txn_limits`, `watch_limits`, `stream_limits`, `dli`,
`public_url`, `models`. Start with output redirected, record the PID, wait for `/readyz`:

```sh
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
until curl -fsS --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

The configuration is read at start: every change needs a restart (`kill "$(cat
oliviadb.pid)"`, wait until `kill -0` fails, start, wait for `/readyz`). Plain HTTP is served
only on a loopback address.

## 2. Back up and restore

```sh
oliviadb backup --server-dir data --out backup          # while the server runs
oliviadb restore --backup backup --server-dir restored   # into a new directory
```

`--server-dir` is the server's `dir` (`/data/state` in the image): the three trees consistent
at one version, the per-tenant keys and the master key, checked as taken (`BACKUP.json`; a
backup with problems is refused by restore). Restore never writes into an existing directory:
stop the server, move the restored directory in place, start, and read something back.
`--at VERSION` restores an older version as far as history was kept. DL/I stores: `oliviadb
backup --store DIR [--map NAME=DIR]...` / `oliviadb restore --store`. Erasure destroys a
subject's key: keep key backups no longer than your erasure promise; keep `master.key` apart
from the data (it cannot be rotated in place yet). Run backups as the server's user.

### Point-in-time recovery (`oliviadb pitr`)

Before writes you may need to recover, stop the owners, list all server trees and mapped
stores, and run `pitr begin --server-dir DIR --out BASE` (also give `--store DIR` and each
`--map DBD=DIR` if present). Restart with the retention-aware engine. Stop the owners to
run `pitr archive --backup BASE --out LOG` with the same inventory. Record its sealed upper
version. WAL grows until `pitr end --backup BASE` with the stopped inventory; plan space and
a new baseline. A sealed archive remains usable after retention ends.

Run `pitr restore --backup BASE --log LOG --out NEW --at VERSION` (or `--timestamp-ms MS`).
For server data also give `--keys-from DIR` with current, offline key state. Do not use keys
from before an erasure. `pitr verify --restored NEW --server-dir REFERENCE` (and equivalent
reference mappings) compares every visible key/value with the independent reference at the
cut. Read `NEW/RECOVERY.json` to configure the mapped stores. Test on a separate copy, and
check the application before changing the live configuration. See Operations, "Recover to
a point in time". Do not ask a remote API to read or write server paths.

### Reorganize storage online

Use the server's native Unix socket and an operator profile with `admin`.
Check free disk first: one tree's old and replacement tables coexist until
publication. Pass the operator's key via standard input from the configured
credential source, never as a flag. Start `oliviadb reorg --native-socket FILE`,
record the returned job ID, then check `oliviadb reorg --native-socket FILE --status --id ID`.
Or use MCP `admin_reorg_start` and `admin_reorg_status`. The job keeps serving writes,
but normal flush limits can stall busy writers. Compare before and after bytes
per tree; they describe installed tables, not WALs or total disk space.
A failed report may include successful trees; keep the errors and inspect storage
health before retrying. Don't change history policy to force space reclamation.
See [Reorganize storage online](https://olivia-db.com/operations/#reorganize-storage-online).

### Export and load data in bulk

Use `oliviadb bulk export` and `oliviadb bulk load` with the server's native Unix socket
and a key that has `admin` plus `read` (export) or `write` (load); pass the key through
standard input from the configured credential source, never as a flag. For native aggregates,
the operator's access profile must allow `list`, `consistency ..., as_of allowed` and, for a
load, `insert` with `txn scope cross max 256 records`. For served DL/I databases (`--kind
dli`), export needs a view PSB with read `PROCOPT` (`G`/`O`/`P`/`A`) and unmasked sequence
keys (`--path DBD` exports the whole hierarchy in pre-order; `--path DBD/SEG` lists one
segment type); load needs `PROCOPT` `I` or `A`, full segment visibility (no `SENFLD`, `K` or
`MASK` on the segment's fields) and `ROWS` satisfied by the loaded records. Choose `--format
ndjson|csv|parquet|ims-unload`; `ims-unload` uses OliviaDB's portable segment unload format
(`spec/unload-format.md`) and also takes `--dbd FILE` and optional `--runtime
ebcdic|ascii-be|ascii-le` (default `ebcdic`). Convert offline between `ims-unload` and bulk
NDJSON with `oliviadb bulk convert --dbd FILE --from ... --to ... --in FILE --out FILE`.
An export writes part files (`ims-unload` cuts on level-1 root boundaries so each `.unl` part
is standalone) and a `MANIFEST.json` into a new `--out` directory at one snapshot version; if
it stops, run the same command again, and never delete the directory to resume. A load names
a `--job`; run the same command again after an interruption and it continues at the server's
checkpoint without duplicating records. The files hold data as the profile or view PSB masks
it, so store them like a backup; they do not replace `oliviadb backup` or `oliviadb pitr`. A
refusal about key parts, `as_of`, `txn`, `PROCOPT`, `SENFLD` or `MASK` is the policy speaking:
ask the schema or PSB owner to change it, don't work around it. Offline DL/I loads without a
server continue to use `oliviadb load` (or Enterprise `oliviadb-migrate load --format` for
proprietary HD/HISAM/DEDB unloads). MCP: `admin_bulk_export`, `admin_bulk_load_status`,
`admin_bulk_load_batch`. See
[Export and load data in bulk](https://olivia-db.com/operations/#export-and-load-data-in-bulk).

### Count what the database holds

`oliviadb stats --native-socket FILE [--refresh] [--json]` (key on standard input) reports
records, bytes and growth per node type and per index of the native aggregates, and the
bytes of agent state, journal, layouts and vector keys. It is a sample, not a live count:
check `sampled_at_ms` and `scan_ms`, refresh at most once a minute and never in a loop,
because a refresh reads the whole state tree. Growth exists only after two samples and only
since the server started. For dashboards use the gauges `oliviadb_type_bytes`,
`oliviadb_type_records`, `oliviadb_index_bytes`, `oliviadb_index_entries`,
`oliviadb_system_bytes` and `oliviadb_type_stats_age_seconds` (`deriv()` for growth), or MCP
`admin_type_stats`. DL/I stores report through `oliviadb stats --server`. See
[Count what the database holds](https://olivia-db.com/operations/#count-what-the-database-holds).

Index advice: `oliviadb indexes advise --native-socket FILE [--min-examined N] [--json]`, `GET /v1/admin/index-advice`
or MCP `admin_index_advice` list the indexes the reads would have used (with the `index` line to add),
the indexes no lookup read and the ones another begins with. The counters start with the server:
read them after a representative period, and do not drop an index on one hour of traffic. See
[Index advice](https://olivia-db.com/operations/#index-advice).

## 3. Upgrade

Back up; stop; replace the binaries or pull the new image and start a container on the same
volume; check `/readyz` and `GET /v1/admin/check` (`"result":"clean"`). The `/v1/` API and the
C ABI only grow. When a release needs a step (a recall index rebuilt after a change of
embedder), the server refuses to start and names the command: run it with the server stopped,
`oliviadb-server memory-index reindex --config FILE` (in the image: `docker run --rm
--entrypoint oliviadb-server -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:<version>
memory-index reindex --config /data/server.json`).

## 4. Rotate keys and certificates

* **API keys**: add the new key's hash beside the old in `api_keys`, restart, move the
  callers, remove the old, restart. Without restarts: give each key an `id` and the old one
  `expires` (RFC 3339); after it the old key gets 401 (`API key <id> expired`). The audit log
  names keys by `id`, so you see who still uses the old one. Generate keys with `openssl rand
  -hex 24` (the configuration holds only SHA-256 hashes).
* **The operator key** is a separate key with `admin`; the application's key never has it.
* **JWT** (`jwt.jwks_file`): re-read a second after a change: rotate or revoke without restart.
* **TLS** (`tls.cert`, `tls.key`, `/data/tls`): read at start; replace and restart; check with
  `openssl s_client -connect HOST:8443`.
* **SQL passwords**: a new verifier from `printf '%s\n' "$PW" | oliviadb-sql-server --scram`
  (never the password on the command line) into `sql.json`, restart the SQL server.

## 5. Monitor

For OTLP (off by default), set `OLIVIADB_OTLP=grpc` or `http/protobuf`,
`OTEL_EXPORTER_OTLP_ENDPOINT`, and `OLIVIADB_TRACE_RATIO`. Use ratio 0 for metrics
only. Service and collector settings are in "Observability and profiling"; never put
collector authorization headers into logs or examples. Watch the collector for a sample
request. To diagnose locally, set `OLIVIADB_SLOW_REQUEST_MS`; for DL/I, set
`OLIVIADB_DLI_TRACE=1`. Set `OLIVIADB_HOT_PROFILE=1` for admin-only top-N counts;
hot key IDs are opaque and reset on restart.

| Watch | Route | Key |
|---|---|---|
| alive | `GET /healthz` | none |
| takes traffic | `GET /readyz` (HA: 200 only on the primary, not frozen) | none |
| requests, statuses, transactions | `GET /metrics` (Prometheus: `oliviadb_http_requests_total`, `oliviadb_http_in_flight`, `oliviadb_txn_*`) | `admin` (403 otherwise) |
| trees, caches, write freeze | `GET /v1/admin/stats` (`frozen`) | `admin` |
| storage integrity | `GET /v1/admin/check` (`result`), or `oliviadb check --store DIR --lib DIR [--online]` for DL/I stores | `admin` |
| layouts and their sources | `GET /v1/admin/layouts[/{id}]` (with the source texts: copybooks, schema declarations), or `oliviadb layouts list`, `show ID`, `copybook ID` with `--store DIR --lib DIR`; `oliviadb layouts copybook --from FILE` writes a COBOL copybook (docs page "Layouts and copybooks") | `admin` |
| who did what | `"audit_log": FILE`: one JSON line per request (`tenant`, `principal`, `user`, `key` id, `method`, `path`, `status`, `traceparent`); rotate with `copytruncate`. Looking at an agent's memory: give the operator a key with the profile `memory_audit` (not part of `admin`) and use `POST /v1/admin/memory/view/{read,search,recall,query,list-facts,list-episodes}` with `{"principal", "teams"?, "arguments"}`: read only, through the agent's own masks, one `memory.view` audit line per access, refused without an `audit_log`; teams come from the principal's keys, or from `teams` for a token principal (stated, recorded as such) | file readers |

Alert on: `/readyz` failing, a rising share of 5xx, `"frozen": true`, disk space. **Write
freeze** (after an I/O error or checksum failure; reads go on): read the cause in
`/v1/admin/stats`, fix the disk, run the storage check; clean: restart (DL/I server: `oliviadb
unfreeze --server ADDR`); not clean: restore.

## 6. Limits and sizing

Defaults and keys (docs page "Limits", spec "server-limits"): `http_limits` (1,024
connections, 256 per address; 20,000 requests/s per address with bursts of 40,000, 10,000/s per
caller with bursts of 20,000, logged at start → 429 with `Retry-After` and `retry-after-ms`; 256 requests in work, 5 s wait → 503
`busy`; TLS handshake and head 10 s, body 60 s, idle 60 s; 0 disables a count), `native_limits`
(1,024 connections, 256 per address, `max_streams` 1,024, handshake 10 s, idle 300 s),
`txn_limits` (256 records and 4 MiB per transaction; 16 records for `txn scope cross` without
`max`), `watch_limits`, `stream_limits`. Request bodies: 1 MiB, fixed.

Sizing: memory = block caches (64 MiB per tree, or one `cache_mb`) + recall index (256 MiB)
+ built-in models when on (the guard and masker about 500 MB each) + requests in flight; disk
at least twice the data (history, write-ahead logs, compaction), watch the trees' bytes in
`/v1/admin/stats`; CPU for requests, compaction and the models.

## 7. The SQL projection

Protocols, in order: native protocol (typed clients) and MCP first, then DL/I, then SQL and the
HTTP API, then the Redis facade and Mem0-compatible routes; open the ports in that order of need.
MCP (`/mcp`) serves the server's data (aggregates and DL/I databases) under the same profiles as
the routes; `"mcp_data": false` in the configuration keeps it to memory and agent state.

One SQL projection over the PostgreSQL protocol (read only by default) serves the store's data, by the kind of
schema that describes it. **OliviaDB schema (DDL)**: the `sql` section of the server's
configuration turns it on (`listen`, `users`: `name`, `password` verifier from
`oliviadb-sql-server --scram`, `tenant`, `principal`, `attrs`, `scan_rows`, `timeout_ms`;
`max_connections`, `max_connections_per_address`, `auth_timeout_ms`, `idle_timeout_ms`; the
server's `tls`); rights are the schema's access profile of each user's principal (give an
analyst principal its own profile with `list` grants, `fields`/`except`, `rows`, `mask`; `as_of
allowed` for `AS OF`). Remove the section to turn it off. **DBD/PSB beside DL/I programs**: in the
same `sql` section of the server that holds the store for its programs (`dli` section), a user
with `"psb": FILE` (agent PSB) in place of `tenant`/`principal`, plus optional `key_file` (TOKEN
masks); each statement reads one committed version, never waits for a program's locks
(docs/sql.md "Beside DL/I programs"). **SQL writes** (off by default): `"writes": true` in that
`sql` section (image: `OLIVIADB_SQL_WRITES=1`, which moves the projection into `oliviadb-server`
with a `dli` section); without it writes are 25006 and a profile PSB with an update PROCOPT
stops the server at start. Rights per profile PSB PROCOPT (SENSEG's, else the PCB's): I insert,
R replace, D delete, A all, G read only (42501 otherwise); a writer's PCB has no SENFLD or K and
`ROWS ... ALL=YES`. Give each writer its own narrow PSB (e.g. SENSEG PROCOPT=R on one segment),
keep writes off in production unless a correction procedure needs them, and set
`dli.programs.lock_timeout_s` so an SQL session never holds records indefinitely (55P03).
**DBD/PSB, a store no server holds**:
`oliviadb-sql-server --config sql.json` (the image starts it with the demo or custom SQL paths, unless `OLIVIADB_SQL=0`). Keys: `listen` (127.0.0.1:5432),
`replica`, `library`, `databases`, `users` (`name`, `password` verifier, `psb` agent PSB,
`attrs`, `scan_rows` 100,000, `timeout_ms` 30,000), `tls`, `key_file` (TOKEN masks as the agent
API), `max_connections` 100, `max_connections_per_address`, `auth_timeout_ms` 60,000,
`idle_timeout_ms`. `OLIVIADB_SQL_LOG=1` logs statements. On an HA pair: `oliviadb-ha-node ...
--sql sql.json`; the standby serves, the primary refuses sessions (57P03) while it has one.

## 8. High availability (OliviaDB Enterprise)

Two data nodes and a witness, `oliviadb-ha-node` on each, mutual TLS between them (one CA; a
certificate per process whose DNS name is its id), the same 32-byte `master.key` on both data
nodes:

```sh
oliviadb-ha-node --role witness --id witness --listen W:7700 --peer node-a=A:7700 --peer node-b=B:7700 \
  --state /srv/oliviadb/witness.state --ca ca.pem --cert witness.pem --key witness.key
oliviadb-ha-node --role data --id node-a --listen A:7700 --peer node-b=B:7700 --witness witness=W:7700 \
  --dir /srv/oliviadb --ca ca.pem --cert node-a.pem --key node-a.key \
  --memory --master-key master.key --serve server.json --peer-url https://B:8443 --initial
# node-b: the same without --initial, with its own id, certificate and --peer-url
```

* Each process runs until SIGTERM or SIGINT (stdin may be `/dev/null`); under systemd one unit
  each with `Restart=on-failure` (a node whose disk fails exits 3 and comes back as standby).
* `--timing SYNC,LEASE,FAIL,MARGIN` (ms, default `2000,5000,3000,500`; it must hold `LEASE >
  FAIL + MARGIN`, `SYNC < LEASE`, `LEASE > 2 * MARGIN`). The nodes' network API takes the
  configuration's `http_limits` as a single server does.
* Check: the primary `/readyz` 200 and `/healthz` `{"status":"ok"}`; the standby 503 and
  `{"status":"standby"}`. Load balancer on `/readyz`; clients get both URLs.
* Failover is automatic after the lease. The old primary restarts as standby (without
  `--initial`) and catches up. Failback: stop the current primary; the other takes over;
  restart the stopped one. With the standby away, the primary refuses durable writes (503
  `standby behind`) until it is back.
* Clients see 503 `unavailable` (`retryable`, names the primary: resend there) and 504
  `outcome-unknown` (committed, not confirmed: read before resending).

## Where things are documented

Operate (overview, sizing), The container image (variables, hardened run, upgrades),
Operations (monitor, check, backup and restore, rotation, audit log, write freeze, the
`oliviadb` command), Limits, High availability, SQL projection, Models.
