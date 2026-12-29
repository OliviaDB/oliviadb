<!-- SPDX-License-Identifier: Apache-2.0 -->
# 8. Capacity and tuning

## When to use it

* You are sizing a new installation, or the data is growing and you want to know what to add.
* Something is slow or refused for lack of a resource (cache misses, `503 busy`, `429`) and you
  want to change the **right** setting.

This page lists the switches that exist, with their exact keys, and says how to see whether a
change helped. It gives **no performance figures**: what a setting gains depends on your data,
disk and traffic. Measure on a copy of your workload; the evidence page ([performance](../performance.md))
says how OliviaDB was measured against PostgreSQL, on what.

## Prerequisites

* A baseline of the signals in [monitoring](monitoring.md): the block cache hit ratio per tree, the
  trees' bytes, `oliviadb_http_in_flight`, the status counts, the retry factor.
* A **staging copy** of the data and the workload to try a change on. Change one setting at a time.
* Free disk for a backup and for compaction ([install, size it](install.md#4-size-it)).

## Basics

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/rb-capacity.svg"

<figcaption>Memory goes to the block caches, the recall index, the models and requests in flight; the disk holds the data, its history and the write-ahead logs; the statistics tell which of them is short</figcaption>
</figure>

A server keeps its data in log-structured trees. A **block cache** holds recently read table blocks in
memory; a read that misses it reads the block from disk. A write goes to a write-ahead log, then to a
table when the log is flushed; **compaction** rewrites tables in the background and needs free disk and some
CPU. **Group commit** lets many concurrent writers share one log sync. The settings below move memory
and limits between these parts.

## Steps

### 1. Memory: the block cache and the recall index

| Key (configuration) | Environment variable (image) | Default | Means |
|---|---|---|---|
| `cache_mb` | `OLIVIADB_CACHE_MB` | none: 64 MiB for each tree | one block cache of that many MiB shared by the trees of agent memory, agent state, native aggregates and the DL/I databases (allocated once for the process; before 0.6.0 the DL/I stores took a second one of the same size) |
| `memtable_mb` | `OLIVIADB_MEMTABLE_MB` | none: each tree flushes at its own size (8 MiB) | one memtable budget in MiB for every tree of the process: while the trees together hold more than this, a tree holding at least an eighth of its own size flushes early. Without it the memtables of many trees add up (8 MiB each). The budget bounds memory held by memtables, not the work of flushing: a small value makes small tables and more compaction |
| `compression` | `OLIVIADB_TABLE_COMPRESSION` | `none` | `none` or `lz4` for the data blocks of tables written from now on (tables of both kinds are read; compaction converts); the start log says which is in effect; no downgrade to 0.6.0 once a tree holds a lz4 table ([upgrade](../upgrade-0.6.md#rolling-back-from-061-with-lz4-tables)) |
| `recall_index_mb` | `OLIVIADB_RECALL_INDEX_MB` | 256 | the agent memory's recall index budget in MiB (1 or more) |
| `models` | `OLIVIADB_MODELS`, `_EMBEDDER`, `_RERANKER`, `_GUARD`, `_MASKER` | none: the lexical embedder | the built-in models; the embedder is about 134 MB on disk, the guard and the masker about 500 MB of memory each ([models](../models.md)). Leave them off to save the memory |
| (environment only) `OLIVIADB_VECTOR_CACHE_MIB` | the same | 3072 | the estimated graph memory allowance of vector indexes, shared among vector declarations, 0 to 32768; zero disables graph construction; it is not a process memory limit ([vector search](../vector-search.md)) |

How to decide: read `GET /v1/admin/stats`. Per tree, `block_cache.hits` and `misses` give the hit ratio;
`memory.index.resident_bytes` against `budget_bytes` says whether the recall index fills its budget.
Raise `cache_mb` when the ratio is low and the machine has memory to spare, and check that the process does
not swap. The cache is an upper bound for the blocks, not the whole memory use: leave room for requests in
flight, the operating system's page cache and the other parts above.

The example starts a server with both settings and reads what the server reports:

<!-- test: guide-rb-capacity/01-memory.sh -->
```sh
(umask 077; openssl rand -hex 24 > ops-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8080", "dir": "data", "cache_mb": 128, "recall_index_mb": 64,
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < ops-key)",
               "tenant": "acme", "principal": "ops", "scopes": ["read", "write", "admin"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS -H "Authorization: Bearer $(cat ops-key)" http://127.0.0.1:8080/v1/admin/stats | python3 -c '
import json, sys
s = json.load(sys.stdin)
print("recall index budget MiB:", s["memory"]["index"]["budget_bytes"] // (1 << 20))
for t in s["trees"]:
    print(t["tree"], "cache hits/misses:", t["block_cache"]["hits"], t["block_cache"]["misses"])'
# A value outside its range is refused at start, naming the setting.
echo '{"listen": "127.0.0.1:8081", "dir": "data2", "recall_index_mb": 0}' > bad.json
if oliviadb-server --config bad.json 2> bad.err; then echo "started: wrong"; exit 1; fi
cat bad.err
```

```text
recall index budget MiB: 64
durable cache hits/misses: 22 3
session cache hits/misses: 14 1
state cache hits/misses: 0 0
oliviadb-server: fatal: recall_index_mb: a number of MiB from 1
```

Both are read at start: change the file and restart (`SIGTERM` drains requests first; see
[monitoring](monitoring.md) for what to watch afterwards).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, tune the memory of our OliviaDB server on a staging copy. Record
    the block cache hits and misses per tree from GET /v1/admin/stats after our typical workload, then
    set cache_mb to X (the machine has Y GiB free, leave room for requests and the page cache),
    restart, run the same workload and compare. Report the hit ratio before and after, the
    process's memory, and recall_index_mb's resident and budget bytes. Change nothing on production
    without my approval, and make no claim about speed that you did not measure.
    ```

### 2. Disk and compaction

There is no switch for compaction's pace. The levers are free space and rewriting:

* **Free space:** keep at least twice the data on the file system, plus room for a backup if it is on the same
  disk. A full disk freezes writes ([incident](incidents.md#disk-full-and-write-freeze)). Watch `bytes_flushed`
  and `bytes_compacted` per tree in `/v1/admin/stats`.
* **Reorganize after heavy updates or deletes:** `oliviadb reorg --native-socket FILE` rewrites the data tables
  online (reads and writes go on); it needs a second copy of the largest tree's space; `--status` shows a
  job. The API key goes on standard input; `native_socket` is a setting of the configuration ([operations,
  reorganize storage](../operations.md#reorganize-storage-online)).
* **History:** versions are kept for the longest `history` of the served aggregates, at least a day; shorten
  `history` in the schema only by a planned schema change.

What the [engine's gauges](../observability.md#write-amplification-stalls-and-tree-locks) normally show, and
what to do otherwise:

| Signal | Normal | Otherwise |
|---|---|---|
| `oliviadb_tree_write_amplification` | 1 until the first compaction, then growing with the number of levels in use. Each level is ten times the one above, and leveled compaction rewrites a byte several times per level: single digits to a few tens (the [RocksDB tuning guide](https://github.com/facebook/rocksdb/wiki/RocksDB-Tuning-Guide) works out 33 for four levels of this shape) | a value that keeps rising under a steady load: compare the written bytes by level; a larger `memtable_mb` makes fewer, larger tables |
| stall time, `reason="memtables"` | none | flushes are slower than the writes: a slow disk, or a burst larger than the memtables. Raise `memtable_mb`, spread bulk loads out |
| stall time, `reason="level0"` | none | compaction is behind: check the disk's write rate and free space; spread bulk loads out |
| `oliviadb_tree_lock_wait_microseconds_total` | small beside the request time: a rate of a few milliseconds of waiting per second | readers wait for writers: look at the long holds and their lines, and at the stalls (a stalled commit holds the lock) |
| `oliviadb_tree_lock_long_holds_total` | does not move | read the `long_lock_hold` line: `stalled_ms` near `held_ms` is a stall (above); otherwise `at` names the work |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, check the disk of our OliviaDB server: free space of the data
    directory's file system against twice the data size, and bytes_flushed and bytes_compacted per
    tree from /v1/admin/stats. If there is room for a second copy of the largest tree, request one online
    reorg through the native socket (key on standard input, never in the command line), record its
    job id and the table bytes before and after, and do not advance any history watermark to make the
    numbers smaller.
    ```

### 3. Requests: limits, workers and the blocking pool

Limits protect the server from overload and tell a client to wait. They answer with a definite error when
reached ([limits](../limits.md) lists each default and the error). The configuration keys:

| Key | Members | What it limits |
|---|---|---|
| `http_limits` | `max_connections`, `max_connections_per_address`, `handshake_timeout_ms`, `header_timeout_ms`, `body_timeout_ms`, `idle_timeout_ms`, `requests_per_second_per_address`, `burst_per_address`, `requests_per_second_per_caller`, `burst_per_caller`, `max_blocking`, `blocking_wait_ms`, `max_unauthenticated_per_address` (Redis protocol) | the HTTP listener; `max_blocking` and `blocking_wait_ms` also apply to native requests. A rate that is reached answers 429 with `Retry-After`, a full blocking pool 503 `busy` |
| `native_limits` | `max_frame`, `max_streams`, `max_connections`, `max_connections_per_address`, `max_descriptors`, `handshake_timeout_ms`, `idle_timeout_ms`, `max_unauthenticated_per_address` | the native protocol |
| `sql` | `max_unauthenticated_per_address` (with the SQL listener's other keys, [SQL](../sql.md)) | connections that have not authenticated yet ([limits](../limits.md)) |
| `txn_limits` | `default_records`, `max_records`, `max_bytes` | records and bytes one aggregate transaction may write (defaults 100, 256, 4 MiB); a transaction of many records holds them all until it commits |
| `watch_limits`, `stream_limits` | `max_per_principal`, `max_total`, `max_events`, `max_targets`, `idle_ms`; `max_total`, `max_per_principal` | watches and event streams |
| `memory_query` | `scan_rows`, `timeout_ms` | the rows and the time one `memory_query` statement may use |
| `type_stats_interval_secs` | | how often per-type statistics are sampled (default 300; `0` turns it off, 10 to 86400) |
| `change_interval_ms` | | how often open change streams look for changes (10 to 60000, default 250) |
| `shutdown_grace_ms` | | how long SIGTERM waits for requests that only read (default 30000) |
| (environment) `OLIVIADB_WORKER_THREADS` | | worker threads, 1 to 1024; default twice the CPUs, at least 16 |

In the image the `OLIVIADB_TXN_*`, `OLIVIADB_CHANGE_INTERVAL_MS` and `OLIVIADB_HTTP_LIMITS=off` variables
set some of these ([image variables](../docker.md#every-variable)); the rest need your own configuration.

When to change them:

* `429` from one address that is a proxy or a gateway: raise `requests_per_second_per_address` (and the burst),
  rather than the per-caller rate. Everything behind a Docker gateway shares one address.
* `503 busy` with low CPU: the blocking pool is full of requests that wait for storage (a cache that misses
  blocks the worker that reads); look at the cache first, then `max_blocking`.
* Do **not** raise `max_frame` or the transaction limits to fit a client that sends too much at once; split
  the work.

The same server with a changed limit, and the setting that is refused when out of range, in the example
below:

<!-- test: guide-rb-capacity/02-limits.sh -->
```sh
kill "$(cat oliviadb.pid)"; for i in $(seq 150); do kill -0 "$(cat oliviadb.pid)" 2>/dev/null || break; sleep 0.2; done
python3 - <<'EOF'
import json
c = json.load(open("config.json"))
c["http_limits"] = {"requests_per_second_per_address": 2000, "burst_per_address": 4000, "max_blocking": 512}
c["type_stats_interval_secs"] = 60
json.dump(c, open("config.json", "w"))
EOF
OLIVIADB_WORKER_THREADS=32 oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
for i in $(seq 150); do curl -fsS http://127.0.0.1:8080/readyz >/dev/null 2>&1 && break; sleep 0.2; done
echo "started with the new limits"
echo '{"listen": "127.0.0.1:8081", "dir": "data3"}' > ok.json
if OLIVIADB_WORKER_THREADS=0 oliviadb-server --config ok.json 2> bad2.err; then echo "started: wrong"; exit 1; fi
cat bad2.err
```

```text
started with the new limits
oliviadb-server: fatal: OLIVIADB_WORKER_THREADS: a number from 1 to 1024
```

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, find out which limit our OliviaDB clients hit: the 429, 503 and 504
    counts from /metrics (oliviadb_http_requests_total by status), the address and principal in the
    audit log, and oliviadb_http_in_flight. Propose the one limit to change (http_limits keys, never
    max_frame or txn_limits to fit a client that sends too much), apply it on staging, restart,
    rerun the workload and report the counts before and after. Production only with my approval.
    ```

### 4. DL/I programs: read-ahead, prefetch, patterns

For DL/I programs through the server, three read-aheads cut round trips; all are on by default. Each has a
switch to turn it off, so that you can see what a program does without it:

| Switch | Where | Effect | Off |
|---|---|---|---|
| `OLIVIADB_DLI_READ_AHEAD=N` | the program's environment (the library) | the most calls asked of the server to run ahead of a GN, GNP, GHN or GHNP; default 1024; the window follows the program | `0`: no read-ahead of any kind |
| `OLIVIADB_DLI_RECORD_PREFETCH` | the library (or the connect option `record_prefetch`) | the database record after a GU in the GU's answer | `0` |
| `OLIVIADB_DLI_PATTERN` | the library (or the connect option `pattern`) | learn a program's call pattern and answer a dossier in one request | `0` |
| `programs.record_prefetch_bytes` | `dli` section of the server | the most bytes of a record sent with a GU's answer; default 262144 | `0` |
| `programs.pattern_bytes` | `dli` section of the server | the most bytes of one pattern's results sent ahead | `0` |

`GET /v1/admin/stats`, section `dli_server`, counts `requests`, `read_aheads`, `ahead_results` and `ahead_unused`
(results sent and not used), and `pattern_*` counters: `ahead_unused` rising means read-ahead is wasted on that
program. Details and what is not read ahead (PROCOPT GO, Fast Path, GSAM): [DL/I quick start](../dli-quickstart.md#fewer-round-trips-read-ahead-and-the-whole-record).

**Data set groups** store the segment types of an HDAM or HIDAM database apart, as its `DATASET`
statements declare, so that a walk over one type reads only its blocks. They cost a read when a
whole record is read, and a database that holds data changes layout only by a reload
([storage layout](../storage-layout.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, measure what read-ahead does for our DL/I program P against a staging
    server: run it once with the defaults and once with OLIVIADB_DLI_READ_AHEAD=0, and report the requests,
    read_aheads, ahead_results and ahead_unused of the dli_server section of /v1/admin/stats for each,
    and the elapsed time of each run. Say what the numbers show for this program, and do not generalise
    to other programs.
    ```

### 5. Group commit

A write is acknowledged only after a log sync that covers it. **Group commit** lets writers that commit at
about the same time share one sync: one waiter (the leader) syncs while the rest wait, and one sync acknowledges
every commit made before it started. A leader waits at most a short, bounded time (at most 2 ms and a quarter of a
sync's time) for other writers to join. It is **always on, with no tuning switch**; it never changes what a sync
covers or whether a write is acknowledged without one ([DL/I features](../features.md): "there is no switch").

For measurement only, the core reads the environment variable `OLIVIADB_GROUP_COMMIT_DELAY` once at start: the value
`off` makes every leader sync at once, without waiting for other writers. It exists to measure what the wait gives on
your host; leave it unset in production. The statistics show the effect: `dli_server` has `gc_syncs`, `gc_covered`,
`gc_waits` and `wal_sync_ns`. The cost of a write's sync is the subject of
[issue #210](https://github.com/OliviaDB/oliviadb/issues/210) (open): do not expect a switch for it yet.

A write with `durability: "session"` (agent memory) skips the sync per write, so a machine crash may lose the last
moments: use it only for data you can lose ([agent memory](../agent-memory.md)).

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, look at the write path of our OliviaDB server under our write load:
    from /v1/admin/stats (dli_server section) report gc_syncs, gc_covered and wal_sync_ns, and the
    transactions object. Say how many commits one sync covers on average. Do not set
    OLIVIADB_GROUP_COMMIT_DELAY on production; if I ask for a comparison, do it on a staging copy and
    report the numbers without interpretation beyond that.
    ```

### 6. Beyond one node

What one node can hold is not yet audited for very large data: the audit of size limits for a trillion
segments and 100 TB ([issue #213](https://github.com/OliviaDB/oliviadb/issues/213)) and a scale test of 1 to 10
billion segments on one node, with the distributed engine on several ([issue
#214](https://github.com/OliviaDB/oliviadb/issues/214)), are **open**. The distributed engine is in development ([multi-Raft](../multi-raft.md), an
Enterprise preview on one host): do not size a production system on it. The supported ways to more capacity today are a bigger
machine, and the Enterprise pair for availability, not for more data ([high availability](high-availability.md)).

### Choosing `memtable_mb`: measured

Policy compared at the same writes (`cargo bench -p oliviadb-core --bench memtable_policy`: 64 trees of 4 MiB own memtable, 500000 two-key commits skewed to a quarter of the trees, background flush and compaction, writer commit latency; two runs, each value shown as run 1 / run 2, on a loaded laptop, so indicative only):

| Policy | Peak memtables (MiB) | p99.9 commit (ms) | Flushes / compactions |
| --- | --- | --- | --- |
| per tree (no `memtable_mb`) | 78.2 / 78.0 | 0.069 / 0.062 | 16 / 0 |
| shared, a quarter of the sum of the trees' own sizes | 64.0 / 64.0 | 0.064 / 0.036 | 21 / 0 |
| shared, a sixteenth | 27.3 / 26.8 | 4.05 / 3.96 | 193 / 32 |

A budget of about a quarter of the sum bounds memory at no cost in the tail; a sixteenth bounds it harder but the many small tables and the compaction they cause raise the p99.9 by about 60 times and cut throughput by a third to a half. Set `memtable_mb` from the memory you can spare, not below about a quarter of (trees x 8 MiB) unless memory forces it; the default stays per tree, as the engine's behaviour without the option is unchanged.

### 7. Asynchronous indexes that fall behind

A lookup of an `async` index and a vector search answer with `applied_through`; the same gap is on
`/metrics` for every index ([the gauges](../observability.md#asynchronous-indexes)). Seconds near
zero, with short peaks after a bulk load, are normal. When `oliviadb_index_lag_seconds` stays
above 60:

* `oliviadb_index_building` is 1: the index is being built or rebuilt. Wait; a large vector index
  takes the time its embedding model needs for every text.
* `kind="vector"` and the server's standard error says `vector index embedder failed`: check the
  embedding model.
* `oliviadb_storage_frozen` is 1: nothing is applied while writes are frozen
  ([write freeze](incidents.md#disk-full-and-write-freeze)).
* Otherwise the writes arrive faster than one pass applies them. Spread a bulk load out, or make
  the index synchronous if lookups cannot wait (a `vector` index is always asynchronous).

## What can go wrong

| You see | Cause | Do |
|---|---|---|
| the server stops at start naming a setting (`recall_index_mb: a number of MiB from 1`, `OLIVIADB_WORKER_THREADS: a number from 1 to 1024`) | a value out of range | fix the value; nothing was started |
| the cache hit ratio did not improve after raising `cache_mb` | the working set is bigger than the cache, or the misses are first reads after a restart | compare after the workload has run; consider the disk and the schema's indexes |
| the process is killed by the system for memory | caches, the recall index, models and requests together exceed memory | lower `cache_mb`, turn the models off, or add memory |
| `503 busy` persists after raising `max_blocking` | the work behind it is slow, not queued | [a slow query or program](incidents.md#a-slow-query-or-program) |
| a reorg job fails for space | no room for a second copy of the tree | free disk first; never advance the history watermark to shrink the numbers |

Stop the example server with `kill $(cat oliviadb.pid)`; the runner does it after the group.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-operate skill, review the capacity of our OliviaDB server against
    docs/runbooks/capacity.md: free disk against twice the data, the cache hit ratio per tree, the recall
    index's resident bytes against its budget, the status counts for 429, 503 and 504, and the retry factor. For
    each, say whether it is healthy or which exact key (cache_mb, recall_index_mb, http_limits.*) would change it
    and by how much you would try first on staging. Make no performance claim you did not measure, and
    change nothing without my approval.
    ```
