<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Legacy & DL/I

OliviaDB runs IMS DL/I databases and the programs that use them, off the mainframe. Your
DBDs and PSBs are read as they are, your data is reloaded from its unloads, and your
programs keep their DL/I calls (`CBLTDLI` from COBOL, `PLITDLI` from PL/I, `ASMTDLI` from
assembler run by a runtime that executes it, `AIBTDLI`; C, Java, Python and Rust through
bindings): they link `liboliviadb_dli` instead of IMS, and get the same status codes back.

## Who it is for

* **A bank, an insurer or a retailer with IMS DB programs** in COBOL, PL/I or assembler that
  must keep running while the platform under them changes: batch jobs that post the day's
  transactions, programs that read a customer's accounts by key, reports that walk a whole
  database in hierarchic sequence.
* **A team leaving the mainframe.** The programs are moved first, unchanged, and tested
  against the same data; rewriting them comes later, one at a time, or never.
* **A runtime that already executes migrated COBOL or PL/I** (a COBOL compiler with its own
  run time, an emulator of mainframe object code) and needs a DL/I it can call in process.
* **New applications and AI agents** that need the data the old programs keep: they read it
  over HTTP, SQL or MCP, under a view that masks fields and filters rows, while the
  programs go on writing.

## What it does for you

* **The programs do not change.** The same calls, the same SSAs and command codes, the same
  PCB masks and status codes (GE, GB, II, BC, ...). A call OliviaDB does not serve is refused
  with a status or an error that names it, never with a silent success
  ([status code coverage](dli-coverage.md)).
* **One place for the data.** A database lives in a store (a directory). Programs run against
  it in their own process, as a batch step does today, or many at once through one server,
  as online programs share IMS: isolated from each other, with deadlocks and lock waits
  answered as IMS answers them.
* **The data opens up.** The same store is read by new code without touching the programs:
  `GET /v1/dli/PARTDB/PART/P00011` over HTTP, SQL tables for reports, MCP for agents.

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-overview.svg"

<figcaption>The library runs the calls in the program's process, or sends them to a server when OLIVIADB_DLI_SERVER names one; the server holds the store and serves read views beside the programs</figcaption>
</figure>

1. **Definitions.** The DBDGEN and PSBGEN sources go into a library directory
   (`lib/PARTDB.dbd`, `lib/PARTPSB.psb`). OliviaDB parses them itself; nothing is generated
   on the mainframe.
2. **Data.** An HD Reorganization Unload (and HISAM, SHISAM, DEDB unloads) is loaded into a
   store with `oliviadb-migrate load` (OliviaDB Enterprise); OliviaDB's own text extract
   with `oliviadb load`. Bytes stay as IMS wrote them: EBCDIC text, packed and zoned
   decimals, binary fields.
3. **Programs.** The program is compiled (GnuCOBOL, or any compiler that can call a C
   library) and linked with `liboliviadb_dli`. A small host opens the store, schedules the
   PSB and calls the program with its PCB list, as the IMS region controller does.
4. **In process or through a server.** Without settings the library opens the store in the
   program's process: one process owns a store at a time. With `OLIVIADB_DLI_SERVER` set the
   same program, unchanged, sends each call to `oliviadb-server`, which holds the store and
   runs many programs at once.

## IMS terms and OliviaDB

| IMS | In OliviaDB | Where you see it |
|---|---|---|
| DBD (database description) | an aggregate, served by the DL/I layer | `oliviadb schema export` writes `aggregate PARTDB root PART` |
| SEGM (segment type) | a node type, child of its parent | `child STOCK` under `PART` |
| sequence field (`SEQ,U`) | the node's key, kept as its bytes (`format 1`) | the key in `GET /v1/dli/PARTDB/PART/P00011` |
| FIELD | a field of the node, typed by `TYPE=` (C, P, H, F, X) | `fields` in HTTP answers, columns in SQL |
| PSB (program specification block) | a profile `for program "PSBNAME"` | `oliviadb schema export` |
| PCB with SENSEG, SENFLD, PROCOPT | the profile's grants on one aggregate's types and fields | `get`, `insert`, `update`, `delete` grants |
| SSA (segment search argument) | the path down the tree: a segment type, a key or a qualification | `PART    (PARTNO  = P00011)` |
| status code | the same two characters, in the PCB | `GE`, `GB`, `II` |
| sync point (CHKP, SYNC, normal end) | a commit of everything the program changed | `oliviadb_terminate`, `CHKP` |
| region with program isolation | `oliviadb-server` with `dli.programs` | [network API](network-api.md#dli-programs) |

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/dli-mapping.svg"

<figcaption>Each IMS term beside its counterpart; status codes are not translated</figcaption>
</figure>

## In process or through a server

| | In process | Through `oliviadb-server` |
|---|---|---|
| When | one batch program at a time on a store, as a batch DL/I step | many programs at once, online work, new applications reading the same data |
| Switch | nothing set | `OLIVIADB_DLI_SERVER=host:7655` (TLS) or `unix:/path` |
| Credentials | none: the file system's permissions | an API key: `OLIVIADB_DLI_KEY_FILE` (or `OLIVIADB_DLI_KEY`) |
| TLS | none | `OLIVIADB_DLI_CA_FILE`, `OLIVIADB_DLI_SERVER_NAME` |
| Which store | the directory the host opens | the server's (`OLIVIADB_DLI_STORE` when it serves several) |
| Lock waits | the call returns -3 and the host retries | the call waits in the server; `lock_timeout_s` ends it with U3310 |
| Deadlock | BC (after INIT STATUS GROUPB) or U0777 | the same |
| Death of the process | the store is recovered at next open: committed work stays | a program's connection ends: its unit of work is backed out; `oliviadb_outcome` says whether a last commit landed |
| Turn off | | unset `OLIVIADB_DLI_SERVER`; the library never falls back to the store by itself |

Every setting, and the server's `dli` configuration, is on [DL/I from COBOL](dli-quickstart.md#every-setting).

## Which page do I need

| I want to | Page |
|---|---|
| Run a COBOL DL/I program, then through a server, step by step | [Start: a COBOL DL/I program](dli-quickstart.md) |
| The whole move, in order: definitions, data, programs, new access | [Guide: migrate from the mainframe](guide-mainframe.md) |
| Know which status codes and calls work, and what is refused | [Status code coverage](dli-coverage.md) |
| Call the DL/I layer from my own runtime (C ABI, Rust API) | [Embedding the DL/I layer](integration.md) |
| Give agents and SQL the meaning of fields, from COBOL copybooks | [Semantic catalog](semantic-catalog.md) |
| Let an agent read IMS data under a masked view | [Agent data access](agent-data.md) |

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, tell me what it takes to move the IMS application in
    ims/ to OliviaDB: list its DBDs and PSBs, the DL/I calls and status codes its COBOL
    programs in src/ use, and check each against the status code coverage page. Report what
    runs unchanged and what would be refused.
    ```
