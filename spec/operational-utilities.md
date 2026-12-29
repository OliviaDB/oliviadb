<!-- SPDX-License-Identifier: Apache-2.0 -->
# Database-wide operational utilities

## Point-in-time recovery

A recovery baseline (a checked copy of an inventory of trees) and a sealed
write-ahead log archive restore a database-wide version. The inventory may
combine native aggregates, agent memory and state (`--server-dir`, the durable,
session and state trees), and a DL/I system with all of its mapped databases
(`--store`, `--map`). Recovery acts on raw storage; layouts, transaction markers,
index entries and tombstones are not interpreted as application records.

```text
oliviadb pitr begin   [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --out BASE
oliviadb pitr archive [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE --out LOG
oliviadb pitr restore --backup BASE --log LOG (--at VERSION | --timestamp-ms MS) --out NEW [--keys-from DIR]
oliviadb pitr verify  [--server-dir REFERENCE] [--store DIR [--map DBD=DIR]...] --restored NEW
oliviadb pitr end     [--server-dir DIR] [--store DIR [--map DBD=DIR]...] --backup BASE
```

* `begin`, `archive` and `end` require ownership of every listed tree, so stop the
  database first and supply its complete inventory. Open all mapped stores normally
  before retrying if an in-flight DL/I unit needs recovery. `begin` produces a new
  `BASE` directory and enables retention of engine WAL generations until `end`.
  Running the database between these commands requires a retention-aware engine.
* `archive` writes an independent archive of the retained WALs, sealed through an
  inclusive upper version. Each archive is cumulative from its baseline. A gap,
  mismatch of baseline or tree identity, or damaged sealed log is an error. An
  archive does not advance as the database writes. `end` disables retention for
  that baseline; it does not change any already sealed archive.
* `restore` requires a version in the closed interval `[baseline, archive]`. A
  version is the unsigned decimal HLC from [Storage format](storage-format.md).
  `--timestamp-ms` uses the last logical tick of a Unix epoch millisecond, UTC, not
  the tick with counter zero. It gives the same interval check as `--at`. With a
  backward clock, this is a cut on recorded HLC time, not necessarily event time.
* Restore writes only to a new directory. Server trees go under `NEW/memory`;
  the DL/I system tree goes to `NEW/dli/0` and distinct mapped stores to `NEW/dli/1`,
  `NEW/dli/2`, and so on, assigned by mapped database name in ascending order. Names
  sharing a store share an ordinal. `RECOVERY.json` records the resulting inventory
  and version. Wait for successful completion; an incomplete directory is not a
  recovered database. The regular configuration and schema files are separate.
* DL/I applies the recovered cut's commit decisions before opening for traffic.
  Prepares are HLC-ordered before the decision, and cleanup is ordered after it.
  Cuts before the decision roll back prepares; cuts from the decision preserve
  all changed trees. Log replay never uses a segment interchange format.
* A server restore needs `--keys-from DIR`: offline, current key material in the
  server directory layout (`memory/keys`, `master.key`). Preserve erasure tombstones
  and never use a key backup made before an erasure. Keys aren't part of the PITR
  baseline or WAL archive. This is data recovery, not recovery of erased keys.
* `verify` compares visible keys and values in every tree against an independent
  stopped reference copy taken at the requested version; it counts matches but
  never prints the keys or values. Mismatches and other failures exit 3.

There is no native, MCP or HTTP route for these offline filesystem operations.
The commands use local OS permissions and exclusive store locks. Baselines and
archives contain database data and are for the database operator, not application
readers. This does not restore application configuration, credentials or separate
replication control state.

## Online reorganization

```text
oliviadb reorg --native-socket FILE [--status [--id ID]]
```

With a native Unix socket of `oliviadb-server`, supply an API key on standard input.
All transports require the server operator's `admin` scope. The job visits
the durable, session and state trees (including native aggregate, schema and
index records in state), then configured DL/I stores. Multiple database names
sharing a physical store are processed once. A separately managed backend is
not rewritten by this server.

* Native: `ADMIN_REORG` (0x11), empty path. Set `method=POST` to queue a job.
  Omit `method` or set `method=GET` to read status, optionally with `id`.
* MCP: `admin_reorg_start({})` and `admin_reorg_status({id?})`, if server tools
  are enabled for the caller.
* HTTP: `POST /v1/admin/reorg` with no body or `{}` (202); `GET
  /v1/admin/reorg[?id=ID]` (200).

