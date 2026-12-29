<!-- SPDX-License-Identifier: Apache-2.0 -->
# Agent data access

!!! note "Open core and Enterprise"
    **In the open core**: an agent, a service or a SQL user reads the IMS databases an
    `oliviadb-server` serves, live, under a **view PSB** (SENSEG, SENFLD, ROWS, MASK), with the
    copybook's field names ([open server](#open-core-and-enterprise)). **In Enterprise**
    (`oliviadb-agent`, proprietary): agent data access to a **replica** kept current from IMS
    logs, with search, watches, catalog navigation and reads as of a past time. The agent view
    and its policies both build on are in `oliviadb-memory` and `oliviadb-dli-view`.

**Agent data access** lets AI agents read a bank's or insurer's IMS databases safely. The
databases are replicated into OliviaDB from the mainframe; an agent reads the replica through
an **agent PSB**, the same kind of definition that limits a COBOL program, extended with row
filters and masks. The agent can browse, search and watch the data it is allowed to see, and
nothing else: it cannot write, and rows and values outside its PSB do not exist for it.

## What it is for

* **A branch assistant** that answers "which accounts of this customer are overdrawn?" from the
  live IMS data, for the customers of its own branch only, with tax ids masked.
* **A fraud or operations agent** that watches changes to accounts and is told when a segment it
  may see changes, without polling the mainframe.
* **Questions about the past**: the data as the source had it at a time (from the replica's
  version window).
* **Keeping load off the mainframe**: agents read the replica, never the source.

## How it works

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/agent-data.svg"

<figcaption>The replica is loaded from an unload and kept current from the source's change log;
each agent reads it through its own agent PSB.</figcaption>
</figure>

1. The IMS databases are loaded into OliviaDB from an HD unload, then kept current by applying
   the source's data capture log ([Embedding the DL/I layer](integration.md)).
