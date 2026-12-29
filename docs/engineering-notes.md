<!-- SPDX-License-Identifier: Apache-2.0 -->
# Engineering notes

Implementation detail by area, for engineers and reviewers: what each part is built from, the
test that backs each claim, and what is open. Every DL/I rule follows the public manuals, cited at
the code that implements it; where the manuals are silent the code says what OliviaDB does.
Agreement between OliviaDB's own components is never counted as evidence of DL/I correctness.
The overview, the releases and the roadmap are on [Status](status.md).

## What works

Each claim is stated once, on the page of its area, with the test that backs it:

| Area | Where |
|---|---|
| Storage engine: path keys, LSM, versions | [Storage layout](storage-layout.md), [databases](databases.md), `spec/path-keys.md`, `spec/storage-format.md` |
| DL/I calls, command codes, status codes, logical relationships | [Status code coverage](dli-coverage.md), [compatibility matrix](dli-compat-matrix.md), [embedding the DL/I layer](integration.md) |
| Fast Path and HALDB (Enterprise) | [Fast Path and HALDB](fastpath-haldb.md) |
| IMS replica, agent views, semantic catalog (Enterprise) | [Agent data access](agent-data.md), [semantic catalog](semantic-catalog.md) |
| SQL projection | [SQL](sql.md) |
| High availability (Enterprise) | [High availability](ha.md), [how it works](ha-internals.md) |
| Operations: check, backup, restore, extract, load, write freeze | [Operations](operations.md) |
| Network API | [Network API](network-api.md) |
| Agent memory, built-in models, MCP | [Agent memory](agent-memory.md), [internals](agent-memory-internals.md), [models](models-evaluation.md), [MCP](mcp.md) |
| Measurements | [Evidence against PostgreSQL](performance.md), [memory per tree](memory-model.md) |

Two things are recorded only here.

**The simulator of the engine.** `oliviadb-sim` runs seeded workloads with write and sync errors,
read corruption and crashes with torn and garbled tails, and checks every step against a model of
the acknowledged commits (`open/crates/oliviadb-sim/tests/seeds.rs`).

**DL/I calls in process**, measured on 2026-11-29, version 0.1.0, and not repeated since. Apple
M3 Max (14 cores), 36 GiB, macOS 27.2; `cargo bench -p oliviadb-engine-dli --bench dli`; a
synthetic bank of 1.7 M segments, 64 MiB cache. "Phase 0" is the earlier prototype, run the same
day; the design targets were those of that time.

| call | p50 | p99 | p99.9 | phase 0 p50 / p99 (same day) | design target p50 / p99 |
|------|----:|----:|------:|---:|---:|
| GN unqualified, whole database | 1.58 µs | 2.42 µs | 9.6 µs | 1.42 / 2.25 µs | 1–2 µs / 10 µs |
| GNP within a record | 1.62 µs | 2.46 µs | 7.3 µs | 1.50 / 2.29 µs | 1–2 µs / 10 µs |
| GU, 3 qualified levels, random record | 4.46 µs | 14.4 µs | 25.2 µs | 2.92 / 18.9 µs | 2–5 µs / 30 µs |
| GU, root key, random record | 1.38 µs | 7.0 µs | 12.1 µs | 1.17 / 13.6 µs | – |
| GU not found (GE) | 2.88 µs | 8.8 µs | 15.2 µs | 2.50 / 15.1 µs | – |
| ISRT, load mode | 1.38 µs | 3.58 µs | 7.7 µs | 1.08 / 1.58 µs | – |
| REPL after GHU | 1.17 µs | 2.00 µs | 6.0 µs | 0.88 / 4.29 µs | – |

## What is open

* Test support (issue 119, done in 0.5.0): `OliviaDbContainer` for Java, TypeScript, Python and Rust (with fresh tenants, NDJSON fixtures and an ephemeral option), Spring Boot `@ServiceConnection`, the server's ephemeral mode (`"dir": ":memory:"` with `"ephemeral": true`), and the Rust in-process mode `oliviadb-embedded`, published to crates.io. In 0.6.0 the in-process mode is also in Java (`oliviadb-embedded`) and JavaScript (`@olivia-db/embedded`; Python's `oliviadb.embedded` is described on the [embedded aggregates](embedded-aggregates.md) page and is not in the 0.6.0 package); they have no change stream ([testing](testing.md)).
* Aggregate queries beyond keys (issue 114): `sum`, `min` and `max` over a listing are served (HTTP, native, MCP: [queries](queries.md)); the generated code of all four languages has the typed `sum`/`min`/`max` of a listing (field handles, exact decimals, none for no value); open: aggregates over index ranges, `avg`, grouping, sorting by anything but the key; typed rows for the SQL projection are a decision, not a gap ([queries](queries.md)).
* Multiple positioning (PCB POS=M): built on physical databases (`oliviadb-dli`
  program/multipos.rs, tests multiple_positioning.rs from Application Programming Table 41).
  DEDBs: POS= disregarded, multiple positioning with more than two dependent segment types
  (both Application Programming p.250 and APIs p.678); with two under the root the pages
  differ, and a call the two readings answer differently is refused naming both (a reference
  run on such a DEDB would settle it). Open: logical databases, secondary processing
  sequences and index databases (refused at schedule); no reference runs use POS=M.