One job runs per server; starting another while it runs returns 409. Only the
latest job's report is held in memory; GET before a start, for a different id,
or after a restart returns 404. The report has a decimal string `id`, a
`state` (`running`, `complete` or `failed`), and a `trees` array. Each
completed tree has a name and `before_bytes` and `after_bytes` (or an error).
The top-level byte fields sum the successful rows; a finished report also has
`elapsed_ms`. CLI output is one JSON report on success; a failed report exits 3.

The operation rewrites the installed sorted table files using the tree's
existing history watermarks. It does not advance history watermarks or rewrite
WALs, active memtables, encryption keys or auxiliary index files. Concurrent
writes use the ordinary WAL/flush path. A single durable manifest update per
tree publishes its replacement without discarding tables flushed after the
input set was chosen. Jobs are not atomic across trees. Reported bytes are
logical sizes of installed tables at the start and publication of each tree;
later flushes may make the result larger. Hold capacity for output alongside
inputs. Ordinary flush backpressure can still delay writers.

## Bulk export and load

```text
oliviadb bulk export  --native-socket FILE --kind aggregate|dli --path LISTING|DBD --format ndjson|csv|parquet|ims-unload --out DIR [--dbd FILE] [--runtime ebcdic|ascii-be|ascii-le] [--as-of VERSION] [--part-records N]
oliviadb bulk load    --native-socket FILE [--kind aggregate|dli] --job NAME --format ndjson|csv|parquet|ims-unload --in FILE|EXPORTDIR [--dbd FILE] [--runtime ebcdic|ascii-be|ascii-le] [--high-values refuse|keep|keep:SEGMENT.FIELD,...] [--key-order ebcdic]
oliviadb bulk convert --dbd FILE --from ims-unload|ndjson --to ndjson|ims-unload --in FILE --out FILE [--runtime ebcdic|ascii-be|ascii-le] [--high-values refuse|keep|keep:SEGMENT.FIELD,...]
```

`export` and `load` read one API key from standard input. The server enforces everything;
the command only moves and converts files. A bulk record is the pair `path` (the schema
path of one node, key parts percent-encoded as everywhere else) and `fields` (an object, in
the representation the data plane shows: decimals and 64-bit integers as strings). The files
are:

* NDJSON: one `{"path":..., "fields":{...}}` per line, at most 1 MiB per line.
* CSV: header `path,fields`; `fields` is the JSON text of the object.
* Parquet: two required UTF-8 columns `path` and `fields` (JSON text), in that order,
  ZSTD compressed. Other columns are refused.
* `ims-unload`: OliviaDB's portable DL/I segment unload format ([Unload format](unload-format.md):
  `HDBUNL01` written; `HDBUNL01` and `HDBUNL02` read, with `HDBUNL02` layout digests verified),
  converted to and from `kind=dli` bulk records using the segment `FIELD` layouts of `--dbd`
  under `--runtime` (`ebcdic` by default, `ascii-be` or `ascii-le`). Field values that do
  not fit their declared `FIELD` type and byte width (including masked non-numeric values)
  are refused rather than truncated or zeroed. Validated only for `--kind dli`; `--path`
  must name a whole database (`DBD`) or its root segment listing (`DBD/ROOT`).

