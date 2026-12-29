<!-- SPDX-License-Identifier: Apache-2.0 -->
# Observability and profiling

Use traces to see where one request spent its time, and metrics to see whether the same
thing is happening across the server. Use the developer diagnostics to see how a particular
query reached its data. You can use either independently; neither requires a collector by
default. The [health and Prometheus endpoints](operations.md#monitor) keep working without
OpenTelemetry.

## Send telemetry to a collector

Give `oliviadb-server` these environment variables at startup. For example, with an OTLP
HTTP receiver on the same host:

```sh
OLIVIADB_OTLP=http/protobuf OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
  OLIVIADB_TRACE_RATIO=0.1 OTEL_SERVICE_NAME=oliviadb \
  oliviadb-server --config server.json
```

| Setting | Default | What it changes |
|---|---|---|
| `OLIVIADB_OTLP` | `off` | `grpc` or `http/protobuf` starts OTLP export. The `OTEL_*` variables alone do not enable it. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | local OTLP receiver for the selected transport | Set the collector's base URL. HTTP appends `/v1/traces` and `/v1/metrics`; gRPC uses its export services. `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` and `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` take precedence and are complete URLs. Include the scheme explicitly. |
| `OLIVIADB_TRACE_RATIO` | `1` when OTLP is on | Fraction of new traces to sample, from `0` to `1`. For any positive ratio, a valid upstream parent's sampling decision takes precedence. At `0` the trace pipeline is not built, even for an upstream sampled trace. |
| `OLIVIADB_TRACE_HEALTH` | `0` | `1` includes `/healthz`, `/livez`, `/readyz`, and `/metrics` in request tracing. By default those probe and scrape routes are excluded so they do not drown application traces. |
| `OLIVIADB_OTLP_METRICS` | `1` when OTLP is on | `0` disables metric export. Use `1` with a trace ratio of `0` for metrics only. |
| `OTEL_SERVICE_NAME` | the serving binary's name | Overrides `service.name`. |
| `OTEL_RESOURCE_ATTRIBUTES` | no extra attributes | Resource metadata such as `deployment.environment.name=test,service.namespace=database`. Do not put keys or secrets here. |
| `OTEL_EXPORTER_OTLP_HEADERS` | none | Optional comma-separated export authorization or routing headers, supplied by the deployment. Set `OTEL_EXPORTER_OTLP_TRACES_HEADERS` or `OTEL_EXPORTER_OTLP_METRICS_HEADERS` for one signal. These are not request headers. |

Use a trusted collector. Keep export authorization headers out of command lines, examples,
and logs. The exporters batch spans and read metrics periodically on background workers;
a collector outage does not block the database request waiting for an export. Telemetry
is best effort: a full batch queue or an interrupted process can lose spans. Validate
export by querying the collector for the service and making a sampled test request.
Check the transport, receiver address, and header configuration if no batches arrive.
See the [OTLP exporter specification][otlp-config] for the SDK's endpoint and header
syntax and [opentelemetry-otlp][otlp-rust] and [opentelemetry-sdk][sdk-rust] for the Rust
exporter and SDK (Apache-2.0).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, turn on OpenTelemetry export for our OliviaDB server
    to the collector at http://127.0.0.1:4318 with OLIVIADB_OTLP=http/protobuf and a trace
    ratio of 0.1. Send one request with a traceparent header, find its trace in the
    collector, and confirm that no key, value or token appears in any span attribute.
    Then set OLIVIADB_OTLP=off and confirm the server opens no connection to the collector.
    ```

### Traces

The server records one span for each data-plane request: native, MCP, DL/I, SQL and HTTP.
On the PostgreSQL wire this covers simple Query, extended Execute, and Describe. A
simple Query can contain several statements, and describing a portal can materialize it
before the first Execute. A stream can continue after the initial HTTP response;
the native change stream's request span ends at cancel or completion. Wire framing,
connection setup and authentication messages on non-HTTP transports are not database
requests.

A request's span is named by its route template and its method (`POST /v1/memory/recall`, `GET /v1/aggregates/{path}`; the same templates as the metrics, never a key or a statement) and an MCP call by its method and tool (`mcp tools/call memory_remember`). All the storage reads of a request are **one** child span, `storage.read`, with `oliviadb.storage.reads`, `oliviadb.storage.read_bytes` and the time spent in them, not one span each (one slow memory query used to export 8,553 spans); each other phase exports at most 32 spans per request, and `oliviadb.spans_omitted` on the request's span says how many were left out.

Where work runs in the request, child spans mark storage reads, writes, commits, group
commit waits, lock waits, vector and BM25 maintenance, embedder and reranker calls, and
replication waits. Maintenance and replication applying changes without an active request
are not children of a client request. A native request retried on the blocking pool may
show work from its first attempt as well.

Database attributes use `db.system.name=oliviadb` and `db.operation.name`; the `db.system`
and `db.operation` aliases are also set. HTTP server spans also carry `http.request.method`,
`http.response.status_code`, `http.route`, `url.scheme`, and `server.address`, and follow
the [OpenTelemetry HTTP semantic conventions][http-semconv]: 4xx responses leave the server
span status unset, and only 5xx sets `Error`. See the [database semantic conventions][semconv].
Operations, protocol labels and status codes are from the server, not from user strings.
Spans do not include raw paths, SQL text, SSAs (segment search arguments), query literals,
values, keys, or credentials. `server.address` is the host name of the request's `Host` header,
as the conventions ask, so it is text the caller sent. Do not copy raw user data into resource attributes either.
The existing audit log and standalone SQL statement debug log are separate from tracing.

A request that read one collection (an aggregate type) also has `db.collection.name`, the name from
the schema, and `db.query.summary`, the operation and that name (`GET Doc`, `lookup Customer`): a
low-cardinality key to group by. A request that read several, or wrote, has neither. On a span of
the native protocol, MCP or DL/I a failure also has `db.response.status_code` (the status the
server answered, as a string) and `error.type`; HTTP spans follow the HTTP conventions instead.
No attribute holds a key, a value or text the caller sent. See the OpenTelemetry
[database span conventions](https://opentelemetry.io/docs/specs/semconv/db/database-spans/).

The server accepts [W3C `traceparent`][w3c] as follows:

| Client | Where to send it |
|---|---|
| HTTP and MCP over HTTP | `traceparent` header |
| MCP over stdio | `params._meta.traceparent` in the request |
| Native data requests | `traceparent` string in the `REQUEST` query map |
| DL/I program frames and PostgreSQL messages | No request metadata carrier; the server starts a new trace |

The header is checked against the grammar of W3C Trace Context section 3.2.2 (lowercase
hex, 32 and 16 digits, no all-zero id, version `ff` refused) before it is used. An
invalid input starts a new trace. A valid upstream parent that is sampled makes the request
sampled whatever the ratio, so a client can raise your export volume; set the ratio to `0`
to ignore upstream decisions. The server does not import arbitrary baggage or
`tracestate` into telemetry.

### Client spans (Java)

The module `com.olivia-db:oliviadb-otel` (OpenTelemetry API 1.68) puts the client side of a request in the same
trace as the server's:

* `db.instrument(new OtelRequestInstrumentation(openTelemetry))` (or `OtelRequestInstrumentation.global()`)
  makes a typed `Db` open a client span for each request, named `oliviadb <operation>` (`read`, `write`, `txn`,
  `lookup`, `search`, `changes`). It is a child of the span current on the calling thread, is current while the
  request is sent, and ends with it: status error and the exception recorded when the request failed. Its
  attributes are `db.system.name=oliviadb`, `db.operation.name` and `oliviadb.outcome` (`ok`, the HTTP status
  of a refusal, or `error`); a key or a path is never an attribute.
* `OliviaDbClient.builder(url).traceparent(OtelTraceparent.current())` (and `NativeClient.traceparent(..)`)
  sends the current span as the request's `traceparent`, so the server's spans become its children.
  `OtelTraceparent.current()` answers `null` when there is no current span.

### Metrics

The admin-only `/metrics` scrape and the OTLP metric export publish the same set of metrics:
HTTP requests and latency by route template, native requests and latency, SQL queries, DL/I
calls, MCP tool calls by bounded tool name, requests in flight, stream polls, transaction
counts and refusals, storage tree diagnostics and block cache counters, recall index resident
and budget bytes, `oliviadb_storage_frozen`, data directory disk space, standard `process_*`
resource metrics, TLS leaf and chain certificate expiry timestamps, API key and JWKS status,
server-run online baseline backups, and continuous PITR archive lag/runs. Ready-to-use Grafana
dashboard JSON, Prometheus alert rules, and a local Compose stack live in `deploy/monitoring/`,
with product setup guides on the [Observability integrations](integrations.md#observability)
page. The counters are cumulative by default. Labels use bounded sets only: route templates,
operations, or known tool names—never tenant names, users, raw paths, keys, or statement text.

| Metric | What it counts |
|---|---|
| `oliviadb_native_requests_total{op,status}` | finished native requests; status `499` means cancellation or disconnect |
| `oliviadb_native_in_flight` | unfinished native requests other than long-lived streams |
| `oliviadb_native_connections` | admitted connections at the native protocol layer; not TLS handshakes or refusal sockets |
| `oliviadb_native_streams` | unfinished native requests and open change and control streams |
| `oliviadb_native_refusals_total{reason}` | rejected sockets (`connections`) and requests over the `max_streams` limit (`streams`, P09/429) |
| `oliviadb_unauthenticated_refusals_total{listener}` | connections refused because too many had not authenticated yet (`native`, `resp`, `sql`) |
| `oliviadb_expiry_nodes_total{aggregate,state}`, `oliviadb_expiry_scanned_nodes_total`, `oliviadb_expiry_blocked_nodes` | nodes of types with `expires` ([Expiry](schema-language.md#expiry)): hidden from a read because expired (`state="hidden"`) and removed by the maintenance pass (`removed`); nodes the removal examined; subtrees the last pass could not remove |
| `oliviadb_native_change_streams`, `oliviadb_http_change_streams` | open native CHANGES streams and open HTTP change event streams (not JSON batches) |
| `oliviadb_stream_polls_total` | event-stream polls, including native CHANGES |
| `oliviadb_tree_l0_tables{tree}`, `oliviadb_tree_compaction_debt_bytes{tree}` | level 0 tables of a storage tree and the bytes compaction owes (all of level 0 once it holds its trigger, plus each deeper level's bytes above its target). The growth rate of the debt is the difference of two scrapes |
| `oliviadb_tree_memtable_bytes{tree}`, `oliviadb_tree_immutable_memtables{tree}`, `oliviadb_tree_memory_bytes{tree}` | the active memtable, full memtables waiting for their flush, and the memory the tree holds |
| `oliviadb_memtable_used_bytes`, `oliviadb_memtable_budget_bytes` | the memtable bytes all trees of the process hold together and the budget they share (`memtable_mb`; the budget series is absent when none is set). A tree flushes early once the first passes the second; the same two numbers are `memtable.used_bytes` and `memtable.budget_bytes` of `GET /v1/admin/stats`, which also has `memtable_bytes` per tree |
| `oliviadb_tree_wal_bytes{tree}`, `oliviadb_tree_sst_bytes{tree}`, `oliviadb_tree_manifest_bytes{tree}` | the current log file (preallocated space included), table files, manifest |
| `oliviadb_tree_stalls_total{tree}`, `oliviadb_tree_stall_microseconds_total{tree}`, `oliviadb_tree_flushes_total{tree}`, `oliviadb_tree_compactions_total{tree}`, `oliviadb_tree_bytes_logged_total{tree}` | commits stalled at a flush or compaction limit and for how long, flushes, compactions, log bytes |
| `oliviadb_tree_bytes_flushed_total{tree}`, `oliviadb_tree_compaction_read_bytes_total{tree,level}`, `oliviadb_tree_compaction_written_bytes_total{tree,level}`, `oliviadb_tree_write_amplification{tree}`, `oliviadb_tree_stall_reason_microseconds_total{tree,reason}`, `oliviadb_tree_lock_waits_total{tree}`, `oliviadb_tree_lock_wait_microseconds_total{tree}`, `oliviadb_tree_lock_long_holds_total{tree}` | what the engine writes per byte, why commits stall, and what the trees' locks cost ([below](#write-amplification-stalls-and-tree-locks)) |
| `oliviadb_tree_block_size_bytes{tree}`, `oliviadb_tree_cache_bytes{tree}`, `oliviadb_tree_memtable_limit_bytes{tree}`, `oliviadb_tree_log_prealloc_bytes{tree}`, `oliviadb_tree_sync{tree}`, `oliviadb_tree_lz4{tree}` | the options each storage tree runs with (the memory trees, and with `dli.store` the DL/I trees: `dli` and `dli/<directory>` for a database in its own store), read from the open tree: data block size of tables written from now on (4096 on the memory trees: point reads), block cache (`cache_mb`, or each tree's own default of 64 MiB without it), the memtable size at which it flushes, zero-filled log space kept ahead, whether the tree itself syncs its log (0: the group commit syncs), whether it writes LZ4 blocks. A standalone server and a replica node of the distributed engine report the same values for the same configuration (Refs OliviaDB/oliviadb#472) |
| `oliviadb_tree_cache_hits_total{tree}`, `oliviadb_tree_cache_misses_total{tree}` | block cache hits and misses of the node the tree runs on (trees on one `cache_mb` share the counts) |
| `oliviadb_native_request_duration_seconds` | Prometheus histogram by `op`, from dispatch to completion, including blocking-pool wait; for CHANGES it measures the lifetime of the stream |
| `oliviadb_http_request_duration_seconds` | HTTP request duration histogram by `route` template (never raw path or key), using the same bucket boundaries as `oliviadb_native_request_duration_seconds` (`0.0001` to `5` s) |
| `oliviadb_disk_free_bytes`, `oliviadb_disk_total_bytes` | bytes available to the server process (`f_bavail * f_frsize`) and total bytes of the data directory's filesystem (not reported on Windows) |
| `process_resident_memory_bytes`, `process_open_fds`, `process_max_fds`, `process_cpu_seconds_total` | standard Prometheus process gauges/counter: resident memory (bytes), currently open file descriptors, permitted file descriptor limit (`RLIMIT_NOFILE`), and cumulative user+system CPU seconds (not reported on Windows: the dashboard panels and alerts that use these series and the disk series stay empty there) |
| `oliviadb_tls_cert_expiry_timestamp_seconds`, `oliviadb_tls_chain_next_expiry_timestamp_seconds` | Unix epoch seconds (`notAfter`) of the server's leaf TLS certificate and of the earliest-expiring certificate in the rest of its chain (present when TLS is configured; updated immediately when `SIGHUP` reloads the certificate) |
| `oliviadb_backup_last_timestamp_seconds`, `oliviadb_backup_last_duration_seconds`, `oliviadb_backup_last_result{result}` | completion time (Unix seconds), duration (seconds), and outcome (`result="ok"` or `result="failed"`, 1 for the last result and 0 for the other) of the last backup run by the server (`POST /v1/admin/pitr/begin`; absent until one runs) |
| `oliviadb_tls_cert_expires_in_seconds`, `oliviadb_backup_last_success_age_seconds` | the same facts relative to now, for products whose queries cannot subtract from the current time: seconds until the first certificate of the served chain ends (negative once ended), and seconds since the last successful server-run backup (absent until one succeeds after start; a later failed one keeps it) |
| `oliviadb_recall_index_resident_bytes`, `oliviadb_recall_index_budget_bytes` | bytes currently resident in the agent memory recall index caches and the configured budget (`recall_index_mb`) |
| `oliviadb_sql_queries_total`, `oliviadb_sql_errors_total`, `oliviadb_sql_query_duration_seconds` | SQL queries executed (PostgreSQL wire listener and `memory_query`), failed queries, and duration histogram (no statement or user labels) |
| `oliviadb_dli_calls_total`, `oliviadb_dli_errors_total`, `oliviadb_dli_call_duration_seconds` | DL/I program frames and `/v1/dli/` read-view calls, errors, and duration histogram |
| `oliviadb_mcp_tool_calls_total{tool}`, `oliviadb_mcp_tool_errors_total{tool}` | MCP `tools/call` count and error count (JSON-RPC errors and `isError: true`) by known tool name; unrecognized names fold to `tool="unknown"` |
| `oliviadb_index_lag_commits{index,kind}`, `oliviadb_index_lag_seconds{index,kind}`, `oliviadb_index_building{index,kind}` | how far each asynchronous index is behind ([below](#asynchronous-indexes)) |
| `oliviadb_jwks_reloads_total{result}` | `jwks_file` reload attempts (`result="ok"` or `result="refused"`, present when `jwt.jwks_file` is configured) |

#### Write amplification, stalls and tree locks

The labels are bounded: `tree` is `durable`, `session` or `state`, `level` the level a
compaction writes to, `reason` one of two words. All counters start at zero when the server opens
its trees.

| Metric | What it says |
|---|---|
| `oliviadb_tree_bytes_flushed_total` | bytes of table files written from memtables |
| `oliviadb_tree_compaction_read_bytes_total`, `oliviadb_tree_compaction_written_bytes_total` | bytes of table files compactions read and wrote, by the level written to |
| `oliviadb_tree_write_amplification` | (flushed + written by compaction) / flushed, since the server started; 0 while nothing has been flushed. The write-ahead log is not counted: it is `oliviadb_tree_bytes_logged_total` |
| `oliviadb_tree_stall_reason_microseconds_total` | the part of `oliviadb_tree_stall_microseconds_total` spent waiting for the flush of a full memtable (`reason="memtables"`) and for a compaction while level 0 held too many tables (`reason="level0"`) |
| `oliviadb_tree_lock_waits_total`, `oliviadb_tree_lock_wait_microseconds_total` | readers that found the tree's lock taken, and how long they waited |
| `oliviadb_tree_lock_long_holds_total` | times the tree was held alone (a commit, a flush inside a commit, maintenance, replication) for longer than the set time |

A long hold also writes one line to standard error, for at most one hold of a tree in ten seconds:

```json
{"long_lock_hold":{"tree":"state","work":"commit","held_ms":1340,"stalled_ms":1295,"flushes":1,"compactions":0,"at":"oliviadb-memory/src/state.rs:1100","not_logged":0}}
```

`work` is `commit` or `exclusive` for the state tree and `write` for the other two; `stalled_ms`,
`flushes` and `compactions` are what happened during the hold; `at` is the place in the source
that took the lock; `not_logged` counts the long holds since the last line. The set time is 1000 ms;
`OLIVIADB_LOCK_HOLD_WARN_MS` sets another, and `0` switches the count and the line off. Neither
names a key, a value or a tenant.

What the counters cost: a reader that gets the lock at once makes one `try_read` in place of
`read` and reads no clock; an exclusive hold reads the clock twice and copies the tree's
counters. Measured on an Apple M-series laptop in a tight loop: no difference for a reader, and
about 0.05 µs more for an exclusive hold, which a commit takes once.

#### Asynchronous indexes

An `async` index and a `vector` index are brought up to date after the commit, by the server's
maintenance pass (once a second). Three gauges say how far each one is behind, with the labels
`index` (its name in the schema) and `kind` (`secondary` or `vector`, whose lag is also the
embedding queue):

| Metric | What it says |
|---|---|
| `oliviadb_index_lag_commits` | commits of native data that the index has not applied. Every commit counts until the pass has gone past it, also one that changes nothing the index covers. The count stops at 100000: that value means "at least" |
| `oliviadb_index_lag_seconds` | the time since the oldest of those commits; 0 when there is none |
| `oliviadb_index_building` | 1 while the index is built or rebuilt from the data (new, changed, or behind the history that is kept), else 0. An index not yet started then shows the commits that the change journal still holds, which can be none |

An index with nothing to do reports zero. One whose pass does not run, or whose embedding model
fails, reports its real lag, and it grows. The values are read when `/metrics` is scraped, from
the position each index already records and the change journal: writes pay nothing, and a scrape
reads one record per index plus one journal entry per commit that is not applied. There is one
series per declared asynchronous index, whatever the number of tenants and records. A node of the
distributed engine has none of these series.

#### Monitoring offline `oliviadb backup` runs

`oliviadb backup` runs as a separate CLI process reading the data directory directly (online
or while the server is stopped), so `oliviadb-server` cannot observe its runs. To alert on
scheduled `oliviadb backup` jobs alongside server metrics, have the backup cron or systemd
timer write Prometheus textfile metrics atomically for `node_exporter`
(`--collector.textfile.directory=/var/lib/node_exporter/textfile_collector`):

```sh
#!/bin/sh
set -eu
TEXTFILE=/var/lib/node_exporter/textfile_collector/oliviadb_cli_backup.prom
START=$(date +%s)
RESULT=0
if oliviadb backup --server-dir /var/lib/oliviadb --out "/backups/oliviadb-$START"; then
  RESULT=1
fi
END=$(date +%s)
DUR=$((END - START))
TMP="${TEXTFILE}.$$"
cat >"$TMP" <<EOF
# TYPE oliviadb_cli_backup_last_timestamp_seconds gauge
oliviadb_cli_backup_last_timestamp_seconds $END
# TYPE oliviadb_cli_backup_last_duration_seconds gauge
oliviadb_cli_backup_last_duration_seconds $DUR
# TYPE oliviadb_cli_backup_last_success gauge
oliviadb_cli_backup_last_success $RESULT
EOF
mv "$TMP" "$TEXTFILE"
[ "$RESULT" -eq 1 ]
```

## Diagnose one request

Use `explain=plan` to get only a plan and statistics, or `explain=stats` to get the
normal reply under `result` alongside `stats`. The caller needs the `admin` scope and
its normal read or write rights. A diagnostic request never bypasses row visibility or
masks; a refused read is still refused. The `explain` mode runs the read under its usual
limits and omits the rows. It takes work, unlike a SQL `EXPLAIN` without `ANALYZE`.

* **Native and MCP:** for GET on an aggregate path or DL/I read path, set the native
  `REQUEST` query map's `profile` value, or pass `"profile": "explain"` in the
  `aggregate_read` or `dli_read` MCP tool's arguments. The native diagnostic reply is a
  `JSON` frame instead of `ROWS`. `explain=stats` also works for native lookup, search,
  or writes (including `aggregate_txn` in MCP).
* **HTTP:** the same argument is a query parameter, for example
  `GET /v1/aggregates/Customer?limit=10&explain=plan`.
* **DL/I program calls:** a diagnostic native client can use the `DLI_EXPLAIN` frame
  (`0x40`), with the [ordinary DLI_CALL body](spec/dli-programs.md) on an already
  scheduled program. Use a database PCB and `GU`, `GN` or `GNP` with `seq=0`. The
  response is `JSON`, not a PCB mask or an I/O area. It includes the DL/I status and
  whether the call abended. This is a real retrieval, so it advances the program's
  position. Use a separate diagnostic program rather than replacing a call in an
  application. Its `stats` (and every `profile=stats` / `explain=stats` answer) carry `blocks`,
  the block-level cost of that call counted on the thread that ran it, not process-wide like
  the STAT call's `BLKREQ`/`INPOOL`/`READS`: `data_blocks` (distinct data blocks touched),
  `cache_hits` and `cache_misses` (lookups of blocks of every kind in the block cache),
  `disk_reads` (blocks of every kind read from disk), `tables` (distinct tables consulted),
  `index_partitions` and `filter_partitions` (lookups of those partitions, hit or miss) and
  `block_span` (for each table, the distance from its first to its last data block touched,
  inclusive, summed: a record stored together spans few blocks, one spread over a table many).
  A GU and the GNPs under it on a record that fits one block touch one or two data blocks;
  a record of 150 segments of 40 bytes in 512-byte blocks touches more than eleven. The MCP `dli_read` tool is the read-view diagnostic, not a way to invoke a
  scheduled program's PCB.
* **SQL:** add `"profile": true` to the SQL user's server configuration. `EXPLAIN
  SELECT ...` reports the access path, key pushdown and available index, with literals
  omitted. `EXPLAIN ANALYZE SELECT ...` (also `EXPLAIN (ANALYZE true) SELECT ...`)
  runs the same `SELECT` under the session's rights and limits, without returning its
  rows. A full unique-key probe has an estimate of at most one row; scans without
  cardinality statistics report an unknown estimate, not a fabricated count. ANALYZE
  reports actual output rows, entries examined and phase timings. A SQL user without
  the grant gets SQLSTATE `42501`. For the MCP `memory_query` tool the grant is `admin`.
  See [PostgreSQL EXPLAIN][pg-explain] for the distinction between planning and execution.

`stats.phase_ns` and `stats.phase_count` carry, per phase, the time and the number of sections
timed. Besides `storage.lock_wait` there is `storage.lock_hold`: the time the request held a
storage lock, which is what a queued writer waits behind (a long read guard blocks a writer
even on a fast network, so read both). It is timed in agent memory's locks, in a native transaction
(the tree's write lock while it commits, and the key locks of a pessimistic attempt), in a plain
write of the tree, and in a DL/I call (the system lock while the call runs). The read guard of a
plain tree read is not timed: only the wait for it is (`storage.lock_wait`). `storage.sync` is the time in a log sync the request ran
itself; a write that joined another request's group commit shows `storage.group_commit_wait`
instead. The `tree` label of the storage metrics is the tree's name (`durable`, `session`,
`state`) and nothing else: no tenant, account number or key appears in a label.
Not yet covered: per-class replication stage costs and queue age on the
HA nodes, decryption and access-check times per request, retries and conflicts per request, tree
open and eviction counts, and per-tree figures for the native aggregate and DL/I trees.

Aggregate and DL/I read-view plan paths contain only catalog type names. `index` is
`primary` or `listing` for aggregate reads and can name a secondary processing sequence
for a DL/I program retrieval. `segments_visited` counts candidates considered by the
reader, not rows shown. A qualified DL/I program path names its target types; an
unqualified sequential call has no requested path. DL/I paths outside hierarchical
retrieval can have no reported access path. Individual storage reads (including misses,
cursor steps and helper reads) and the storage value bytes they returned are reported
separately. `phase_ns` is inclusive, so phases can overlap. `storage.lock_wait` measures
instrumented lock acquisition and wait, not all scheduler delay. The counters describe
local instrumented storage, not remote backend disk I/O.

## Find slow or hot work

* Start with `OLIVIADB_SLOW_REQUEST_MS=50` to log requests taking at least 50 ms.
  The threshold is unset by default; `0` logs each instrumented request. Lines on standard
  error contain the protocol, operation class, status and elapsed microseconds, not the
  request's arguments or error text.
* Set `OLIVIADB_DLI_TRACE=1` to log DL/I program frames and read-view requests without a
  threshold. Remove the setting when done. A slow DL/I request is logged as slow if both
  switches apply. The trace is not a dump of PCB masks, SSAs or I/O areas.
* Start with `OLIVIADB_HOT_PROFILE=1` to count successful native aggregate gets, subtree
  reads and listings (including their HTTP and MCP forms). Ask for the top N with
  `profile_hot` in MCP, `GET /v1/admin/hot?limit=10` in HTTP, or native `REQUEST` route
  `0x10 PROFILE_HOT` (core extension) with empty path and body and a `limit` query option. All three are admin-only and
  confined to the caller's tenant. The default is 10, maximum 100. Counts are approximate
  lower bounds from a bounded table per category, reset on restart. Key IDs are opaque,
  keyed fingerprints of point-read keys; the fingerprint key is not exported or kept on
  disk. Listings contribute to aggregate counts only. There are no per-key metric labels.

## Measure tracing cost before a load test

Run the native wire GET benchmark on a quiet host. It uses one outstanding GET at a time
on a warm fixture, and sends sampled spans to an in-process OTLP/HTTP collector stub that
consumes the export. Metrics, slow logging and hot counters are off. It rotates the order
of off, ratio 0, and ratio 1 across nine rounds and prints the median nanoseconds per GET
and the overhead relative to off. This measures the request path, not network or
collector deployment costs. The ratio-0 target is less than 2%; rerun when other work
on the host makes the measurements noisy.

```sh
cargo test --release -p oliviadb-server --test observability \
  native_get_overhead -- --ignored --nocapture
```

[otlp-config]: https://opentelemetry.io/docs/specs/otel/protocol/exporter/
[otlp-rust]: https://docs.rs/opentelemetry-otlp/0.33.1/opentelemetry_otlp/
[sdk-rust]: https://docs.rs/opentelemetry_sdk/0.33.1/opentelemetry_sdk/
[semconv]: https://opentelemetry.io/docs/specs/semconv/database/database-spans/
[http-semconv]: https://opentelemetry.io/docs/specs/semconv/http/http-spans/
[w3c]: https://www.w3.org/TR/trace-context/#traceparent-header
[pg-explain]: https://www.postgresql.org/docs/16/sql-explain.html
