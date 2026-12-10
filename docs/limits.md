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
| Connections to the network API (the listener) | 1,024 in all, 256 from one client address | the connection is closed at once | `http_limits`: `max_connections`, `max_connections_per_address` (0: no limit) |
| Connections over the native protocol | 1,024 in all, 256 from one client address | TLS socket closed before handshake; plaintext `ERROR 503` if the refusal slot is free | `native_limits` |
| Time to connect and send a request | TLS handshake 10 s, request head 10 s, body 60 s; a connection idle 60 s is closed (native protocol: handshake 10 s, idle 300 s) | HTTP 408 `request-timeout`, or the connection closed | `http_limits`: `handshake_timeout_ms`, `header_timeout_ms`, `body_timeout_ms`, `idle_timeout_ms`; `native_limits` |
| Request rate | 1,000 requests a second from one client address (bursts of 2,000), 500 a second from one caller (bursts of 1,000) | HTTP 429 `rate-limited` with `Retry-After`: wait that long and send again | `http_limits`: `requests_per_second_per_address`, `burst_per_address`, `requests_per_second_per_caller`, `burst_per_caller` (0: no limit) |
| Requests worked on at a time | 256; a request waits at most 5 s for a place | HTTP 503 `busy`: send again later | `http_limits`: `max_blocking`, `blocking_wait_ms` |
| HTTP request body | 1 MiB, including for `POST /v1/txn` and `POST /mcp` | HTTP 413 `body-too-large` | fixed |
| Incoming native-protocol frame | 1 MiB, including the frame header | native `ERROR 413` (`P08`); connection closed | `native_limits.max_frame` |
| A page of a list | `limit` 1 to 1,000 entries; `offset` at most 10,000 | HTTP 422 | past 10,000 entries, page on with the cursor: pass the page's `next` as `after` (no depth limit) |
| A write transaction on aggregates | 4 MiB of buffered writes and a server ceiling of 256 aggregate records, even for a single-write route | 413 `txn-too-large`; nothing is written | `txn_limits.max_bytes`, `txn_limits.max_records` |
| A profile's transaction scope | one aggregate record unless the profile says `txn scope cross`; cross scope allows 16 records unless the profile specifies `max N records` | 403 outside the allowed scope; 413 `txn-too-large` over the cross-scope record count | the profile, `txn_limits.default_records` and `cross_txn` |
| Context packs of agent memory | kept 24 hours, the newest 256 per principal, 16,384 per server | HTTP 404 on `memory_expand` of a dropped pack | fixed |
| A DL/I call waiting for a lock (server) | `oliviadb serve`: 30 s; the network server: no limit unless set | `oliviadb serve`: a refusal the client retries; the network server: the program ends with U3310, backed out | `oliviadb serve --lock-wait`; the `dli` section's `programs.lock_timeout_s` |

