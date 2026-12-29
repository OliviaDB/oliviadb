---
name: oliviadb-migrate
description: Migrate applications and data to OliviaDB, the hierarchical database. Use when moving a relational database (PostgreSQL, Oracle, MySQL, SQL Server, Db2, SQLite) to OliviaDB aggregates - modelling tables as aggregates, writing the .olv schema, loading the data, rewriting queries - or when moving an IMS DL/I application from the mainframe - DBDs and PSBs, unloads, COBOL/PL/I/C programs with CALL 'CBLTDLI' or EXEC DLI, running them with oliviadb-cobc (-x executables) or oliviadb-dlirun (GnuCOBOL), in process or through a server, HDAM randomizers, copybook field names in HTTP/SQL/MCP, COBOL Check, Cobrix, and the DL/I coverage check before a move.
---

# Migrating to OliviaDB

Read the oliviadb-develop skill first (server, schema language, clients); this skill adds the
migration steps. Docs pages are written as `slug/` and live at `https://docs.olivia-db.com/latest/<slug>/`;
start with `guide-relational/` and `guide-mainframe/`.

Principles: migrate in steps that can each be checked; prove each step against the source system's
answers (never OliviaDB's own earlier output); what the target does not support must fail loudly,
not be emulated quietly. Use release 0.6.4 or later for everything below.

## A. From a relational database

### 1. Model

For every table ask **whose row is this?**, following the foreign keys:

| Source | Becomes |
|---|---|
| Row owned by one parent and read with it (order lines, entries) | a `child` type; the FK disappears (position in the tree) |
| Table owned by none, referred to by many (products, merchants) | an `aggregate` of its own; referring columns become `ref Target` |
| Small fixed code table | `enum { name = "code", ... }` |
| Many-to-many link table | a child type of `ref`s under the side that reads it |
| Unique / non-unique search column | `index n on Type(col) unique` / `index n on Type(col)` (`async` if it may lag) |
| `ORDER BY` of a child listing | the child's key order `[placed: timestamp desc, no: int32]` |
| `NUMERIC(p,s)` / `VARCHAR(n)` / `TEXT` / `TIMESTAMP` / `DATE` / `BOOLEAN` / `BIGINT` | `decimal(p,s)` / `string(n)` / `text` / `timestamp` / `date` / `bool` / `int64` |
| Nullable column | `optional` field (`phone: string(20) optional`); `NOT NULL` stays required. Keys and variant-case fields cannot be optional: use `variant on kind { ... }` for fields that exist only in some cases |

Draw aggregate boundaries by **what is read together** and by **contention**, not by
atomicity: a transaction is all or none over any records the profile may write (`txn scope
cross [max N records] [on (A, B)]`; the default `txn scope aggregate` is one record, 403 for a
second). Rows many writers change independently (stock, a merchant) get aggregates of their own;
a transfer between two customers is then one cross-record transaction, not a reason to merge
them. Keep an aggregate to what one request reads (thousands of nodes, not millions; long
histories as children with a descending time key, read in pages). One profile per caller
(loader, each service, each agent); `oliviadb schema check`, `oliviadb profile check`.

### 2. Load

* Load referenced aggregates first (a `ref` must name an existing node), then one `POST
  /v1/txn` per aggregate record (root with all its children); resume by skipping 409 on insert.
* Values: decimals as strings with their scale, timestamps `YYYY-MM-DDTHH:MM:SS[.ffffff]Z`,
  dates `YYYY-MM-DD`, enums by member name. Parallel loaders over disjoint key ranges; each
  request under 1 MiB. For files: `oliviadb bulk load` or `oliviadb import` (oliviadb-operate).
* After the bulk load apply the source's changes made meanwhile, then switch the application.
* Verify: counts per table vs nodes per type, sums of amounts, sample whole records read both ways.
A loader reads each source row set with its children and sends one txn per root, e.g.
`{"ops": [{"op": "insert", "path": "Customer/1", "fields": {...}}, {"op": "insert", "path":
"Customer/1/Order/<placed>,<no>", "fields": {...}}]}`.

### 3. Rewrite the queries

| SQL | OliviaDB |
|---|---|
| Join of parent and children | one tree read `GET Customer/1?tree=true` (`&each=N`) |
| `WHERE parent = ? ORDER BY k LIMIT n` | `GET Customer/1/Order?limit=n`, `after=<next>`, `to=` |
| `WHERE unique_col = ?` | `GET /v1/lookup/<index>?key=...` |
| `SUM`/`COUNT`, `UPDATE t SET n = n + ?` | from the tree read, or a field kept with `"add"` (`PATCH` / txn `update`) |
| `SELECT ... FOR UPDATE` + `UPDATE` | txn `{"op": "unchanged", "since": <version>}`, retry on 412 |
| Transaction over several records | one `POST /v1/txn` under `txn scope cross` |
| Work that leaves the database | a saga: operation record with a state, written in the same txn; idempotent steps keyed by its id |
| Full-text `LIKE` | `search <aggregate>` grant, `POST /v1/search/<agg>` |
| Reporting; triggers | change stream into a warehouse, or the SQL projection; a change stream consumer, or code in the same txn |

Prove each rewritten query with a test that runs the SQL on the source and the OliviaDB call on the
migrated data and compares answers. The application uses generated typed code (`oliviadb codegen
schema.olv --lang rust|java|ts|python --api 2 --profile P --out DIR`; a `run_txn` read replaces `FOR UPDATE`).

## B. From the mainframe (IMS DL/I)

IMS hierarchic sequence is OliviaDB's key order, so programs move unchanged. Worked examples to
copy, each run in CI: `dli-quickstart/` (COBOL program, host, every step), `dli-gnucobol/`,
`carddemo-ims/` (AWS CardDemo end to end: define, DL/I, HTTP, SQL, MCP on one server),
`dli-sample/` (an IMS estate as a smoke test).

### 1. Definitions

DBDGEN and PSBGEN sources are read as they are (`lib/NAME.dbd`, `lib/NAME.psb`):

```sh
oliviadb schema export --lib lib --name parts > parts.olv && oliviadb schema check parts.olv
```

The DBD becomes an aggregate (`key PARTNO: bytes(6) format 1`), the PSB a `profile ... for
program "PSBNAME"`. Data described by a DBD/PSB is read and written through the DL/I layer
(programs, `GET /v1/dli/...`, MCP `dli_read`, the SQL projection), not the native aggregate API.

### 2. Data

* IMS unloads (HD, HISAM, SHISAM, DEDB; Enterprise): `oliviadb-migrate load --format
  hd|hisam|shisam|dedb --dbd NAME --in FILE --store DIR --lib DIR` (`--lrecl N`, `--overflow FILE
  --overflow-lrecl N`). Text extracts: `oliviadb load --store DIR --lib DIR --in FILE [--ascii]`,
  written by `oliviadb extract`. Multi-segment mainframe files (Cobrix to Parquet): `oliviadb
  bulk load --kind dli --format parquet` (docs `cobrix/`).
* Data stays in its encoding: EBCDIC by default, `--ascii` when the programs use ASCII.
* Verify: `oliviadb check --store DIR --lib DIR` (exit 0 clean), record counts and samples
  against the source's unload. One process owns a store (lock); `--online` reads a copy.

### 3. Programs

Do not write a host program by hand. With GnuCOBOL 3.2 or later (`libcob` is not bundled), from
the release archive (docs `dli-run/`):

```sh
oliviadb-cobc -x --psb PSBNAME --dbd lib -I cpy PROG.cbl && ./PROG    # an executable: its own region
oliviadb-cobc --dbd lib -m -I cpy PROG.cbl && oliviadb-dlirun --lib lib DLI,PROG,PSBNAME   # or module + runner
```

* `oliviadb-cobc` takes `cobc`'s arguments plus `--dbd DIR` and builds programs with `CALL
  'CBLTDLI'`, `EXEC DLI` or both; `oliviadb-dlipp` only writes the translated source. Rebuild modules built with 0.6.5 or earlier. Fixed-format
  source only. Translated: GU GN GNP GHU GHN GHNP ISRT REPL DLET CHKP with SSAs, `WHERE`, `KEYS`,
  `KEYFEEDBACK`, command codes, paths. Anything else (SCHD, TERM, XRST, ROLB, SETS, ...) is an
  error naming the command and line: write those as calls. GU/GN/GNP are issued as the hold
  forms, as the manual says.
* `oliviadb-dlirun` is the region controller: `DLI` (I/O PCB only with `CMPAT=YES`) or `BMP`.
  Normal end commits whatever `RETURN-CODE`; a runtime error or fatal signal backs out and exits
  nonzero. `--out DATASET=FILE` writes GSAM output; `DD_NAME=path` maps `ASSIGN TO`. With
  `OLIVIADB_DLI_SERVER` set it runs against a server. Linux glibc and macOS. `-x` settings: `OLIVIADB_DLI_PSB|REGION|STORE|DBDLIB|OUT`.
* Other hosts: in process, link `liboliviadb_dli` (header `oliviadb_dli.h`; C ABI only grows):
  open the store, schedule the PSB, call `CBLTDLI`. A runtime with no argument count (Micro Focus,
  ACUCOBOL-GT) needs the parmcount first in every call. Schedule with the data's representation:
  `OLIVIADB_RUNTIME_EBCDIC` as the mainframe wrote it, `OLIVIADB_RUNTIME_ASCII_BE` for GnuCOBOL.
  Bindings: Rust `oliviadb-dli`, Java `com.olivia-db:oliviadb-dli` (also opensource COBOL 4J,
  docs `cobol4j/`), Python `oliviadb-dli`.
* Unit tests of a program on a real database: COBOL Check, docs `cobol-check/` (the C ABI's
  `oliviadb_test_schedule`, `oliviadb_test_reset`, `oliviadb_test_end` reset the store between
  cases; the stock COBOL Check mocks every CALL and tests nothing).
* Through a server (many programs): `"dli": {"store", "library", "programs": {"grants":
  {"<tenant>": {"<principal>": ["PSB1"]}}, "unix"}}` (image: `OLIVIADB_DLI_STORE`, `OLIVIADB_DLI_LIBRARY`,
  `OLIVIADB_DLI_PROGRAMS`, `OLIVIADB_NATIVE=1`); the unchanged program runs with
  `OLIVIADB_DLI_SERVER=host:7655` (or `unix:/path`), `OLIVIADB_DLI_KEY_FILE`,
  `OLIVIADB_DLI_CA_FILE`; the other `OLIVIADB_DLI_*` settings fill what connect options leave
  out. Program isolation as IMS; deadlock BC or U0777; `lock_timeout_s` gives U3310; a dropped
  connection backs out to the last commit point (`oliviadb_outcome`). No fallback to opening the
  store; while a server holds it, in-process programs and `oliviadb check` without `--online`
  are refused (`store DIR is open in process PID`).

Prove the move: run each program on a copy of the data and compare every status it prints and
every record it writes with the same program's run on IMS (never an earlier OliviaDB run).

**HDAM/PHDAM: register the randomizing module** before scheduling, or the schedule fails naming
it (`randomizing module X is not registered`; no status code). Either OliviaDB's `OLVHASH1`
(deterministic, not the mainframe's root order for an unqualified GN) or your own routine (docs
`integration/`, "HDAM and PHDAM root order"): C `oliviadb_register_olvhash1(sys, "*")` /
`oliviadb_register_randomizer2`; Java `OliviaDbSystem.registerOlvhash1`; Python
`System.register_olvhash1`; `oliviadb serve --randomizer '*=OLVHASH1'`; server `"dli":
{"randomizers": {"DFSHDC40": "OLVHASH1"}}`; image `OLIVIADB_DLI_RANDOMIZERS=DFSHDC40=OLVHASH1`
(the container refuses to start without it).

**`POS=M`** works on physical databases (not HSAM/SHSAM, logical databases, `PROCSEQ=`, index
databases); calls the manual calls unpredictable end AO naming the rule. Program isolation covers
logical databases.

### 4. Coverage

**Before migrating a program, check it against docs `dli-coverage/`**: every status code with its
test or why it cannot occur, what is refused, where behaviour was settled from the manuals; the
compatibility matrix is `dli-compat-matrix/`. Supported: HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM,
GSAM, secondary indexes, logical relationships, hold forms, command codes, boolean SSAs,
variable-length segments, CHKP/XRST, ROLL/ROLB/ROLS, SETS/SETU, SYNC, INIT, INQY, LOG, DEQ, STAT,
SNAP, RLSE. Enterprise: DEDB, MSDB, HALDB, IMS unload readers, change capture. Not available:
IMS TM (queues, MPP/IFP, terminals), the CICS DL/I interface (SCHD/TERM), the IMS catalog (GUR
refused), UCF. A program that expects a status OliviaDB never produces, or uses something
refused, needs a decision before it moves.

### 5. New access to the data

Order for new applications: native protocol and MCP, DL/I for programs that stay, SQL and HTTP for
reports, Redis/Mem0 only for code already written against them.
* **Field names from the copybooks.** `oliviadb codegen java --dbd DIR --psb DIR --copybooks DIR
  [--copybook-map FILE] --emit-json mapping.json` (copybooks are read by OliviaDB itself; also
  writes Java records, `--target spring-boot-3|spring-boot-4|plain`; `codegen python|rust|typescript`
  the same typed segments and PSB classes: docs `dli-codegen/`) and `"dli": {"mapping":
  "mapping.json"}` make HTTP, native and MCP answers show every copybook field by name (with the
  REDEFINES variant the map's `when` rule selects; none matching: `unmatched_variant`/422) and
  give the SQL projection one typed column per elementary field (`numeric(p,s)` from the
  PICTURE; `INSERT`/`UPDATE` encode packed and zoned data). Without it only the DBD's FIELD
  statements show, usually just the keys. Stale mapping: the server refuses to start.
* **Views and masks** (`dli.views`): read-only HTTP/native/MCP views under view PSBs with row
  rules; `SENFLD` and `MASK` may name copybook fields once the mapping is set (a masked card
  number shows its last four characters; a DL/I program reads the stored bytes). A view PSB needs
  `ROWS DBDNAME=..,ALL=YES` or predicates. Reading needs PROCOPT G, R, D or A. MCP `dli_read`
  reads under the caller's view PSB. Open core: view PSBs, `dli_read`, `GET /v1/dli`, SQL users
  under a PSB; Enterprise: search, watches, catalog navigation, as-of reads over a replica,
  `oliviadb-catalog` (`--cobol DIR --copy DIR --dbd DIR`; its program analysis still needs
  `OLIVIADB_COBOL_PARSER`).
* A compiling host passes each call site's copybook layout (`oliviadb_call_layout`); `oliviadb
  layouts copybook` writes a copybook back (`layouts/`).
* **SQL writes as DL/I calls** (docs `sql/#writes-as-dli-calls`): with `"writes": true` in the
  `sql` section of the server that holds the store, `INSERT` is an ISRT, `UPDATE` a GHU and REPL,
  `DELETE` a GHU and DLET (whole subtree), under the user's profile PSB and program isolation; a
  statement or `BEGIN`...`COMMIT` is one unit of work. Use for test data, small corrections,
  migration checks (seed known records, run the programs, compare); not for routine business
  updates (they bypass the programs' validation). Keys cannot change (0A000); a stale row 40001
  (retry); deadlock 40P01; lock wait 55P03; no parent 23503; duplicate 23505; PROCOPT missing
  42501.
