---
name: oliviadb-migrate
description: Migrate applications and data to OliviaDB, the hierarchical database. Use when moving a relational database (PostgreSQL, Oracle, MySQL, SQL Server, Db2, SQLite) to OliviaDB aggregates - modelling tables as aggregates, writing the .olv schema, loading the data, rewriting queries - or when moving an IMS DL/I application from the mainframe - DBDs and PSBs, unloads, COBOL/PL/I/C programs calling CBLTDLI, running them in process or through an OliviaDB server, HDAM randomizer registration, multiple positioning (POS=M), program isolation, and the DL/I coverage check before a move.
---

# Migrating to OliviaDB

Read the oliviadb-develop skill first for running a server, the schema language and the
clients; this skill adds the migration steps. Docs: https://docs.olivia-db.com, guides
"Migrate from a relational database" and "Migrate from the mainframe".

Principles: migrate in steps that can each be checked; prove each step by comparing
OliviaDB's answers with the source system's (never with OliviaDB's own earlier output);
anything the target does not support must fail loudly, not be emulated quietly.

Versions: release 0.6.0 (archives, the `:0.6` image, clients 0.6.0) has everything below,
transactions across records included. Release 0.1.x has no transactions across records: its
`oliviadb schema check` refuses `txn scope cross` in a profile for a service or an agent
(imported PSBs keep it); with 0.1.x keep each transaction to one aggregate record.

## A. From a relational database

### 1. Model

For every table, ask **whose row is this?**, following the foreign keys:

| Source | Becomes |
|---|---|
| A row owned by one parent row and read with it (order lines, account entries, addresses) | a `child` type of the parent; the FK to the parent disappears (position in the tree) |
| A table owned by none, referred to by many (products, merchants) | an `aggregate` of its own; referring columns become `ref Target` fields (checked on write) |
| A small fixed code table | an `enum { name = "code", ... }` |
| A many-to-many link table | a child type of `ref`s under the side that reads it |
| A unique column searched by | `index name on Type(col) unique` |
| A non-unique search column | `index name on Type(col)` (add `async` if it may lag) |
| `ORDER BY` of a child listing | the child's key order: `[placed: timestamp desc, no: int32]` |
| A surrogate sequence id | keep it as the key (an int or string key part) |
| `NUMERIC(p,s)` / `VARCHAR(n)` / `TEXT` / `TIMESTAMP` / `DATE` / `BOOLEAN` / `BIGINT` | `decimal(p,s)` / `string(n)` / `text` / `timestamp` / `date` / `bool` / `int64` |
| Nullable columns | an `optional` field (`3 phone: string(20) optional`): the loader sends `null` or leaves it out, SQL shows NULL and `IS NULL` works. A `NOT NULL` column stays required. Keys and variant-case fields cannot be optional (an index part can: a record without a value is not in the index): use a variant (`variant on kind { ... }`) when fields exist only in some cases |

Draw aggregate boundaries by **what is read together** and by **contention**, not by
atomicity: a transaction is all or none over any records the profile may write
(`txn scope cross [max N records] [on (A, B, ...)]` in the profile; the default `txn scope
aggregate` keeps a transaction to one record, 403 for a second). Rows read with their parent
in one request (order lines, account entries) belong under it; rows that many writers change
independently (a product's stock, a merchant) belong to aggregates of their own, so writers
do not contend for one record; a transfer between two customers is then one cross-record
transaction, not a reason to merge customers. Keep an aggregate to what one request reads
(thousands of nodes, not millions; long histories as children with a descending time key,
read in pages by `range` grants).

Write the schema with one profile per caller (the loader, each service, each agent),
granting only what each does. Check: `oliviadb schema check`, `oliviadb profile check`.

### 2. Load

* Load referenced aggregates first (a `ref` must name an existing node).
* Then one `POST /v1/txn` per aggregate record (the root with all its children), so a
  failure leaves no partial record; resume by skipping records that answer 409 on insert.
* Map values: decimals as strings with their scale, timestamps `YYYY-MM-DDTHH:MM:SS[.ffffff]Z`,
  dates `YYYY-MM-DD`, enums by member name.
* Run several loaders over disjoint key ranges in parallel; keep each request under 1 MiB.
* After the bulk load, apply the source's changes made meanwhile (from its change log),
  then switch the application.
* Verify by comparing with the source: counts per table vs nodes per type, sums of
  amounts, and a sample of whole records read both ways.

Example loader (Python, any DB-API driver):

```python
for cid, name, email in src.execute("SELECT id, name, email FROM customer"):
    ops = [{"op": "insert", "path": f"Customer/{cid}", "fields": {"name": name, "email": email}}]
    for no, placed, status, total in src.execute("SELECT no, placed, status, total FROM orders WHERE customer_id = ?", (cid,)):
        order = f"Customer/{cid}/Order/{placed},{no}"
        ops.append({"op": "insert", "path": order, "fields": {"status": STATUS[status], "total": str(total)}})
        for line, sku, qty, price in src.execute("SELECT line, sku, quantity, price FROM order_line WHERE customer_id = ? AND no = ?", (cid, no)):
            ops.append({"op": "insert", "path": f"{order}/Line/{line}", "fields": {"product": sku, "quantity": qty, "price": str(price)}})
    db.txn({"ops": ops})
```

### 3. Rewrite the queries

| SQL | OliviaDB |
|---|---|
| Join of a parent and its children | one tree read `GET Customer/1?tree=true` (`&each=N` caps every listing) |
| `WHERE parent = ? ORDER BY k LIMIT n` | listing `GET Customer/1/Order?limit=n`, `after=<next>` for the next page, `to=` for a range |
| `WHERE unique_col = ?` | `GET /v1/lookup/<index>?key=...` |
| `SUM`/`COUNT` over children | computed from the tree read, or a field kept with `add` in the same txn |
| `UPDATE t SET n = n + ?` | `PATCH` / txn `update` with `"add"` |
| `SELECT ... FOR UPDATE` + `UPDATE` | txn with `{"op": "unchanged", "since": <version read>}`, retry on 412 |
| Transaction over several records | one `POST /v1/txn` under a profile with `txn scope cross [max N records] [on (...)]`: all or none (413 over the bound, 403 for an aggregate not named) |
| Work that leaves the database (a payment network, an email) | a saga: an operation record with a state, written in the same transaction as the local change; idempotent steps keyed by its id |
| Full-text `LIKE` | `search <aggregate>` grant, `POST /v1/search/<agg>` |
| Reporting across everything | the change stream into a warehouse; the SQL projection (read-only unless writes are on): data described by an OliviaDB schema and data described by a DBD/PSB alike (the server's `sql` section, also beside running DL/I programs; `oliviadb-sql-server` for a store no server holds), each user under its profile (oliviadb-develop skill, "SQL projection") |
| Triggers | the change stream consumer, or code in the same transaction |

Prove each rewritten query with a test that runs the SQL on the source and the OliviaDB call
on the migrated data and compares the answers.

In the rewritten application use generated typed code rather than paths and JSON (oliviadb-develop
skill, docs page "Typed clients"): `oliviadb codegen schema.olv --lang rust|java|ts|python
--profile <the service's profile> --out DIR` (`oliviadb schema client` is the same command) gives the models of the new tree (an ORM entity
becomes a model, a repository method a typed `get`/`list`/`lookup`), and `update_checked`
replaces `SELECT ... FOR UPDATE`. The loader above may stay untyped.

## B. From the mainframe (IMS DL/I)

IMS hierarchic sequence is OliviaDB's key order, so programs move unchanged.

### 1. Definitions

DBDGEN and PSBGEN sources are read as they are: put them in a library directory
(`lib/NAME.dbd`, `lib/NAME.psb`). See them in the schema language:

```sh
oliviadb schema export --lib lib --name parts > parts.olv && oliviadb schema check parts.olv
```

The DBD becomes an aggregate (`aggregate PARTDB root PART`, `key PARTNO: bytes(6) format 1`),
the PSB a `profile ... for program "PSBNAME"` with `txn scope cross`. Format-1 keys are the
DL/I format: data described by a DBD/PSB is read and written through the DL/I layer (programs,
the read-only HTTP view `GET /v1/dli/...`, the SQL projection), not through the native API.

### 2. Data

* IMS unloads (HD Reorganization Unload, HISAM, SHISAM, DEDB): `oliviadb-migrate load --format
  hd|hisam|shisam|dedb --dbd NAME --in FILE --store DIR --lib DIR` (OliviaDB Enterprise);
  HISAM and SHISAM also take the record length, `--lrecl N`, and a HISAM overflow data set
  `--overflow FILE --overflow-lrecl N`.
* OliviaDB text extracts: `oliviadb load --store DIR --lib DIR --in FILE [--ascii]`;
  `oliviadb extract` writes them.
* Data stays in its encoding: EBCDIC by default, `--ascii` when the programs use ASCII.
* Verify: `oliviadb check --store DIR --lib DIR` (exit 0 clean), and compare record counts and
  sample records with the source's unload.
* One process owns a store at a time (store lock); `--online` on check/extract/backup reads a copy.

### 3. Programs

In process (batch): the program links `liboliviadb_dli` (release archives for Linux glibc and
macOS, header `oliviadb_dli.h`, C ABI 15). A host opens the store, loads the library, schedules
the PSB, and the program calls `CBLTDLI` as on IMS. With GnuCOBOL:

```sh
# OLIVIADB_HOME: the unpacked release archive (binaries, liboliviadb_dli, oliviadb_dli.h)
cobc -x -o run run.c PROGRAM.cbl -I "$OLIVIADB_HOME" -L "$OLIVIADB_HOME" -loliviadb_dli \
  -Q -Wl,-rpath,"$OLIVIADB_HOME"
./run <store dir> lib
```

The host (`run.c`), a full COBOL example and every step (in process, through a server, read,
check, extract and load) are on the docs page "Start: a COBOL DL/I program" (dli-quickstart),
each run in CI; copy them rather than writing a host from memory. GnuCOBOL programs need no
argument count (the library reads it from the COBOL run time); a runtime that offers none (Micro
Focus, Visual COBOL, ACUCOBOL-GT) needs it first in every `CALL 'CBLTDLI'` (the parmcount). Schedule with the
data's representation: `OLIVIADB_RUNTIME_EBCDIC` for data as the mainframe wrote it,
`OLIVIADB_RUNTIME_ASCII_BE` for GnuCOBOL's own ASCII data. Rust (`oliviadb-dli`), Java
(`com.olivia-db:oliviadb-dli`) and Python (`oliviadb-dli`) bindings make the same calls.

Through a server (many programs, online): configure `oliviadb-server` with
`"dli": {"store": ..., "library": ..., "programs": {"grants": {"<principal>": ["PSB1", ...]},
"unix": "/run/oliviadb/dli.sock"}}` (image: `OLIVIADB_DLI_STORE`, `OLIVIADB_DLI_LIBRARY`,
`OLIVIADB_DLI_PROGRAMS`, `OLIVIADB_NATIVE=1`), and run the unchanged program with
`OLIVIADB_DLI_SERVER=host:7655` (or `unix:/path`), `OLIVIADB_DLI_KEY_FILE`,
`OLIVIADB_DLI_CA_FILE`. Program isolation as IMS; deadlock: BC (INIT STATUS GROUPB) or U0777;
`lock_timeout_s` gives U3310; a dropped connection backs out to the last commit point
(`oliviadb_outcome` tells whether a commit landed). The library never falls back to opening
the store itself when the server cannot be reached: the open fails with the reason in
`oliviadb_last_error()`. While the server runs it holds the store, so in-process programs
and `oliviadb check` without `--online` are refused (`store DIR is open in process PID`).

Prove the move: run each program in process on a copy of the data, and compare every status
it prints and every record it writes with the same program's run on IMS (never with an
earlier OliviaDB run).

**HDAM and PHDAM: register the randomizing module.** A DBD's `RMNAME=` module must be
registered before the program is scheduled, or the schedule fails naming it (`randomizing
module X is not registered`; no DL/I call is made, so there is no status code); OliviaDB never guesses one. Either OliviaDB's own order of
roots, `OLVHASH1` (deterministic, but not the mainframe's order of an unqualified GN over
roots), or your installation's routine (docs page "Embedding the DL/I layer", "HDAM and
PHDAM root order"):

* in process: C `oliviadb_register_olvhash1(sys, "*")` (C ABI 15) or
  `oliviadb_register_randomizer2(sys, "MODULE", fn, ctx)`; Rust
  `sys.randomizers.register("MODULE", Arc::new(..))`; Java `OliviaDbSystem.registerOlvhash1`,
  Python `System.register_olvhash1`; `*` serves every module not named;
* the DL/I server `oliviadb serve --randomizer '*=OLVHASH1'` (or `MODULE=lib.so`);
* the network server: `"dli": {..., "randomizers": {"DFSHDC40": "OLVHASH1"}}` (or a shared
  library exporting `oliviadb_randomizer`);
* the image: `OLIVIADB_DLI_RANDOMIZERS=DFSHDC40=OLVHASH1` (or `*=OLVHASH1`, or a mounted
  library's path); without it the container stops at start naming the module.

**Multiple positioning (`POS=M`)** is supported on physical databases (HDAM, HIDAM, HISAM,
SHISAM, PHDAM, PHIDAM): one position per hierarchic path, as Application Programming
chapter 15 describes. Refused at schedule: `POS=M` on HSAM/SHSAM (IMS has none), through a
logical database, with a secondary processing sequence (`PROCSEQ=`), on an index database
read as a database. Calls the manual calls unpredictable (rules 2 and 3 of "Mixing qualified
and unqualified GN and GNP calls") are refused with AO naming the rule. On a DEDB `POS=` is
disregarded, as on IMS.

**Program isolation** holds across logical databases too: a call through a logical database
locks every physical record on the reached segment's path, and an ISRT or REPL of a
physically paired child locks its pair's record (deadlocks: BC or U0777, as for physical
calls).

### 4. Coverage

**Before migrating a program, check it against the docs page "Status code coverage"**
(dli-coverage): every DL/I status code with its test or the reason it cannot occur, what is
refused and why, and where OliviaDB's behaviour was settled from the manuals. A program that
expects a status OliviaDB never produces, or uses something listed as refused, needs a
decision before it moves.


Supported: full-function databases (HDAM, HIDAM, HISAM, SHISAM, HSAM, SHSAM, GSAM, secondary
indexes, logical relationships), GU/GN/GNP and hold forms, ISRT, REPL, DLET, FLD, SSAs with
command codes and boolean qualification, variable-length segments, HDAM randomizers (your own,
as shared libraries), CHKP/XRST, ROLL/ROLB/ROLS, SETS/SETU, SYNC, INIT, INQY, LOG, DEQ, STAT,
SNAP, RLSE. Enterprise: Fast Path (DEDB, MSDB), HALDB, IMS unload readers, change capture.
Not available: IMS TM (message queues, MPP/IFP, terminals), EXEC DLI (translate to calls),
the CICS DL/I interface, the IMS catalog (GUR refused), UCF. The status-code coverage page
lists every DL/I status code with its test or the reason it cannot occur: check a program's
expected statuses against it before migrating it.

### 5. New access to the data

New applications on migrated data, in order: native protocol (typed clients) for services and
MCP for agents; DL/I for the programs that stay; SQL and the HTTP API for reports and scripts;
the Redis facade and Mem0-compatible routes only for code already written against them.

Read-only HTTP and native views under view PSBs with masks and row rules (`dli.views`; a view
PSB needs `ROWS DBDNAME=..,ALL=YES` or row predicates), SQL for reports
(the SQL projection, `oliviadb-sql-server` for data a DBD/PSB describes; the oliviadb-develop skill, "Other ways in"), agents through agent PSBs and MCP (on `oliviadb-server`, the tool `dli_read` reads the
databases under the caller's view PSB, the same answers as `GET /v1/dli/...`). Field meanings for agents and SQL
come from the COBOL copybooks: `oliviadb-catalog --cobol DIR --copy DIR --dbd DIR` with
`OLIVIADB_COBOL_PARSER` naming a COBOL parse service (OliviaDB Enterprise; docs page
"Semantic catalog"). A host that compiles the programs passes each call site's copybook
layout with its text (`oliviadb_call_layout`, C ABI 16): the writes record it and the registry
keeps the copybook; `oliviadb layouts copybook` writes a copybook back from any registered
layout (docs page "Layouts and copybooks"). New write
applications on the same data go through DL/I programs or, after remodelling, native
aggregates.

**SQL writes as DL/I calls** (docs/sql.md "Writes as DL/I calls"). On the server that holds the
store for the programs, with `"writes": true` in its `sql` section, `INSERT` is an ISRT under
the parent the ancestor key columns name, `UPDATE` a GHU and REPL, `DELETE` a GHU and DLET (the
whole subtree), under the SQL user's profile PSB and program isolation; a statement or a
`BEGIN`...`COMMIT` is one unit of work. Use them for test data, small corrections and migration
checks (seed known records, run the programs, compare). Do not use them for routine business
updates: they bypass the programs' validation and the other databases a program updates in the
same unit of work. Keys cannot change (0A000), `DELETE` cascades, an `INSERT` gives every column
(bytes outside the FIELD statements become blanks), each statement reads committed data plus its own
transaction's changes (inside BEGIN it sees its own inserts, updates and deletes; a row another
unit of work changed since the statement read it: 40001, retry), deadlocks 40P01, lock wait limit 55P03, no parent 23503,
duplicate 23505, PROCOPT missing 42501.