The aggregate write limits use the same handler for HTTP (including `POST /v1/txn`),
`TXN` and `WRITE` on the native protocol, MCP's `aggregate_txn`, and Redis facade writes.
HTTP returns the problem status directly; the native protocol sends it in an `ERROR` frame,
MCP returns a tool error, and Redis returns `ERR` for a limit violation.
The record count is the number of distinct (aggregate, root key) pairs written, including
cascades and reference rules. The write-byte count is the sum of buffered storage keys and
values, including internal writes such as index entries; a delete counts its key. Neither
count measures the incoming request. An explicit `max N records` above the server ceiling,
or a service or agent profile with cross scope when `cross_txn` is false, prevents startup.
Agents cannot directly write across records even with cross scope.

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
  1 label: string(40)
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
| Node types per schema (segment types per database) | 254 (`Schema::new` refuses 255 or more) | `open/crates/oliviadb-core/src/schema.rs` | codes are `0x0100·(i+1)`; the 255 free codes between neighbours are reserved for online additions, not used yet |
| Depth of a tree (levels) | no separate limit; at most the number of types (254); `level` is a `u8` | `schema.rs`, `open/crates/oliviadb-dli/src/dbd.rs` | the DBD importer does not check IMS's own level limit (to be taken from the DBDGEN manual, not from memory) |
| Key field length per level | 65 535 bytes (`key_len: u16`); a longer DBD sequence field is refused when the DBD is read, with an error naming the segment and the field | `schema.rs`, `open/crates/oliviadb-dli/src/dbd.rs` (`Dbd::parse`), `store.rs` | |
| Placement bucket length | 255 bytes (`u8`); HDAM uses 6 | `schema.rs`, `store.rs` (`HDAM_BUCKET`) | |
| Ordinal (twins without a unique key) | no limit; grows by one byte per 254 appends at one end | `spec/path-keys.md`, `pathkey.rs` | |
| Path key (HPK) length | native aggregates (format 2): at most 4,096 bytes of encoded key parts per level and 8,192 bytes per path key, refused before anything is written with an error naming the bound (`spec/path-keys.md`, format 2, "Decisions"); DL/I databases (format 1): no limit (lengths are varints in the log and tables) | `oliviadb-server/src/native/keys.rs` (`MAX_KEY_PARTS`, `MAX_PATH_KEY`), `spec/storage-format.md` | a bound for format-1 path keys |
| Segment / value size | no limit (DBD `BYTES=` is read as a machine word; values are varint-length) | `dbd.rs`, `spec/storage-format.md` | an explicit bound; values larger than a block are stored but not measured |
| Unit of work (commit) size | one commit is one write-ahead log record: its payload (8-byte version, varint operation count, and per operation a kind byte, a length-prefixed key and, for puts, a length-prefixed value; both lengths are varints) is at most 4 294 967 295 bytes (`wal::MAX_PAYLOAD`, the `u32` length field). A larger commit is refused before anything is written (`invalid: commit too large ...`); the engine is not poisoned and the commit has no effect. Manifest edit batches have the same bound | `open/crates/oliviadb-core/src/wal.rs`, `manifest.rs`, `db.rs` (`commit_at`) | the unit of work is buffered in memory until commit, so memory can run out well before that; this is a storage-format ceiling, not the aggregate write limit enforced by the server. Recovery need not tell an over-long record from a torn tail: none is ever written |
| Aggregate write transaction | 4 MiB of buffered keys and values and 256 aggregate records by default, both configurable; profile scope imposes a separate record bound (above) | `open/crates/oliviadb-server/src/native/write.rs` (`Native::write`), `open/crates/oliviadb-core/src/otx.rs` (`OTx::write_bytes`) | |
| Load mode | commits every 4 096 inserts (load programs have no backout) | `open/crates/oliviadb-dli/src/program.rs` (`LOAD_COMMIT_EVERY`) | |
| Reload of an unload | commits every 10 000 records | `open/crates/oliviadb-dli/src/unload.rs` | |
| SENSEG PROCOPT | G, I, R, D, A per sensitive segment, overriding the PCB's PROCOPT (ISRT, REPL, DLET of a segment without I, R, D: AM; a path REPL leaves a segment without R that comes back unchanged and gets AM when it changed). Refused when the program is scheduled: K, N or T on a SENSEG, a SENSEG PROCOPT under PCB PROCOPT L or LS, letters other than G, I, R, D, A and P that differ from the PCB's, sensitive segments of one PCB that do not agree on G | `open/crates/oliviadb-dli/src/program.rs` (`segment_options`, `sopt`) | key sensitivity (K); a GN passing over a segment without G (the manuals do not say); a path REPL through a logical database of a segment without R (refused with an error); which options are "compatible" (the SENSEG statement's words) is not defined on the page. A DLET deletes dependents whatever their own PROCOPT (as the reference runs do) |
| SETS/SETU user data | 4 to 4 096 bytes, else AJ | `program.rs` (`SETS_MAX`) | |
| Databases per store | 65 534 (namespace is a `u16`; 0 is the catalog, 65 535 is never assigned so the counter cannot wrap); registering one more is refused with an error naming the database | `open/crates/oliviadb-dli/src/system.rs` (`namespace`) | namespaces of dropped databases are not reused |
| Versions | HLC: 48 bits of milliseconds since 1970 (until about the year 10 889), 16-bit counter that carries into the milliseconds | `open/crates/oliviadb-core/src/clock.rs` | |
| LSM levels per tree | 7 (default options) | `open/crates/oliviadb-core/src/db.rs` | |
| Trees (LSM) per node | no limit in the code; measured with 4 000 (`docs/memory-model.md`); open table files capped at 1 024 per node by default | `docs/memory-model.md` | the design's 1-4 thousand ranges per node is a target, not a tested bound |
| Lock wait | no timeout (waits are cooperative, deadlocks are detected) | `docs/status.md`, "What is open" | a lock timeout (design: section on transactions) |
| Network API request body | 1 MiB (HTTP 413 above) | `open/crates/oliviadb-server/src/lib.rs` (`MAX_BODY`) | |
| Network API connections and deadlines | 1 024 connections, 256 from one client address (0: none); TLS handshake 10 s, request head 10 s, body 60 s (then 408 `request-timeout`), 60 s without a request in flight; over a connection limit the connection is closed at once. Server configuration `http_limits` (`max_connections`, `max_connections_per_address`, `handshake_timeout_ms`, `header_timeout_ms`, `body_timeout_ms`, `idle_timeout_ms`); the Redis facade takes the connection limits and the handshake deadline | `open/crates/oliviadb-server/src/limits.rs`, spec `server-limits.md` 8 | |
| Network API request rates and work at a time | 1 000 requests a second from one client address (bursts of 2 000) and 500 of one caller (bursts of 1 000), then 429 `rate-limited` with `Retry-After`; 256 requests worked on at a time, a request waiting more than 5 s for a place gets 503 `busy`. `http_limits` keys `requests_per_second_per_address`, `burst_per_address`, `requests_per_second_per_caller`, `burst_per_caller` (0: no limit), `max_blocking`, `blocking_wait_ms` | `open/crates/oliviadb-server/src/limits.rs`, spec `server-limits.md` 8 | |
| Context packs and agent state pages | packs kept for `memory_expand`: 24 hours, the newest 256 per principal, 16 384 per server (an expand of a dropped pack is 404); state pages: `limit` 1 to 1000, `offset` at most 10 000 (deeper with the cursor `next` passed as `after`, no depth bound), search vectors at most 4096 components (422 beyond); agent views of the enterprise server: 16 per principal, 1 024 in all | `open/crates/oliviadb-mcp/src/lib.rs` (`MAX_PACKS*`), `open/crates/oliviadb-memory/src/state.rs` (`MAX_PAGE`), spec `server-limits.md` 9 | a ranked search scores every candidate under its prefix for each page; a reversed list reads its namespace from the start to the cursor |
| Native protocol connections | 1 024 connections, 256 from one client address (0: none). TLS sockets over limit close before handshake; plaintext uses one slot per listener to answer READY then ERROR 503, closing other excess sockets immediately. Handshake 10 s, idle 300 s. Server configuration `native_limits` | `open/crates/oliviadb-server/src/wire.rs`, spec `native-protocol.md` 3 | |
| Findings listed by `oliviadb check` | 100 per code and database; the rest counted (`suppressed`) | `open/crates/oliviadb-dli/src/check.rs` (`MAX_PER_KIND`) | |
| Backup copy attempts | 100 per store (the owner replaced files being copied each time); then the backup fails naming the store | `open/crates/oliviadb-ops/src/backup.rs` (`COPY_ATTEMPTS`) | |
| Restore at an older version | not below a copy's GC watermark (error naming it); the rebuild holds the store's versions in memory | `backup.rs` (`restore`, `cut`) | a streaming rebuild; a log archive for recovery to any point |
| Text load | the database is held in memory while it loads (as the unload reload) | `open/crates/oliviadb-dli/src/export.rs` (`load_text`), `unload.rs` | a streaming load |
| Lock wait of a DL/I server call | 30 s (`oliviadb serve --lock-wait`), then a retryable refusal | `open/crates/oliviadb-ops/src/server.rs` (`Config::lock_wait`) | the engine's own lock timeout (plan item 6) |
| Sync-point outcome records | one per client session ever seen (session id and a sequence number), never removed | `server.rs` (`uow_key`), `program.rs` (`tag_next_commit`) | removal after a retention period |
| Exit routines named in a DBD | index maintenance (XDFLD `EXTRTN=`): registered by name (Rust `System::register_index_exit`, C `oliviadb_register_index_exit`), else the database is not opened; segment edit/compression (SEGM `COMPRTN=`): only a routine declared compression-only (`declare_compression_only`), whose segments are stored as programs see them; Data Capture (`EXIT=name`): refused, `EXIT=*` (logging only) accepted; a database naming another is refused when first used, with an error naming the routine | `open/crates/oliviadb-dli/src/system.rs`, `index.rs` | edit routines that change what programs see (COMPRTN=); synchronous Data Capture exit routines (EXIT=name); what IMS does when an index exit returns a code other than 0 or 4 (the manual gives only those two: OliviaDB fails the call with AO and no effect) |
| IMS catalog import | catalog database records only (`oliviadb_dli::catalog_import`); one version per DBD record (a second DBD segment is refused); data set groups: every DSET becomes a DATASET statement at the top, segments are not assigned to groups | `open/crates/oliviadb-dli/src/catalog_import.rs` | the GUR call's XML documents (schemas not public); the encoding of XDFLD NULLVAL in the catalog (5 bytes, not given in the chapter: a set value is refused); Fast Path (AREA, LCH2IDX), Data Capture (CAPXDBD, CAPXSEGM), alternative field maps (MAP, CASE, CFLD, MAR, CMAR), properties, vendor segments, alternate PCBs, STARTAFT placement; a command that reads catalog records from an unload |
| Agent memory's recall index in memory | `recall_index_mb` (default 256 MiB) of caches; entity tables (one entry per entity and alias) and per-tenant statistics outside it | `open/crates/oliviadb-memory/src/diskix.rs`, spec `memory-index.md` | a tenant whose vectors exceed 60 % of the budget is searched by scanning its sealed vector entries (exact, slow); an approximate on-disk vector index is open |
| Call statistics | one row per (program, PCB, function) in memory until `--reset`; latency percentiles at most 25 % above the true value | `open/crates/oliviadb-dli/src/stats.rs` | |

## What other systems publish

A DBA compares this page with the limit tables of other databases. For the hierarchical
key-value store YottaDB, for example, the public documentation lists a key of at most
1 019 bytes with at most 31 subscripts and a value of at most 1 MiB (YottaDB
Programmer's Guide and Administration and Operations Guide, docs.yottadb.com). OliviaDB will
publish the same set: key, depth, value, unit of work, database size and trees per node,
each with the error a caller gets when it is exceeded.