**What is text in a DL/I record** follows the `FIELD` statement, never the value. A `TYPE=C`
field (and the key in `path`, when the sequence field is one) is a string of its characters
when every byte is a character of its code page and no field of another type lies in it.
X'00' is such a character (U+0000, LOW-VALUES). Otherwise it is its bytes in hexadecimal under
the mark of the runtime they come from: `x037:` (`ebcdic`), `x819:` (`ascii-be`), `x819le:`
(`ascii-le`). Writing a marked value for its own runtime gives the same bytes. Writing it for
another one converts it position by position: a position of a `TYPE=P`, `X`, `H` or `F` field
inside it keeps its byte (`H` and `F` in the target's byte order), every other byte is recoded,
and a control character other than X'00' is refused. A field that is X'FF' throughout
(HIGH-VALUES; on the ASCII side that byte is also the letter U+00FF) is refused unless
`--high-values keep`, or `keep:SEGMENT.FIELD,...`, says that its bytes stay; with it, a field
that is the letter U+00FF throughout is refused, so that both directions are exact. X'FF' in a
part of a field is converted only when a `FIELD` statement declares that part. A packed value
that a number would not give back byte for byte (another sign code) is `x:` and its bytes, which
is stored as it is. A conversion reads the whole input and reports, per `SEGMENT.FIELD` and
reason, how many records cannot be converted and the positions of the first ones; `bulk convert`
then leaves no output, and `bulk load` sends nothing. The status of a load (`GET
/v1/admin/bulk/load`) of `kind=dli` names the server's `runtime`.

**EBCDIC key order** ([Storage format](storage-format.md#ebcdic-key-order-of-a-dli-database)).
The status of a load of `kind=dli` also has `ebcdic_key_order`, the databases of the caller's
view that keep it. A `POST` of `kind=dli` may carry `"key_order": "ebcdic"`, which sets it for
each database of the batch while that database holds no segment (400 otherwise, or when the
server's runtime is `ebcdic`; the reply then has `key_order`: per database `keys`,
`by_default`, the keys taken as characters only because their `FIELD` has no `TYPE=`, and
`overlapped`, the keys with a field of another type in them), and `key_ranges`, the text of the
catalog record as the client's `--dbd` gives it: a database that keeps the order refuses (400)
other character positions in a key, naming segment, field and both ranges. `bulk load` of an
EBCDIC `ims-unload` into such a database refuses, before it sends anything, a key with
X'DF' (the letter U+00FF) in a character position, naming the record, segment and field.
Neither output format of `bulk convert` has a place for the ranges: it prints those of the
keys (`key_ranges` in its report), and a server that loads the file takes its own DBD's.

**Routes.** The operator profile `admin` is required on every transport and is added to,
never substituted for, the ordinary grants of the calling principal's access profile.

* `GET /v1/admin/bulk/export?kind=&path=[&as_of=][&after=][&limit=1..256]` needs `read` too.
  `path` names a type listing, or for `kind=dli` a whole served database (`DBD`) to export
  every sensitive segment in hierarchic pre-order sequence. The first page fixes the version
  it read at (`version` in the reply); later pages must send it back as `as_of` together
  with the `next` cursor of the previous page (for whole-database `kind=dli`, the exact
  `path` of the last returned segment), and then see the same snapshot (410 when its
  history has gone, 412 when it is not yet visible). The access profile must allow `as_of`
  reads and a listing of the type (for `kind=dli`, a view PSB with read `PROCOPT` `G`, `O`,
  `P` or `A`); fields hidden by the profile are absent and masked fields are masked. Key
  parts appear in the path and the cursor, so a profile that hides or masks a key part is
  refused (403) rather than exported with an unusable path. A page larger than 512 KiB is
  refused (413); retry with a smaller `limit`.
* `GET /v1/admin/bulk/load?kind=aggregate|dli&job=&source=` needs `memory` too and returns
  `{"next": "N"}`: how many records of the input (`source`: its SHA-256, 64 lowercase hex)
  this job has committed. A job name belongs to one principal and one input; another input
  under it is refused (409).
* `POST /v1/admin/bulk/load` with `{kind, job, source, offset, records}` (1 to 256 records,
  at most 512 KiB) inserts the records through the ordinary insert grants, in one
  transaction together with the job's checkpoint. `offset` must equal `next`. The same
  batch again returns `{"next", "replayed": true}` without applying it; any other offset is
  refused (409). A record that already exists fails the whole batch and moves nothing. For
  `kind=aggregate`, the caller's profile must allow a transaction across the records
  (`txn scope cross`) of at least the batch size, else the transaction rules answer 403 or
  413 as for any client. For `kind=dli`, the caller's view PSB must grant `PROCOPT` `I` or
  `A` on each inserted segment, sensitivity to every ancestor on its path, full segment
  visibility (no `SENFLD` or `PROCOPT=K` hiding fields, and no `MASK` on any field of the
  segment), and `ROWS` predicates satisfied by the record and its lineage (403 otherwise);
  each batch commits atomically with its checkpoint, maintaining secondary indexes and
  logical-relationship entries, and refuses missing parents, existing segments or
  out-of-order twins (409). Paths must name exact nodes, including the ordinal of a twin.
  The optional `sync` (a boolean, default `true`; only for `kind=dli`, else 400) says
  whether the batch's commit is followed by a log sync before the reply. `"sync": false`
  commits the batch, visible to the next call and counted in the job's `next`, without the
  sync, and the reply carries `"durable": false` (it is absent when the batch is durable).
  A later batch with `sync` true (or the same last batch sent again with `sync` true, a
  replay that only syncs) makes it and every batch before it durable: a client that wants one
  log sync per N batches sends `sync` true on every Nth batch and on the last. The batch and
  the job's checkpoint are one record of the log, so a crash that loses the unsynced end of
  the log moves the checkpoint back together with the data: a client that reconnects reads
  `next` again (`GET`) and resumes from it, as for any interrupted job; it must not trust a
  `next` it was given for a batch the reply did not call durable. A database kept in a store
  of its own (`dli.databases`) is committed in two phases whose order the syncs keep: its
  batches are always synced, whatever `sync` says, and the reply has no `durable` field.
* Native: `ADMIN_BULK` (0x14), `path` `export` or `load`, `params` `method` (`GET`, or
  `POST` for `load`) and the query parameters above; MCP: `admin_bulk_export`,
  `admin_bulk_load_status`, `admin_bulk_load_batch`.

**Files and resume.** `export` writes `part-NNNNNN.EXT` files and a `MANIFEST.json` in
`--out`; a part is renamed into place before the manifest lists it, and the manifest
records the version and the cursor after the last part. For `--format ims-unload`, each
`part-NNNNNN.unl` cuts on a level-1 root boundary so every part is a standalone `HDBUNL01`
file. Running the same command again continues from there; a part a crash left unlisted is
rewritten. The manifest lists each part's SHA-256 and record count and `"complete": true`
at the end. `load` takes a file, or an export directory, which it checks against the
manifest; the input's hash is the SHA-256 of the part hashes, so a changed input cannot
continue another's job. After an interruption run the same command again: it skips the
records the server has committed. Load is at-least-once in files and exactly-once in the
database. Offline DL/I loads without a running server continue to use `oliviadb load`.

## Type statistics

```text
oliviadb stats --native-socket FILE [--refresh] [--json]
```

The server counts what it holds with one pass over the tree that keeps native aggregates,
their indexes and agent state. One sample records, per tenant:

* each node type of each aggregate (`Aggregate/Child/...`): `records`, `key_bytes`,
  `value_bytes` and `bytes` (their sum), logical sizes of the stored keys and values at
  one snapshot `version`, not file sizes;
* each index: `reference` entries, named indexes (`index`, by name) and `listing` indexes
  (by `aggregate#type code`), with the same counts;
* the other classes of keys (`journal`, `layouts`, `index_marks`, `vector`, `agent_state`) with `records`
  and `bytes`.

`GET /v1/admin/stats/types[?refresh=0|1]` (admin) returns the latest sample as
`{sampled_at_ms, version, scan_ms, samples, window_hours, types, indexes, system, totals}`.
A first request, or `refresh=1`, takes a sample at once; otherwise the answer is the latest
one and no scan runs. The server keeps its last 288 samples in memory, so growth is known
only since the server started: when two or more samples exist each row also has
`growth_bytes_per_hour` and `growth_records_per_hour`, the difference between the oldest
kept sample and the latest over the hours between them (negative when data shrank).
Native: `ADMIN_STATS` (0x0D) with `path` `types`. MCP: `admin_type_stats({refresh?})`.

The server configuration key `type_stats_interval_secs` (default 300; 0 turns it off; 10 to
86400) sets how often it samples by itself. The pass reads one snapshot without blocking
writers but costs time proportional to the tree; `scan_ms` reports it.

## Index advice

`GET /v1/admin/index-advice[?min_examined=N]` (admin) reports, from the reads since the server
started, three lists: `missing` (query shapes that examined many records to return few, each with
the action `use_lookup` when an index already serves the tested fields, else a suggested index
declaration), `unused` (indexes no lookup read; a `unique` index is a constraint and is never
listed) and `redundant` (an index whose fields another index of the same type begins with). A
shape is a node type and the names of the fields a condition tested, never a value; conditions
under `or` or `not` are not counted. The answer also carries `observed_since_ms`, `observed_ms`,
`shapes_tracked`, `shapes_dropped` (shapes beyond the 1024 kept) and `min_examined`. The counters
live in memory and start empty with the server. Native: `ADMIN_STATS` (0x0D) with `path`
`index-advice`. MCP: `admin_index_advice`.

**Metrics.** From the latest sample, never from a scan at scrape time, `/metrics` and the
OpenTelemetry meter `oliviadb` carry these gauges: `oliviadb_type_records` and
`oliviadb_type_bytes` (labels `tenant`, `aggregate`, `type`), `oliviadb_index_entries` and
`oliviadb_index_bytes` (labels `tenant`, `kind`, `name`), `oliviadb_system_bytes` (label
`class`) and `oliviadb_type_stats_age_seconds`. A dashboard computes growth with
`deriv()` or `delta()` over the bytes gauges.

Sizes of DL/I-described stores are the `check` and `stats` reports of those stores
(`oliviadb stats --server`); this sample covers the native tree.