2. Each agent gets an agent PSB: the segments and fields it sees (`SENSEG`, `SENFLD`), which rows
   (`ROWS`, for example its own branch, taken from the user's token), and which values are
   masked (`MASK`, `PDATA`).
3. The agent connects over MCP ([MCP server](mcp.md)) and uses the tools `memory_browse`
   (catalog and navigation), `data_recall` (search) and `data_watch` (changes). Values come
   back decoded: EBCDIC as text, packed and zoned decimal as numbers.

## What feeds the replica

Changes reach the replica in one of two ways:

* `oliviadb apply` applies a file of committed changes in the portable change format
  (`spec/change-file-format.md`) while no server has the replica open: one process opens a store
  at a time, so stop the agent server, apply, and start it again. Watches made before the
  restart are gone; make them again.
* A program of your own that embeds both the replica and the agent server applies the changes
  itself and calls `Server::poll` after each batch. IMS log records with data capture records
  are applied by the library calls `oliviadb_apply_capture_log` (C) and
  `System::apply_changes` ([embedding](integration.md)). Watches report changes while the replica
  is served this way.

`oliviadb-agent-server` and `oliviadb-agent-mcp` do not read a change log themselves, so under
them a watch has no events until your program applies changes.

## Start

The Enterprise binary `oliviadb-agent-mcp` serves one agent over stdio:

```text
oliviadb-agent-mcp --replica DIR --library DIR --agent-psb FILE --dir DIR --tenant T \
  --principal P [--user branch=NORTH,...] [--scopes read,write]
```

| Flag | Means |
|---|---|
| `--replica` | the replica's store (the DL/I databases loaded and kept current) |
| `--library` | the DBD and PSB library the databases were defined with |
| `--agent-psb` | the agent PSB (below) |
| `--dir` | the agent's own memory directory |
| `--tenant`, `--principal` | the agent's identity |
| `--user` | the acting user's attributes, for `$USER.<attribute>` in `ROWS` |
| `--scopes` | the tool groups offered: `read` (default), `write` (`--profiles` is a deprecated alias; `--profiles memory` enables `write`) |

Over the network, `oliviadb-agent-server` serves the same tools at `POST /mcp` with the user's
attributes taken from the exchanged OAuth token.

**Without a replica** (open `oliviadb-server`, see
[Open core and Enterprise](#open-core-and-enterprise)): DL/I databases the server serves read only
under view PSBs (the `dli` section's `views`, with `SENFLD`, `ROWS` and `MASK`) are read over MCP with
the tool `dli_read`, and the data an OliviaDB schema describes with `aggregate_read`,
`aggregate_lookup`, `aggregate_search` and `aggregate_txn` under the caller's access profile:
the same answers as `GET /v1/dli/...` and the native routes give that caller ([MCP server,
"Data of the server"](mcp.md#data-of-the-server)). `"mcp_data": false` in the server's
configuration turns these tools off; the routes stay.

## Open core and Enterprise

Both read IMS data through the same PSB statements and the same policies. They differ in where
the data is and in what the agent can do with it.

| | Open core (`oliviadb-server`) | Enterprise (`oliviadb-agent-server`, `oliviadb-agent-mcp`) |
|---|---|---|
| Data read | the DL/I databases the server holds and serves to programs | a replica: an IMS unload loaded, then kept current from the source's data capture log |
| The agent's definition | a view PSB per tenant and principal in `dli.views`: `SENSEG`, `SENFLD`, `ROWS` (a fixed value, or `$USER.<attribute>` from the caller's key or token), `MASK` (`REDACT`, `TOKEN`, `PARTIAL`) | the same statements; the agent PSB is chosen by the caller's principal and the user attributes come from the exchanged OAuth token |
| Field names | the copybook's, from `dli.mapping` (`oliviadb codegen --emit-json`), also in HTTP, MCP and SQL; a mask or a `SENFLD` names a copybook field | the same, and the semantic catalog (`oliviadb-catalog`: meanings, 88-level values, the programs that touch a segment) |
| MCP tools | `dli_read` (a path, `tree`, `limit`, `after`), with `GET /v1/dli/...` as its route | `memory_browse` (catalog and navigation), `data_recall` (search), `data_watch` (changes), reads `?as_of=` |
| Other protocols | HTTP and SQL (PostgreSQL protocol) under the same view PSBs; `PDATA` is refused at start-up on the HTTP/MCP views | the agent server's network API, with the tools above at `POST /mcp` |
| Writes | none over MCP and HTTP; SQL users under a PSB with `PROCOPT=I`, `R`, `D` or `A` write as DL/I calls | none |

The [CardDemo example](carddemo-ims.md) uses only the left column: a read-only key with a view PSB,
a `MASK` of one copybook field, `dli_read`. What is out of the left column is the replica and
what is built on it.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-migrate skill, write an agent PSB for a branch assistant over my CUSTDB
    DBD: the CUST and ACCT segments, rows limited to the user's branch, the tax id redacted and
    the name shown partly. Then run oliviadb-agent-mcp with it and check, for two users of
    different branches, that each sees only its own customers and never a full tax id.
    ```

## Reference

### What an agent gets


The IMS databases replicated into OliviaDB (initial load from an HD unload, then the data
capture log applied, [`integration.md`](integration.md)) are served read-only through the
MCP server:

| | |
|---|---|
| catalog | `memory_browse CATALOG`, resource `oliviadb://<tenant>/CATALOG`: databases, segment types, their parent, key field, fields with types, meanings and conditions, programs that read or change them (when a semantic catalog is loaded) |
| navigation | `memory_browse CUSTDB/CUST` (roots, paged), `CUSTDB/CUST=C001` (a segment and its child types), `CUSTDB/CUST=C001/ACCT` (children), `.../NOTE[2]` (unkeyed twins by position), `?as_of=<source store-clock time>` (as the source had it then, from the version window), `?page=<cursor>&limit=n` |
| search | `data_recall` (query, budget): the best segments as compact lines with their paths |
| watch | `data_watch` (path prefixes): a watch resource that collects the changes applied to the replica that the agent can see, read with `resources/read`; its cursor is a source time (the IMS log time of the last unit seen). A watch lives in the server process that made it ([what feeds the replica](#what-feeds-the-replica)) |

Values are decoded: character fields as text (EBCDIC converted), packed and zoned
decimal and binary as numbers with their sign (and scale, from a semantic catalog), other
bytes as `x:` hexadecimal. Keys appear in paths as decoded text when that text encodes
back to the same bytes, else in `x:` form.

Binary: `oliviadb-agent-mcp --replica DIR --library DIR --agent-psb FILE --dir DIR --tenant T
--principal P [--user branch=NORTH,...] [--scopes read,write]` (stdio; `--profiles` is a
deprecated alias).

### Agent PSBs

An agent PSB is PSBGEN source plus three OliviaDB statements in the same format:

```
         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=G,KEYLEN=8
         SENSEG NAME=CUST,PARENT=0
         SENFLD NAME=CNO,START=1
         SENFLD NAME=NAME,START=5
         SENFLD NAME=TAXID,START=15
         SENSEG NAME=ACCT,PARENT=CUST
         PSBGEN LANG=COBOL,PSBNAME=AGTKYC
         ROWS  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=BRANCH,OP=EQ,         X
               VALUE=$USER.BRANCH
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=TAXID,HOW=REDACT
         MASK  DBDNAME=CUSTDB,SEGMENT=CUST,FIELD=NAME,HOW=(PARTIAL,3)
         PDATA DBDNAME=CUSTDB
         END
```

`ROWS`, `MASK` and `PDATA` are not statements of a PSB that programs run: keep an agent PSB out of
the DL/I library (`dli.library`), which refuses it; the server takes it from `dli.views`.

* **SENSEG / SENFLD**: the segment types and fields the agent sees. A field of the
  segment's layout is visible when its bytes lie within the sensitive fields;
  `PROCOPT=K` on a SENSEG shows its key only. `SENFLD` is no way to hide a key from `/v1/dli`: a key left out of `SENFLD` still stands in the node's path, as DL/I returns it in the key feedback area; to withhold it, `MASK` it. Only reading: PROCOPT may hold G, O and P
  (K on SENSEG); I, R, D, A, L are refused. PROCSEQ, logical and index databases, DEDB,
  MSDB and GSAM PCBs are refused for now.
* **ROWS**: row predicates (OP=EQ, NE, IN; VALUE a value, a list, or `$USER.<attribute>`
  of the acting user, from the exchanged token's claims). A predicate is on a segment with
  a unique sequence field (the root, typically) and guards it and everything below it; with
  `OP=EQ` or `OP=IN` on a child segment, what does not have the field is hidden too, the
  segments above it included ([row rule](sql.md#a-row-rule));
  a rule never shows a segment whose field it cannot judge: a variable-length segment too short
  for the field (also one cut in the middle of it), a REDEFINES field of another variant, or bytes
  that are no value of the field are hidden under NE as under EQ and IN, and so is everything
  under it;
  all predicates of a database must hold; the fields may be outside SENFLD (a branch code
  the agent is not shown). A database without ROWS is refused unless it says
  `ROWS DBDNAME=..,ALL=YES`. A user without the attribute sees nothing (fail closed).
* **MASK**: `REDACT`, `TOKEN` (a keyed pseudonym: equal values, equal tokens),
  `(PARTIAL,n)` (the last n characters; `n` must be less than the field's length so at least one
  character is masked, otherwise the start refuses the PSB). In IMS, SENFLD only includes or
  excludes a field; masking is OliviaDB's extension.
* **Fields of a copybook mapping.** Where the server has a `dli.mapping`
  ([network API](network-api.md), `dli`), SENFLD and MASK may name any field of the
  copybook, not only the DBD's FIELD statements (`SENFLD NAME=PA-AUTH-ORIG-DATE,START=...`,
  `MASK ... FIELD=PA-CARD-NUM,HOW=(PARTIAL,4)`; START= is read as a PSB statement needs it,
  the field is found by name). The same bytes under another name (a REDEFINES, an overlapping
  field) are masked too, as `REDACT`. A mask or grant of the view changes what that view
  principal's HTTP, MCP, native and SQL reads show; a DL/I program on the same store runs
  under its own PSB and reads the stored bytes. A MASK statement is longer than column 71
  of a card: end the first line with a comma, put a character in column 72 and continue in
  column 16. An agent PSB with a line that column 71 would cut, or a character in column 72
  with no continuation line after it, is refused with the line number; in a DBD or a program's
  PSB the line is read by the columns and a warning names it. A masked numeric
  field is `text`; a mask shows the field's value as text (`000000042` of a PIC 9(9) is `42`).
* **PDATA**: character fields pass through the personal-data masker the host gives the
  view (`oliviadb_memory::text::TextMasker`); refused without one (the `oliviadb-agent-mcp` binary
  has none yet).

The statements compile to the open part's policy model: one `Policy` per database,
types `SEG`, fields `SEG.FIELD`, the same predicates, visibility and masks as agent
memory uses.

### What does not leak (tested)

The view PSB masks apply to replica segments, not to agent-state documents. Agent state
has its own [caller-scoped masking rules](agent-memory.md#agent-state).

The network API's `/v1/dli` (HTTP and the native protocol) names such a segment the same way: `~...`
in `path`, `key` and `next` when the view masks the key field. A name reads the node again for the
same principal and view; a new answer gives the same node a new name, so keep no name as an
identifier. A key field that `SENFLD` only leaves out is still in paths and `key` objects, as it is
in a DL/I program's key feedback area: to withhold a key, `MASK` it (the server warns at its start).

An Enterprise test checks, for agents of two branches and an operations agent:

* a segment outside the row predicate, its dependents, a database or type outside the
  PSB give the same "not found" as a key that does not exist;
* masked values are not in any result, and searching for them (tax ids, full names
  partly shown, the branch that drives the predicate, other branches' customers and
  their notes) finds nothing: the search index is built from what the agent sees, per
  agent view, never from raw data;
* in this agent view (not on `/v1/dli`, see above) a segment whose key is masked or not visible is addressed by an opaque sealed name
  (`CUST=~...`); its raw key is refused as an address (no "does this number exist"
  test); names are bound to database, type and the server's key;
* derived values (an 88-level meaning) are shown only when their source field is, are
  redacted when it is masked, and the catalog drops the source's value list then;
* page cursors are sealed (no count of hidden segments) and bound to their listing;
* watches report a change only when what the agent sees changed: a replace of a masked
  field only is not reported, a segment entering or leaving the predicate is reported as
  an insert or a delete, other branches' changes are not reported;
* completion offers database and segment names, never values.

### Lag

The replica measures how far it is behind its source from the change stream itself. Each
unit of work applied records its source time (the commit time in the data capture record)
and the time it was applied here; every read of the feed records the time it was read,
whether it brought units or not (`System::replica_lag`, `oliviadb_dli::capture::Lag`):

* the **delay** of the newest unit is its applied time minus its source time;
* the **lag** is that delay while the feed was read within the feed timeout (a live feed
  that brings nothing new means the source had nothing new), and **unknown** before the
  first unit and while the feed is silent for longer than the timeout.

Source times are converted to Unix time by the configured clock: `"source_clock":
"store-clock"` (the default; bit 51 counts microseconds since 1900-01-01, with
`"source_clock_offset_ms"` for a source clock that runs ahead of UTC), `"unix-ms"` or
`"unix-us"`; `"feed_timeout_ms"` (default 10000). The measurement is only as good as the
agreement of the two clocks; a negative delay (the clocks disagree) counts as no lag.

Access profiles use it (`spec/schema.md` 6): the replica is a follower, so `consistency
strong` is refused (503), `follower max_lag d` is served while the lag is known and at most
`d` (503 otherwise), `follower` without a bound always. Operators see each database's lag,
the newest unit's delay, when it was applied and when the feed was last read in `GET
/v1/admin/stats` (`replica_lag`) and on the console's statistics tab. Enterprise
tests check this.

### Open

* The search index lives in process memory per agent view (rebuilt at start by a scan,
  then kept current from the change journal); lexical (BM25) only.
* A change of a twin without a unique key is reported at the listing path of its type
  (the data capture record does not say which twin); ancestors with non-unique keys are
  taken as the first twin with that key.
* Reads as of a source time use the version window (`System::retain_versions_from`); the
  search index is current only.
* Notifications go out when the stdio server handles a message (`Server::poll`).
* Opaque names are deterministic per server key (`AgentView::set_key`; the binary derives
  it from the master key): equal keys give equal names, by design, as for TOKEN masks.