* HDAM order of installation randomizers: needs the installation's module registered
  (`docs/integration.md`, "HDAM and PHDAM root order"; a standalone server loads it with
  `oliviadb serve --randomizer`, the network server with `randomizers` in its `dli` section,
  test `oliviadb-server/tests/dli_randomizers.rs`); a module that is not registered is refused
  naming it (`OLVHASH1` under `*` is the installation's explicit choice).
* Level 5, not built: LCHILD RULES= for virtual children without a unique sequence
  field; logically deleted physically paired children are not marked; no pairing during a load (IMS resolves it with its prefix
  resolution utilities); no
  variable-length segments in logical databases; the path to a logical parent needs
  unique keys; logical views are materialized one database record at a time (also to
  find the records a call through a logical database locks: every physical record on the
  segment's path, `oliviadb-dli/tests/logical_isolation.rs`).
* HALDB: a partition selection exit gives the partition order (Rust `order`, C ABI 15
  `oliviadb_register_partition_selector2`; the older C function keeps partition ID order);
  a partition's randomizing module that is not registered is refused naming it. Not built:
  unavailable partitions (BA and the GN that skips to the next available partition),
  PSINDEX selected by an exit, `/SX` subsequence fields (an 8-byte ILK in HALDB), HALDB
  online reorganization (nothing for programs to see).
* The rest of level 6: DEDB areas as units (one store per database), POS,
  high-speed sequential processing (PROCOPT=H), DEDB secondary indexes; terminal-related
  MSDBs and MSDBs with terminal keys hold no data for OliviaDB's programs (no logical
  terminals); a FLD verify no longer true at the sync point backs out the unit of work
  and fails the sync point naming it (IMS reprocesses; the host must, docs/dli-coverage.md);
  a DB batch program's DEDB or MSDB call gets AO (IMS gives batch programs no access); a
  BMP (`Program::set_bmp`, C ABI 15 `oliviadb_set_bmp`) that ends with DEDB calls after
  its last sync point ends abnormally (U1008, backed out).
* GSAM: record search arguments are OliviaDB record numbers (saved RSAs and the reset RSA
  behave as IMS; an RSA a program computes from a disk address or RBA is not supported and
  not detected: open), no
  GSAM on VSAM ESDS. XRST repositions GSAM data sets by record number
  (spec/storage-format.md, "Symbolic checkpoint records").
* A unit of work spanning stores commits atomically on one node (before-images per
  store, decision in the system store, rollback of interrupted commits when a store
  opens); across nodes this becomes phase 2's two-phase commit.
* GSAM records: fixed (F, FB), variable (V, VB: the 2-byte length first, AF for a record
  longer than RECORD=) and undefined length (U: the length in the PCB's undefined-length
  records area); the data set calls handle variable-length records (RDW).
* POS=M (multiple positioning): built for physical databases from Application Programming
  pp.250-255; until 2026-12 it was refused at load, and before that run with single
  positioning, which answered such programs differently without an error. The unpredictable
  cases of the manual are refused at the call (AO, naming the rule).
* Implemented from the manuals without further evidence: DLET after a path call
  (deletes the lowest held segment), ISRT of dependents through a secondary processing
  sequence (AM), SYNC/INIT/LOG/DEQ details, AIB
  return codes; XRST with an unknown checkpoint id ends the program U0102, SYNC in a batch program gets XD; V1 for a variable-length
  segment whose size field is over BYTES= or short of the sequence field (ISRT, REPL,
  DLET), and REPL that lengthens or shortens one. Not decided by the manuals, so refused
  with an error: a size field below 2 on a segment without a sequence field. OliviaDB does not check
  that a variable-length logical child's size field covers the logical parent's
  concatenated key (V1 in the manual).
* Isolation is program isolation at database-record granularity, within one process;
  waits are cooperative (`Status::WAIT`), there is no lock timeout.
* A unit of work is buffered in memory until commit (load mode commits every 4096
  inserts, as load programs have no backout); SETS keeps a copy of the buffer.
* A torn final log record cannot be told apart from a damaged one (redundant headers as
  in the design's disk fault model are not built).
* The early flush under the node's memtable budget is a node-local decision; with
  replication it must become a logged command (ForceFlush in the design).
* Replica: one IMS log source (data capture records); databases without data capture
  logging would need the physical change records (X'50'), not read; insert positions of
  unkeyed twins follow the insert rule (FIRST, LAST; HERE among twins stops the applier
  naming it, the log not saying where); logical relationships are
  not followed by the applier (each database's changes are applied as logged); a unit of
  work must stay within one OliviaDB store; fields of the unload and log records OliviaDB does not
  need are not interpreted. Not read (refused when met): the HISAM Reorganization Unload
  utility's own output (the manuals give its records as KSDS roots and ESDS dependents
  with a header and statistics records, but not their layout: load the HISAM data sets or
  an HD Reorganization Unload instead), HISAM segments in logical relationships (their
  prefix's pointer and counter area), more than one HISAM data set group, DEDB unloads in
  the TFMT format, with SDEP=PHYSICAL, compressed segments or insert limit counts.
