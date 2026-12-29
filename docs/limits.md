<!-- SPDX-License-Identifier: Apache-2.0 -->
# Limits

An application meets a few limits on every request: how many connections it may open, how
fast it may send, how much work the server takes at a time, and how large a request, a page
or a transaction may be. Each one answers with a definite error when it is reached, and most
can be changed in the server's configuration.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/limits.svg"

<figcaption>The limits a request meets, in order, and what a client gets past each</figcaption>
</figure>

## The limits your application meets

| Limit | Default | Past it, the client gets | Change it |
|---|---|---|---|
| Connections that have not authenticated yet | in all: Redis protocol 100; native and SQL three quarters of `max_connections`. No limit per client address by default: with all places taken, a newcomer waits up to 2 s for one; after 1 s, one from another address takes the oldest place of the address that holds the most. At most 128 newcomers wait; one more does not: it takes such a place at once, or is refused at once when its address holds the most (or as many) | closed (SQL: SQLSTATE 53300 first), a line on standard error at most every 10 s, `oliviadb_unauthenticated_refusals_total{listener}` | `max_unauthenticated_per_address` in `native_limits`, `http_limits` (Redis protocol) and `sql` (0: no limit) |
| Connections to the network API (the listener) | 1,024 in all, 256 from one client address | the connection is closed at once | `http_limits`: `max_connections`, `max_connections_per_address` (0: no limit) |
| Connections over the native protocol | 1,024 in all, 256 from one client address | retryable `ERROR 503` after READY if the one refusal slot is free; otherwise the socket is closed before negotiation | `native_limits` |
| Time to connect and send a request | TLS handshake 10 s, request head 10 s, body 60 s, idle ceiling 60 s; native handshake and partial frames 10 s, idle 300 s | HTTP 408 `request-timeout`, or the connection closed | `http_limits`: `handshake_timeout_ms`, `header_timeout_ms`, `body_timeout_ms`, `idle_timeout_ms`; `native_limits` |
| Request rate | 20,000 requests a second from one client address (bursts of 40,000), 10,000 a second from one caller (bursts of 20,000); the server logs them at start | HTTP 429 `rate-limited` with `Retry-After` (whole seconds, at least 1) and `retry-after-ms` (the exact wait, also `retry_after_ms` in the problem): wait that long and send again. Raise, or set to 0 for a benchmark or an internal service | `http_limits`: `requests_per_second_per_address`, `burst_per_address`, `requests_per_second_per_caller`, `burst_per_caller` (0: no limit) |
| Blocking requests worked on at a time, shared by HTTP and native | 256; a request waits at most 5 s for a place | HTTP or native 503 `busy`, retryable: the work did not run | `http_limits`: `max_blocking`, `blocking_wait_ms` |
| Native requests in flight on one connection | 1,024, advertised as `max_streams` in READY | native `ERROR 429` (`P09`), retryable; the connection stays open | `native_limits.max_streams` |
| Native change stream without credit | a stream opened with `credit=N` (`native-protocol.md` 3) sends at most the frames the client has granted with CREDIT, keeps only its position while paused, and is ended with ERROR 503 `stream-paused` (retryable, with the position to resume from) after 60 s without credit; a stream opened without `credit` is as before (TCP's back-pressure only) | native `ERROR 503`; the connection stays | `native_limits.credit_timeout_ms` |
| Native `CHANGES` streams and HTTP event streams of one principal | 8 per principal, 256 per server, shared by both protocols | native `ERROR 429` on that stream (the connection stays open), or HTTP 429 `too-many-requests` (retryable, with `Retry-After`); the place comes back when the stream ends or its connection drops | `stream_limits`: `max_per_principal`, `max_total` (the server warns at start when `max_per_principal` is above `max_total`) |
| HTTP/2 streams at once on one connection | 200, announced in the server's SETTINGS | the client library waits for a free stream; a stream opened anyway is reset (RFC 9113, 5.1.2) | fixed |
| HTTP request body | 1 MiB, including for `POST /v1/txn` and `POST /mcp` | HTTP 413 `body-too-large` | fixed |
| Incoming native-protocol frame | 1 MiB, including the frame header | native `ERROR 413` (`P08`); connection closed | `native_limits.max_frame` |
| A native-protocol frame before `AUTH_OK` | 16 KiB | native `ERROR 413` (`P08`); connection closed | fixed |
| `**` in a path | one lookup examines at most 1000 nodes; the different `**` paths of one transaction at most 100000 | `422` | fixed |
| A Redis `MULTI` queue, and the keys of `WATCH` | the server's `txn_limits`: 256 records, 4 MiB | `ERR` at the command; `EXEC` then answers `EXECABORT` | `txn_limits` |
| A page of a list | `limit` 1 to 1,000 entries; `offset` at most 10,000. The listing of aggregates (`GET /v1/aggregates/...`) refuses a `limit` outside 1 to 1,000 or one that is not a number with 422 `invalid-request` (member `limit`: the maximum); agent state (`state_list`) refuses it with the message `limit must be 1 to 1000`, answered 422; the memory lists (`memory_list_facts`, `memory_list_episodes`) are not 1 to 1,000 lists: their tool schema gives 1 to 200 | 422 | past 10,000 entries, page on with the cursor: pass the page's `next` as `after` (no depth limit) |
| A write transaction on aggregates | 4 MiB of writes when it ends and 64 MiB (16 times `max_bytes`) while it runs, counting what a later operation replaces; 64 MiB of answered values; a server ceiling of 256 aggregate records, even for a single-write route; 200,000 nodes rewritten by its `move` and `copy` operations together | 413 `txn-too-large`, with the limit and no count (a count would tell the size of what the caller may not read); a refused `copy`, `move` or `delete` says how to do it in parts; nothing is written | `txn_limits.max_bytes`, `txn_limits.max_records` |
| A profile's transaction scope | one aggregate record unless the profile says `txn scope cross`; cross scope allows 100 records (or `max_records`, when that is smaller) unless the profile specifies `max N records` | 403 outside the allowed scope; 413 `txn-too-large` over the cross-scope record count | the profile, `txn_limits.default_records` and `cross_txn` |
| Creating the first record of a new `subject` | bounded by the disk's cache flush: each new subject key is a file the server flushes, and keys created at the same moment share one flush of the directory. On a laptop SSD about 120 new subjects per second from one client and about 250 from sixteen; records of subjects that exist are not limited by this | none; the request waits | the disk |
| Context packs of agent memory | kept 24 hours, the newest 256 per principal, 16,384 per server | HTTP 404 on `memory_expand` of a dropped pack | fixed |
| A DL/I call waiting for a lock (server) | `oliviadb serve`: 30 s; the network server: no limit unless set | `oliviadb serve`: a refusal the client retries; the network server: the program ends with U3310, backed out | `oliviadb serve --lock-wait`; the `dli` section's `programs.lock_timeout_s` |
| DL/I server over TCP (`oliviadb serve`): request line, connections, first request | 4 MiB; 1024; 60 s | the connection is closed (an answer says why, except for the deadline) | `--max-connections`; [who can reach it](operations.md#dli-server-tcp) |

An HTTP/1 keep-alive connection waiting for its next request is also subject to the
request-head deadline (10 s by default), so it can close before the idle ceiling.

The aggregate write limits use the same handler for HTTP (including `POST /v1/txn`),
`TXN` and `WRITE` on the native protocol, MCP's `aggregate_txn`, and Redis facade writes.
HTTP returns the problem status directly; the native protocol sends it in an `ERROR` frame,
MCP returns a tool error, and Redis returns `ERR` for a limit violation.
Use a key with the `write` scope for writes as well as an access profile granting the
operation. The scope also covers writes to operational aggregates; it is not limited to
agent memory.

**Hot keys.** Writes that read and then change the same record (a posting with `check`, `add`
and an insert under one account) run optimistically: a transaction that finds the record
changed meanwhile runs again, and after 3 failed attempts it takes locks and runs the
remaining attempts (up to 10) pessimistically. Every transaction commits, as documented, but
the price of a hot key is latency, not errors. Measured on a 4-CPU server with 128 threads
posting to 10 accounts: about 4,300 postings a second, p50 5 ms, p95 155 ms, p99 480 ms, the
slowest 1.7 s, 2.1 attempts per commit; 10 hot accounts showed a worse tail than one (p99 177
ms), because transactions on different hot records wait on each other's locks. Plan for
the tail, not the median: spread a hot key (several counters summed on read, one account per
worker) or accept p99 in the hundreds of milliseconds above about 100 writers to one key.
Transactions that wait for the locks of a hot key are served in the order they came (a waiter
that conflicts with an earlier one waits for it), so the wait of one is bounded by the
holders ahead of it, not by how often later arrivals overtake it. The figures above were
measured before this order was kept.
`GET /v1/admin/stats` has `transactions`: `transactions`, `attempts`, `pessimistic_attempts`
and `failed` since the start; `attempts` over `transactions` is the retry factor to watch (about
1 when there is no contention, 2 or more on a hot key), and a `pessimistic_attempts` that grows
with it says the optimistic attempts lose.

Clients cap their outstanding native requests at the value advertised in READY. To shed
blocking work sooner, lower `blocking_wait_ms`; reducing the wait does not shorten a
transaction already running. A native change stream can resume from its last received
position after a busy poll.

The record count is the number of distinct (aggregate, root key) pairs written, including
cascades and reference rules. The write-byte count is the sum of buffered storage keys and
values, including internal writes such as index entries; a delete counts its key. Neither
count measures the incoming request. An explicit `max N records` above the server ceiling,
or a service or agent profile with cross scope when `cross_txn` is false, prevents startup.
Agents cannot directly write across records even with cross scope.

A primary-key listing of roots with children skips each intervening subtree with a seek.
Page latency can rise as data and table counts grow, even with the same page size. On a type
whose children are unbounded, consider a [listing index](schema-language.md#indexes). A
ready index lets the listing walk adjacent entries instead of seeking past subtrees; include
its displayed and filtered fields if you also want to avoid point reads. Run `oliviadb profile
check` to find list grants over types with children and no listing index.

The storage engine has a separate, fixed ceiling of 4,294,967,295 bytes (4 GiB minus one byte)
for the **encoded WAL payload** of a commit. It also applies to DL/I units of work and
embedded commits, which do not use the aggregate API's `txn_limits`. See the unit-of-work row
below for the exact encoding and error.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, make our client handle OliviaDB's limits: retry HTTP 429
    after its Retry-After and 503 busy with backoff, page lists with next/after instead of
    offset, and keep each transaction small. Then write a test that sends 1,500 requests a
    second from one address against a local server and shows the 429s are retried.
    ```

## Try a quota refusal

Give a test service a quota of one call per hour in its access profile. This is a
profile quota, not an HTTP listener rate limit: it also applies to the native and MCP
aggregate routes. Run this with the API key for service `app` on a fresh test server:

<!-- test: http-quota/shelf.olv -->
```text
schema quota_demo version 1

aggregate Shelf {
  key id: string(16)
  label: string(40)
}

profile limited for service "app" {
  get Shelf/{id}
  insert Shelf
  quota 1 calls/h
}
```

Creating the shelf uses the call. Reading it with the same principal returns a
retryable 429:

<!-- test: http-quota/01-quota.sh -->
```sh
curl -fsS "$OLIVIADB_URL/v1/aggregates/Shelf/demo" \
  -H "Authorization: Token $OLIVIADB_KEY" -H 'Content-Type: application/json' \
  -d '{"fields":{"label":"Workshop"}}'
status=$(curl -sS -o refusal.json -w '%{http_code}' "$OLIVIADB_URL/v1/aggregates/Shelf/demo" \
  -H "Authorization: Token $OLIVIADB_KEY")
test "$status" = 429
python3 -c 'import json; r = json.load(open("refusal.json")); assert r["status"] == 429 and r["retryable"] is True'
```

Change or remove the profile's `quota` to adjust the budget. A retry in the same
spent quota window can still be refused.

## Everything the code enforces

What OliviaDB enforces today, read from the code as of 2026-12-01 (operations utilities: `docs/operations.md`), and what has no limit yet.
"No limit" means the code does not check one; such a value is bounded only by memory and
disk, and each is listed as open: an explicit limit with an explicit error belongs there.
A value that would silently wrap is refused with an error naming it.

| what | limit today | where | open |
|---|---|---|---|
| Node types per aggregate tree (segment types per DL/I database) | 254, the root included (`Schema::new` refuses 255 or more; `oliviadb schema check` says which aggregate) | `open/crates/oliviadb-core/src/schema.rs`, `open/crates/oliviadb-schema/src/validate.rs` | codes are `0x0100·(i+1)`; the 255 free codes between neighbours are reserved for online additions, not used yet |
| Aggregates and node types per schema | no limit of their own: each aggregate has its own tree of up to 254 types | `open/crates/oliviadb-schema/src/validate.rs` | no explicit bound |
| Depth of a tree (levels) | no separate limit; at most the number of types (254); `level` is a `u8` | `schema.rs`, `open/crates/oliviadb-dli/src/dbd.rs` | the DBD importer does not check IMS's own level limit (to be taken from the DBDGEN manual, not from memory) |
| Key field length per level | 65 535 bytes (`key_len: u16`); a longer DBD sequence field is refused when the DBD is read, with an error naming the segment and the field | `schema.rs`, `open/crates/oliviadb-dli/src/dbd.rs` (`Dbd::parse`), `store.rs` | |
| Placement bucket length | 255 bytes (`u8`); HDAM uses 6 | `schema.rs`, `store.rs` (`HDAM_BUCKET`) | |
| Ordinal (twins without a unique key) | at most 1,024 bytes (a new twin past it is refused, 422 with `limit`); grows by one byte per about 250 appends or prepends, and one per about 8 inserts at one fixed place | `spec/path-keys.md`, `pathkey.rs` | |
| Path key (HPK) length | native aggregates (format 2): at most 4,096 bytes of encoded key parts per level and 8,192 bytes per path key, refused before anything is written with an error naming the bound (`spec/path-keys.md`, format 2, "Decisions"); a new twin whose ordinal would pass 1,024 bytes is refused with 422 and `limit` 1024, so the keys below it keep room; DL/I databases (format 1): no limit (lengths are varints in the log and tables) | `oliviadb-server/src/native/keys.rs` (`MAX_KEY_PARTS`, `MAX_PATH_KEY`), `spec/storage-format.md` | a bound for format-1 path keys |
| Segment / value size | no limit (DBD `BYTES=` is read as a machine word; values are varint-length) | `dbd.rs`, `spec/storage-format.md` | an explicit bound; values larger than a block are stored |
| Unit of work (commit) size | one commit is one write-ahead log record: its payload (8-byte version, varint operation count, and per operation a kind byte, a length-prefixed key and, for puts, a length-prefixed value; both lengths are varints) is at most 4 294 967 295 bytes (`wal::MAX_PAYLOAD`, the `u32` length field). A larger commit is refused before anything is written (`invalid: commit too large ...`); the engine is not poisoned and the commit has no effect. Manifest edit batches have the same bound | `open/crates/oliviadb-core/src/wal.rs`, `manifest.rs`, `db.rs` (`commit_at`) | the unit of work is buffered in memory until commit, so memory can run out well before that; this is a storage-format ceiling, not the aggregate write limit enforced by the server. Recovery need not tell an over-long record from a torn tail: none is ever written |
| Subtree `move` / `copy` | 10,000 nodes per operation (413 `txn-too-large` before anything is written); refused: another type, inside itself, data-subject aggregates, subtrees with `ref` values by path, a move of a node that is referred to by path or by a key part (references by index and key-part references of the moved nodes follow; `rewrite_refs` renames such a node and rewrites the references, within the transaction's record limit) | `open/crates/oliviadb-server/src/native/relocate.rs` (`MAX_RELOCATE`) | references are positions and would have to be resolved again; data-subject values are sealed with their keys |
| Aggregate write transaction | 4 MiB of buffered keys and values (64 MiB while it runs, 64 MiB of answered values) and 256 aggregate records by default, both configurable; profile scope imposes a separate record bound (above) | `open/crates/oliviadb-server/src/native/write.rs` (`Native::write`), `open/crates/oliviadb-core/src/otx.rs` (`OTx::write_bytes`) | |
| Load mode | commits every 4 096 inserts (load programs have no backout) | `open/crates/oliviadb-dli/src/program.rs` (`LOAD_COMMIT_EVERY`) | |
| Reload of an unload | commits every 10 000 records | `open/crates/oliviadb-dli/src/unload.rs` | |
| SENSEG PROCOPT | G, I, R, D, A per sensitive segment, overriding the PCB's PROCOPT (ISRT, REPL, DLET of a segment without I, R, D: AM; a path REPL leaves a segment without R that comes back unchanged and gets AM when it changed). Refused when the program is scheduled: K, N or T on a SENSEG, a SENSEG PROCOPT under PCB PROCOPT L or LS, letters other than G, I, R, D, A and P that differ from the PCB's, sensitive segments of one PCB that do not agree on G | `open/crates/oliviadb-dli/src/program.rs` (`segment_options`, `sopt`) | key sensitivity (K); a GN passing over a segment without G (the manuals do not say); a path REPL through a logical database of a segment without R (refused with an error); which options are "compatible" (the SENSEG statement's words) is not defined on the page. A DLET deletes dependents whatever their own PROCOPT (as the reference runs do) |
| SETS/SETU user data | 4 to 4 096 bytes, else AJ | `program.rs` (`SETS_MAX`) | |
| Databases per store | 65 534 (namespace is a `u16`; 0 is the catalog, 65 535 is never assigned so the counter cannot wrap); registering one more is refused with an error naming the database | `open/crates/oliviadb-dli/src/system.rs` (`namespace`) | namespaces of dropped databases are not reused |
| Versions | HLC: 48 bits of milliseconds since 1970 (until about the year 10 889), 16-bit counter that carries into the milliseconds | `open/crates/oliviadb-core/src/clock.rs` | |
| LSM levels per tree | 7 (default options) | `open/crates/oliviadb-core/src/db.rs` | |
| Trees (LSM) per node | no limit in the code; measured with 4 000 (`docs/memory-model.md`); open table files capped at 1 024 per node by default | `docs/memory-model.md` | the design's 1-4 thousand ranges per node is a target, not a tested bound |
| Lock wait | no timeout (waits are cooperative, deadlocks are detected) | `docs/engineering-notes.md`, "What is open" | a lock timeout (design: section on transactions) |
| Network API request body | 1 MiB (HTTP 413 above) | `open/crates/oliviadb-server/src/lib.rs` (`MAX_BODY`) | |
| Network API connections and deadlines | 1 024 connections, 256 from one client address (0: none); TLS handshake 10 s, request head 10 s, body 60 s (then 408 `request-timeout`), 60 s without a request in flight; over a connection limit the connection is closed at once. Server configuration `http_limits` (`max_connections`, `max_connections_per_address`, `handshake_timeout_ms`, `header_timeout_ms`, `body_timeout_ms`, `idle_timeout_ms`); the Redis facade takes the connection limits and the handshake deadline | `open/crates/oliviadb-server/src/limits.rs`, spec `server-limits.md` 8 | |
| Network API request rates and work at a time | 20 000 requests a second from one client address (bursts of 40 000) and 10 000 of one caller (bursts of 20 000), logged at start, then 429 `rate-limited` with `Retry-After` and `retry-after-ms`; 256 requests worked on at a time, a request waiting more than 5 s for a place gets 503 `busy`. `http_limits` keys `requests_per_second_per_address`, `burst_per_address`, `requests_per_second_per_caller`, `burst_per_caller` (0: no limit), `max_blocking`, `blocking_wait_ms` | `open/crates/oliviadb-server/src/limits.rs`, spec `server-limits.md` 8 | |
| Context packs and agent state pages | packs kept for `memory_expand`: 24 hours, the newest 256 per principal, 16 384 per server (an expand of a dropped pack is 404); `state_get_many` (`POST /v1/state/get_many`): 1 to 100 keys per call, else 422; state pages: `limit` 1 to 1000, `offset` at most 10 000 (deeper with the cursor `next` passed as `after`, no depth bound), search vectors at most 4096 components (422 beyond); agent views of the enterprise server: 16 per principal, 1 024 in all; a state document nests at most 100 levels of objects and arrays (a `state_update` path and the value put at it count together), else 422 | `open/crates/oliviadb-mcp/src/lib.rs` (`MAX_PACKS*`), `open/crates/oliviadb-memory/src/state.rs` (`MAX_PAGE`), spec `server-limits.md` 9 | a ranked search scores every candidate under its prefix for each page; a reversed list reads its namespace from the start to the cursor |
| Native protocol connections | 1 024 connections, 256 from one client address (0: none). One refusal slot per listener, including TLS, answers READY then retryable ERROR 503; other excess sockets close at once. Handshake 10 s, idle 300 s. Server configuration `native_limits` | `open/crates/oliviadb-server/src/wire.rs`, spec `native-protocol.md` 3 | |
| Findings listed by `oliviadb check` | 100 per code and database; the rest counted (`suppressed`) | `open/crates/oliviadb-dli/src/check.rs` (`MAX_PER_KIND`) | |
| Backup copy attempts | 100 per store (the owner replaced files being copied each time); then the backup fails naming the store | `open/crates/oliviadb-ops/src/backup.rs` (`COPY_ATTEMPTS`) | |
| Restore at an older version | not below a copy's GC watermark (error naming it); the rebuild holds the store's versions in memory | `backup.rs` (`restore`, `cut`) | a streaming rebuild; a log archive for recovery to any point |
| Text load | the database is held in memory while it loads (as the unload reload) | `open/crates/oliviadb-dli/src/export.rs` (`load_text`), `unload.rs` | a streaming load |
| End of a text extract | the format has no end mark or record count: an extract cut off between two records loads as a shorter database, also with `--replace` (only one with no segment at all is refused), so check the export's exit status | `open/crates/oliviadb-dli/src/export.rs` (`load_text`) | an end mark with the record count in the format |
| Lock wait of a DL/I server call | 30 s (`oliviadb serve --lock-wait`), then a retryable refusal | `open/crates/oliviadb-ops/src/server.rs` (`Config::lock_wait`) | the engine's own lock timeout (plan item 6) |
| Sync-point outcome records | one per client session ever seen (session id and a sequence number), never removed | `server.rs` (`uow_key`), `program.rs` (`tag_next_commit`) | removal after a retention period |
| Exit routines named in a DBD | index maintenance (XDFLD `EXTRTN=`): registered by name (Rust `System::register_index_exit`, C `oliviadb_register_index_exit`), else the database is not opened; segment edit/compression (SEGM `COMPRTN=`): only a routine declared compression-only (`declare_compression_only`), whose segments are stored as programs see them; Data Capture (`EXIT=name`): refused, `EXIT=*` (logging only) accepted; a database naming another is refused when first used, with an error naming the routine | `open/crates/oliviadb-dli/src/system.rs`, `index.rs` | edit routines that change what programs see (COMPRTN=); synchronous Data Capture exit routines (EXIT=name); what IMS does when an index exit returns a code other than 0 or 4 (the manual gives only those two: OliviaDB fails the call with AO and no effect) |
| IMS catalog import | catalog database records only (`oliviadb_dli::catalog_import`); one version per DBD record (a second DBD segment is refused); data set groups: every DSET becomes a DATASET statement at the top, segments are not assigned to groups | `open/crates/oliviadb-dli/src/catalog_import.rs` | the GUR call's XML documents (schemas not public); the encoding of XDFLD NULLVAL in the catalog (5 bytes, not given in the chapter: a set value is refused); Fast Path (AREA, LCH2IDX), Data Capture (CAPXDBD, CAPXSEGM), alternative field maps (MAP, CASE, CFLD, MAR, CMAR), properties, vendor segments, alternate PCBs, STARTAFT placement; a command that reads catalog records from an unload |
| Nesting of an SQL statement (SQL listener and `memory_query`) | 128 levels (a subquery counts four) and 1 000 operators other than `AND` and `OR` chained in one expression; more is refused with SQLSTATE 54001 | `open/crates/oliviadb-sql/src/sql.rs` (`MAX_NESTING`, `MAX_CHAINED`) | |
| Tables and joins of an SQL statement, columns of its result, its parameters | 128 items of `FROM` with the subqueries (54001), 32 767 columns (54011), 65 535 parameters (54000) | `open/crates/oliviadb-sql/src/sql.rs` (`MAX_FROM_ITEMS`), `exec.rs` (`MAX_COLUMNS`) | |
| `memory_query` statements | `memory_query.scan_rows` (default 100 000 records, 100 to 10 000 000) and `memory_query.timeout_ms` (default 10 000, 100 to 120 000); a value outside the bounds stops the server at start | `open/crates/oliviadb-server/src/config.rs`, `memquery.rs`, `oliviadb-sql/src/memsql.rs` | the statement ends with SQLSTATE 54000 (records) or 57014 (time); a statement of one thread reads that thread's index and still counts against the row limit. Raising it lets one tool call read more of a tenant's memory for longer: size it against `max_blocking` |
| Memory of SQL statements (SQL listener and `memory_query`) | `statement_memory_bytes` (default 512 MiB) for one statement, `sql_memory_bytes` (default 1 GiB) for all together (a statement that holds less than 4 MiB is never refused because of the others), set in the `sql` section; without it the defaults hold | `open/crates/oliviadb-sql/src/meter.rs` | the statement ends with SQLSTATE 53200, which names the setting. The values expressions build count too, and one such value is at most a quarter of `statement_memory_bytes` and under 1 GiB. The limit counts what statements hold, not the process: at the peak the process can use about twice `sql_memory_bytes` (measured 1.79 GiB under the default 1 GiB, nearly all anonymous memory, Debian 13 image), so plan a container's memory limit as that plus the block cache and the rest of the server |
| Agent memory's recall index in memory | `recall_index_mb` (default 256 MiB) of caches; entity tables (one entry per entity and alias) and per-tenant statistics outside it | `open/crates/oliviadb-memory/src/diskix.rs`, spec `memory-index.md` | a tenant whose vectors exceed 60 % of the budget is searched by scanning its sealed vector entries (exact, slow); an approximate on-disk vector index is open |
| Call statistics | one row per (program, PCB, function) in memory until `--reset`; latency percentiles at most 25 % above the true value | `open/crates/oliviadb-dli/src/stats.rs` | |
| Native protocol on an HA node (`oliviadb-ha-node --serve`) | not served: the node opens the HTTP API (and `--sql`); `native_listen` in its configuration opens nothing | `oliviadb-ha` (enterprise repository) | a native listener on both nodes, the standby answering 503 retryable naming the primary, so that `NativePool` moves on; until then clients of a pair use HTTP (`docs/ha.md`) |

## At a trillion segments and 100 TB

An audit of the code for what would stop a store of about one trillion segments and 100 TB,
made by reading it (2026-12-17); nothing was run at this size. Figures marked "estimate" are computed from the encodings in `spec/storage-format.md` and the default options.

| what | width or bound | at that scale | consequence |
|---|---|---|---|
| Table (file) id, size, entry count, block count, offsets in a table | `u64` (varints and footer fields) | 100 TB in 8 MiB tables is about 12.6 million tables per tree; ids are never reused and 2^64 is out of reach | none |
| Offsets inside one block and one index partition | `u32` | a block ends when it would pass its block size, so a restart offset never exceeds the block size (16 KiB by default, 4 KiB for point reads); one value may be larger than a block and then sits alone in its block | none |
| One commit (write-ahead log record) | `u32` length: 4 GiB - 1 of payload | a unit of work that large is refused with an error naming the size (see above) | design bound; nothing wraps |
| One manifest record (the snapshot written at rotation) | `u32` length, 4 GiB - 1; larger is refused with an error ("manifest edit batch too large") and the store is frozen, not corrupted | one entry per table, about 130 bytes with 20-byte keys (estimate): 12.6 million tables are about 1.6 GB, the record's ceiling is about 33 million tables, about 270 TB in 8 MiB tables | the ceiling is per tree, see follow-up 1 |
| Manifest rotation | the manifest is rewritten whole when it passes `manifest_rotate_bytes` (4 MiB) | a snapshot longer than that (about 30,000 tables, 250 GB in one tree) was rewritten by **every** flush and compaction edit, so the cost of an edit grew with the size of the store. Fixed: the next rotation waits until the log after the snapshot is as long as the snapshot, or `manifest_replay_bytes` (64 MiB) if that is less, so the replay at open does not grow with the store. The snapshot's size is read back at open: before, each open cost one extra rotation (10 reopen-and-flush rounds: 10 rotations, now 0). Stage 2 (segmented checkpoints, the `u32` record limit) is open (test `manifest_rotation.rs`) | fixed |
| Versions | 48 bits of milliseconds and a 16-bit counter in a `u64` | 65,536 commits a millisecond on one node before the counter carries into the milliseconds; the milliseconds last until the year 10,889 | none |
| LSM levels | 7 by default; level 1 holds 64 MiB and each level 10 times the one before: 64 MiB, 640 MiB, 6.25 GiB, 62.5 GiB, 625 GiB, and 6.1 TiB at level 6, which is the last and has no bound of its own | a tree larger than about 7 TiB keeps the rest in level 6 as one sorted run of 8 MiB tables | follow-up 1 |
| Memory to open a tree | the manifest is replayed and every table's smallest and largest key is held in memory | about 130 bytes a table (estimate): 1.6 GB for one 100 TB tree, 0.4 MB for a tree of 25 GB | follow-up 1 |
| Recovery of a crash | the write-ahead logs not yet contained in tables (the manifest's log number), which a flush keeps to a memtable (8 MiB by default) times `max_immutable_memtables` | bounded by the memtable options, not by the size of the store | none |
| Databases per DL/I store | `u16`: 65,534 | one database holds the segments; the count of segments is not stored in a counter that could wrap | refused with an error naming it when exhausted |
| Segment count of an unload | `u64` count; each segment's data length is `u32` in the unload and reload format | a segment is at most 4 GiB there, well over a DBD `BYTES=` that fits a record | none |
| Key length of one level | `u16`: 65,535, a longer DBD sequence field is refused when the DBD is read | | none |
| Concatenated key of a logical parent and of a change record | length prefix of `u16` (`lcx_key` in `store.rs`, the change capture record in `capture.rs`) | a key of several levels is not bounded by the per-level bound; a concatenation over 65,535 bytes is **refused** with an error that names the length and the limit (it was written with a wrapped length). Tests `lcx_key_limit_tests`, `journal_limit_tests` | fixed; a DBD whose longest path could exceed the bound is not refused when it is read (the refusal is at the first write of such a key) |
| HDAM randomizer address (relative block number, anchor point) | the block number is `u32`; the anchor point is stored in 16 bits and a randomizer result above 65,535 is stored as 65,535 | a DBD with more than 65,535 anchor points per block would place all its higher anchors on one: placement degrades, the data is not lost | open: refuse such an RMNAME when the DBD is read |
| Partition number in a root key (HDAM and partitioned databases) | `u16` in the key bucket | more than 65,536 partitions of one database are not representable | open: refuse at the DBD |
| Replicated log entry (`oliviadb-raftlog`) | payload `u32`, 4 GiB - 1; larger is refused (`MAX_PAYLOAD`) before it is written | a batch above 4 GiB is a refused write, not a truncated record | none |

### Size of the shipped libraries

Measured on the 0.6.0 Linux x86_64 archive (the first release without debug info): `oliviadb-server`
27.4 MB, `oliviadb` 11.9 MB, `liboliviadb_dli_jni.so` 5.8 MB, `liboliviadb_embedded_jni.so` 7.7 MB. About
1.1 to 1.4 MB of each shared library and 4.0 MB of the server were the symbol table (`.symtab`,
`.strtab`). The release workflow now runs `strip --strip-unneeded` on the Linux shared libraries
(the exported C interface lives in `.dynsym`, the step fails if the count of exported symbols changes):
`liboliviadb_dli_jni.so` 4.7 MB (-19%), `liboliviadb_embedded_jni.so` 6.3 MB, `liboliviadb_embedded_ffi.so`
6.1 MB, `liboliviadb_dli.so` 4.1 MB; compressed in the DL/I jar the difference is small (the names compress
well). The programs keep their symbol names (stripping them would give 23.4 MB and 10.4 MB, but a
panic backtrace would name no function); separate symbol files as release assets are not made: the
programs carry no DWARF, so a symbol file would only repeat the names. From 0.7.0 the DL/I library is optional in the Spring Boot starter and in
`spring-data-oliviadb`: an application that uses typed aggregates alone does not receive it, and one that
uses the DL/I template or repositories adds `oliviadb-dli-mapping` ([upgrading to 0.7.0](upgrade-0.7.md)).

The release builds without debug info (`debug = 0`, `strip = "debuginfo"` in the workspace
`Cargo.toml`; the release workflow fails an ELF file that carries it or is over 60 MB). Measured on a
macOS arm64 host with the release profile (thin LTO), `liboliviadb_dli_jni.dylib` is **4.4 MB** built
alone and **5.2 MB** built with the other release packages in one `cargo build` (feature unification
adds about 0.7 MB). The macOS libraries of a release are built on Linux with `cargo zigbuild`
(`tools/macos/cross-build.sh`). They were 17 to 19 MB in 0.5.5 (issue 274); since 0.5.5 the exports are only
the C interface (133 symbols in the JNI library, 93 in `liboliviadb_dli.dylib`, against 11,635 and 1,786), and
in 0.6.1 the JNI library is 7.6 MB (aarch64) and 8.9 MB (x86_64), still above the 4.4 MB of the same library
built on a macOS host: the rest of the extra size is not from the Rust profile or from the packages built
together, so it comes from that cross link. **Open:** link the macOS JNI library on a macOS host or find what the zig link keeps
(`-Wl,-dead_strip` is passed); until then the size check of the release workflow (60 MB) does not catch it.

### Open: designs the audit asks for

1. **A tree of 100 TB in one LSM.** One tree at the default 8 MiB table size has about 12.6
   million tables in its last level; opening it reads a manifest of about 1.6 GB and holds the
   keys of every table in memory, and a compaction into the last level picks among all of them.
   The agent-memory and aggregate stores split data over many trees (`docs/memory-model.md`,
   1,000 to 4,000 ranges per node); a DL/I database is one tree. Proposal: a table target size that grows with the level (64 MiB and over at
   the last level), a manifest that is not one record (a snapshot per level, or a tree of
   manifests), and a partitioned DL/I database (HALDB-style) as the way past a few terabytes.
2. **Restore, text load, reload.** Restore at an older version rebuilds holding the store's
   versions in memory, and the text load holds the whole database (rows above). Both are
   proportional to the whole store; neither can run at 100 TB. Proposal: streaming rebuild and load.
3. **Concatenated keys over 65,535 bytes.** Refused at the write (done, see the table). Left:
   refuse, when the DBD is read (the schema's total key length of a path: the sum of the key
   lengths of the levels), a database whose longest path could exceed 65,535 bytes; or widen the two
   prefixes with a format version. Real IMS keys are far shorter (255 bytes), so this is a
   guard, not a limit anyone is expected to meet.
4. **Sync-point outcome records** are kept per client session ever seen and never removed (table
   above): at a billion sessions they are the largest part of the catalog. Proposal: a retention period.
5. **Backup and PITR time.** A full backup copies every table file: time is proportional to the size, as it must be; an
   incremental backup is not implemented for the tree files (a copy of the files that changed since
   the last one is possible because tables are immutable). The audit did not time either; the step that
   should not be proportional to the total size, the rebuild at restore (2), is.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, estimate whether our database of 400 billion segments
    fits one tree with the default options (tables, manifest size, memory to open) and say
    whether we should split it into several databases first.
    ```

## What other systems publish

A DBA compares this page with the limit tables of other databases. For the hierarchical
key-value store YottaDB, for example, the public documentation lists a key of at most
1 019 bytes with at most 31 subscripts and a value of at most 1 MiB (YottaDB
Programmer's Guide and Administration and Operations Guide, docs.yottadb.com). OliviaDB will
publish the same set: key, depth, value, unit of work, database size and trees per node,
each with the error a caller gets when it is exceeded.
