# Upgrading to 0.7.1

This page lists the answers that changed between 0.7.0 and 0.7.1 and can matter to an
application or a script.

The client libraries have [their own upgrade page](upgrade-sdk-0.7.1.md).

## Records stored before a field was renamed or removed

A field keeps its number through `renamed from`, but 0.7.0 and earlier answered a record stored
before the change under the name it was written with. 0.7.1 reads it by number:

* reads, lists, lookups, filters, ordering, writes, SQL and the binary protocol show it under the
  new name, and the answer's `layout` is the deployed one;
* a removed field is no longer answered for a record that still holds it;
* a field with a lifetime (`expires`) is read from old records too, so a record that outlived it
  under the old name expires now;
* the change stream still shows a version under the names, and the layout id, it was written with.

A client that asks for the old name no longer finds it. The store needs no rewrite and its format is
unchanged.

At the first start, an index over a field that had another name is built again. Until it is
complete, the lookups and writes that need that index answer 503 `index-building` (retryable; the
answer names the `index`); everything else serves. Writes that a
`unique` index checks are among them: on a large store, plan for it. The server's log says
`index_build` with the number of records examined, and a server stopped during the build goes on
where it was. Then run `GET /v1/admin/check`: an `index-conflict` finding names two records that
have one value of a `unique` index; change or delete either of them. The other one has the value
from that same commit on.

A server of 0.7.0 still opens the store. It builds those indexes again its own way, without the old
records, and 0.7.1 builds them once more when it next starts. In a pair with a standby, upgrade
both before the next failover.

## Records written before a field with a `backfill` existed

This concerns a store whose deployed schema has a field with a `backfill` clause, and only its records
that were written before that field was added and not since. 0.7.0 and earlier answered such a record with the type's
empty value (`""`, `0`, `false`, `1970-01-01`) where the [schema language](schema-language.md) promises
the backfill, and an index that was there before the field became required did not find the records
that read the backfill. 0.7.1:

* gives the backfill value in every reader: reads, lists, lookups, filters, SQL, the binary protocol,
  exports, preconditions and `rows` predicates. An answer for these records changes, and a `rows`
  predicate on the field may show or hide them;
* stores the backfill value when such a record is next written, and `add` counts from it;
* builds the indexes that hold the field again at the first start, as above: 503 `index-building`
  until each is complete. If a `unique` index then has two records with one value, the start or
  `GET /v1/admin/check` names them;
* does not change a stored value. An update of such a record by an earlier release stored the
  empty value in the field; it cannot be told from one that a program chose, and it stays.

To see which records are concerned, export the type with `oliviadb export`: each record has its
`layout`, and `GET /v1/layouts/<layout>` lists the fields of that layout. A record whose layout lacks the
field reads the backfill from now on. One whose layout has the field and that holds an empty value
stored it: set it again if no program meant it.

A server of 0.7.0 still opens the store, and answers as it did before.

## Look for records that lost fields in 0.7.0 and earlier

In 0.1.0 to 0.7.0, after a transaction that was rolled back, the first transaction that wrote
another record type could store a record without some of its fields and answer success
([GHSA-9jxr-hf33-pjpx](https://github.com/OliviaDB/oliviadb/security/advisories/GHSA-9jxr-hf33-pjpx)).
0.7.1 does not do this. The upgrade does not repair a record that was stored this way, and
`oliviadb check` does not report it.

Only the first records of a type after its deployment can be concerned. For each type, and each
field your application always fills in, list the records without it:

```
GET /v1/aggregates/<Type>?where={"<field>":{"eq":null}}&limit=100
```

Follow `next` until it is `null`. For a required number look for `{"eq":0}`, for a required text
for `{"eq":""}`. The advisory says what cannot be found.

## Large transactions that return values

A transaction with hundreds of operations on a type with many fields takes longer than in 0.7.0
when it returns values or reads back what it wrote. With 512 operations on a type with 103 fields:

| Transaction | 0.7.0 | 0.7.1 |
| --- | --- | --- |
| nothing returned | same | same |
| one field returned | 15 ms | 17 ms |
| `returning: true` | 20 ms | 35 ms |
| the first transaction that writes the type, inserts and updates of the same records | 70 ms | 119 ms |

Return only the fields you use.

## `expires`: 1970-01-01T00:00:00Z is no expiry

A record whose expiry field is exactly `1970-01-01T00:00:00Z`, the empty value of a timestamp, no
longer expires, also with `expires DURATION after`: the value stands for "no value" in records older
than the field. A program that writes it to end a record writes the current time instead, or deletes
the record. If you add `expires` on a field that has a `backfill`, see
[expiry](schema-language.md#expiry).

A record that was removed before the upgrade is not brought back by it. While the
[history](operations.md#how-long-history-is-kept) is kept (30 days unless configured), read the record with
`as_of` a version from before its removal and insert it again; a backup from before holds it too.

## `oliviadb check --server-dir` reports unique index conflicts

The offline check now lists what `GET /v1/admin/check` calls `index-conflict`: two records with
one value of a `unique` index that an earlier release did not build. With `--json`, each warning
carries its own finding code (`index-conflict`, `state-too-deep`, `storage`, or offline only `schema`) once, matching
`GET /v1/admin/check`. It is a warning, so such a
data directory now ends the command with exit 1 where 0.7.0 answered 0 (damage is still 3). A
script that expects 0 sees it. The message names both records: start the server, change the value
of one of them or delete it, and run the check again
([indexes](indexes.md#an-index-added-by-an-earlier-release)).

## Options of other commands on `schema`, `codegen` and `profile check`

`schema check`, `fmt`, `json`, `export`, `plan`, `lock`, `codegen` and `profile check` took the
options of other commands and ignored them: `schema fmt FILE --out other.olv` printed to standard
output and wrote no file. They still do, with the same exit code, and now name the option in a
warning on standard error. 0.8.0 will refuse such a command (exit 2): take the option out of
scripts that show the warning.

`oliviadb check --server-dir` of a directory with data and no `memory/FORMAT` ends with a warning
and exit 1, not `clean`: the server does not start on such a directory. That is a directory
of 0.4.0 or earlier that was never upgraded, or one whose file was lost: every server from 0.5.0 writes
the file at its start, also one that never used agent memory, so those are reported as before.

## Replacing an `--out` file warns, and takes `--force`

`oliviadb bulk convert`, `oliviadb export` and `oliviadb layouts copybook` (and `layouts show`)
replace an existing `--out` file as in 0.7.0, and now say so on standard error. 0.8.0 will refuse
it without `--force`, which 0.7.1 already takes: add it to a script that writes the same file on
every run.

## DL/I: offline commands take the randomizing module and name what they did not read

`oliviadb check`, `extract`, `load`, `apply`, `layouts` and `restore --lib` take `--randomizer
NAME=LIB` and `OLIVIADB_DLI_RANDOMIZERS`, as `serve` and `oliviadb-dlirun` do
([the routines](operations.md#the-installations-randomizing-routines)).

0.7.0 had no way to give a module to these commands, and `check --remove-bad-paths` (dry run or
`--out`) passed over a database it could not open: it said `0 segments can be removed` and ended
with exit 0. If you ran the [one-time check of an old store](upgrade-0.7.md#check-old-dli-stores)
on a store with an HDAM, PHDAM or DEDB database, run it again with 0.7.1 and the module.

What a script can see:

* The repair and its dry run name each database that has data and was not read, and end with
  exit 3. A database is not read when its DBD is in none of the `--lib` directories, when it
  cannot be opened (a module not given), or when the module given did not write it. `check` reports
  each as `database-unusable`; before, a database without its DBD was not mentioned.
* A missing randomizing module or a module that does not place the roots where the store holds
  them is refused (exit 3) by these commands (`extract` writes no output file when refused), and
  nothing is changed. A changed RMNAME= (blocks, anchor points) in the DBD is refused the same
  way: unload with the old DBD and load with the new one.
* `restore --lib` ends with exit 3 when a database could not be read: its data is not compared with the backup.

## Small changes of the server API

* `as_of` older than a new data directory's creation is 410 `gone` from the first request; 0.7.0
  answered 404 or an empty list (for a version older than the 30 days kept, only during the first
  second).
* A lookup of an idempotency key by a key without the read scope has an empty `values` where the
  result has one (still no `path`).
* A transaction refused with 413 for a `copy` or `move` says how to do it in parts.
* The messages that refuse a `check` rule or `condition` for its size say to split it.

## DL/I: a database is not opened with a module that did not write it

An HDAM, PHDAM or DEDB database is now compared with its randomizing module when it is opened (the
first 1,000 roots), by `serve`, the server, `oliviadb-dlirun` and programs on the client library or
the embedded engine. 0.7.0 opened it with any module: new roots then went where the writing module
does not look, and reads by key missed the roots already there.

A store that worked with 0.7.0 and its own module opens unchanged. A store that `OLVHASH1` wrote
opens with `OLVHASH1`, by name or under `*`. If a database is refused after the upgrade, its module
or its DBD's `RMNAME=` differs from the one that wrote the roots: see [what to
do](operations.md#a-module-that-did-not-write-the-database). Roots written with two different
modules are found by key only under the one that placed them; `oliviadb check` says how many of the
roots are elsewhere.

## `returning` writes values as a read does

The `values` of `returning` (`insert`, `update`, `put`, on `POST /v1/txn`, the node routes and
`aggregate_txn`) are now written from what was stored. 0.7.0 gave a value back in the form the
request used: an integer above 2^53 - 1 sent as a number came back as a number, which a JavaScript
client reads rounded.

What a script can see: such an integer is a decimal string, and another value can differ in form
from what was sent (`"1.5"` in a `decimal(10, 2)` field comes back as `"1.50"`, a `float64` sent as
`1` as `1.0`). The generated typed clients read an integer in either form. A repeat of a request
that 0.7.0 answered replays 0.7.0's answer.

## Codegen refuses names that did not compile

`oliviadb codegen` now refuses, naming the node types, a schema whose generated code did not
compile or lost a method ([which](typed-clients.md#names-that-collide)). Code that compiled with
0.7.0 is generated as before. Java for two child types such as `Entry` and `Entries` compiles and
is warned of; 0.8.0 will refuse it.

## Reading around an episode

A window around an episode now always holds that episode; when the budget is small, fewer of the
episodes before it are shown and `cut` is true. 0.7.0 could answer without the episode asked for.

## MCP tool groups

`mcp_tools` (server) and `--tools` (`oliviadb-mcp`) are new and optional; without them the same
tools are offered as before. A configuration that names `mcp_tools` does not start on 0.7.0:
remove it before going back.

## MCP texts and offered tools

The descriptions and the server instructions are rewritten; names and parameters are the same.
The instructions no longer demand recall, search and feedback for every task: an application
that relies on that says so in its own system prompt. A caller with `write` and without `read`
no longer has `memory_watch` in its tool list; it could not use it. `server/discover` answers
`cacheScope: private`.

## MCP tool annotations

`state_put`, `state_update` and `memory_consolidate` are now `destructiveHint: true`; `state_put`
and `swarm_heartbeat` are now `idempotentHint: false` (a repeat appends or changes something). A
host may ask before a destructive call, and stops repeating the other two by itself. Names and
parameters are the same.

## Recall with `known_at` gives one value per reader

A recall with `known_at` shows, as a recall without it does, the value of the most specific scope
the reader sees; `alternatives: true` lists the others. 0.7.0 listed the values of all scopes
without saying whose each was.

## `state_delete`: `visibility`, and no longer marked idempotent

`state_delete` of one key takes `visibility` (`private` or `tenant`); send it when you know which
document you mean ([MCP server](mcp.md#state-delete-one)). The answer can now carry
`tenant_document_remains` and, for one key, `expired_removed`: a client that compares the whole
answer must allow them. The tool's `idempotentHint` is now false, so a host that repeats calls by
itself on that hint stops doing so. Without `visibility` the call deletes what it did before.

## A cross-record transaction may write 100 records by default

A transaction of a `txn scope cross` profile that declares no `max` may now write 100 records;
0.7.0 refused more than 16 with 413. The bound is `txn_limits.default_records`, which, when not
written, is the smaller of 100 and `max_records`. To keep the old bound, write
`"txn_limits": {"default_records": 16}` in the server configuration.

## `returning` answers an absent field as `null`

`"returning": true` gave only the fields the node has a value for. It now gives every field the
profile shows, an absent optional one as `null`, as a read of the node does. A member that is not
there means that the profile does not show the field.

## The data catalog for profiles that only write

`GET /v1/data/catalog` now lists an aggregate and a type that the key's profile only writes, and
no longer lists a type that none of its grants covers. A type can have no `fields` member: the
key reads nothing of it.

## SQL

`DISCARD ALL`, `DISCARD PLANS`, `DISCARD SEQUENCES` and `DISCARD TEMP` (`DISCARD TEMPORARY`) answer
their own command tags, and `RESET` answers `RESET`, as PostgreSQL does (not `SET` or `DISCARD`).

`oliviadb-sql-server` names any unknown key at the top level or in an entry of `users` in a
warning on standard error at start (without its value) and still starts; from 0.7.2 a
configuration with an unknown key is refused.

## Agent memory

* A retraction makes the claims that the retracted one had ended hold again. A claim retracted
  by an earlier release stays as it was: write the value again to make it current.
  The memory change stream has a `replace` record for each claim that holds again.
* A search with `alternatives` puts the more specific scope first among equal scores.
* `memory_recall` with `alternatives` says in its text whose each value is, where the values of
  one attribute come from more than one scope.

## DL/I: the Q command code reserves segments

For online programs (`oliviadb_set_online`) and BMPs (`oliviadb_set_bmp`) Q reserves the segment
until DEQ or the commit point; before, it was accepted and reserved nothing. A host that already
makes either call now gets the reservations, and U0779 when a program holds more than the PSB's
`MAXQ`. A PSB without `MAXQ` reserves and is warned about (IMS would end the program). A Q without
a lock class is status `GL` (it was `AJ`) on full function. Batch programs ignore Q as before.

## DL/I client mode: more connections

`liboliviadb_dli` bound to a DL/I server opens a connection for each scheduled program (two with
read-ahead), not one for the system handle, and keeps up to 8 for later programs. Check the
server's `native_limits.max_connections` and `max_connections_per_address` against that
([client mode](integration.md)). The server does not need an upgrade for this.
At the server's limit a program gives up read-ahead, then waits for a free connection
(`schedule_timeout_ms` bounds the wait). With several programs on one handle,
`oliviadb_outcome` refuses rather than choose between two programs' commit points: ask
`oliviadb_program_outcome` (C ABI 24; `Program.outcome()` in Python, Java and Node).

## Converting DL/I data between EBCDIC and ASCII

`bulk convert` and `bulk load` take text or bytes from the `FIELD` statement, not from the value.
A conversion that met control characters, or HIGH-VALUES without `--high-values keep`, now stops
and names the fields. Check files converted by an earlier version
([how](mainframe/data.md#files-converted-by-an-earlier-version)).

## Databases with EBCDIC key order

A store that holds a database loaded with `--key-order ebcdic` cannot be opened by 0.7.0 or
earlier ([the setting](mainframe/target.md#keep-the-ebcdic-order)). Take the backup you would go
back to before the load.

## Embedded engine

The embedded engine answers agent memory, agent state, watches and the change stream, where it
answered 404. A program that took 404 to mean "not here" must ask another way. A forked child
process is refused.

The embedded C ABI is version 2. A binding made for version 1 refuses the new library: update the
package and the library together. The libraries are larger (on macOS arm64 about 15 MB).

## The image checks a key written into the volume

The image refused a short `OLIVIADB_API_KEY` or `OLIVIADB_ADMIN_KEY` since 0.7.0 but took whatever
`/data/api-key` or `/data/admin-key` held. It now applies the same rules to the files: with a key
shorter than 16 characters, or with a blank before or after it, the container ends at its start
with exit status 2 and names the file. A key that the image generated passes. Before the upgrade,
if you wrote such a file yourself, put a random value of at least 16 characters into it
(`openssl rand -hex 24`) and give it to the clients.

## Input and configurations that are now refused

* `oliviadb load --format ims-unload`, `System::import_database*`, `load_chunk` and
  `replace_records` (`oliviadb_replace_records`) refuse a segment whose length is not what the
  DBD gives: fixed `BYTES=`, or for a variable-length segment what its size field says, at most
  the maximum and reaching the sequence field. 0.7.0 stored it, and `oliviadb check` then
  reported `bad-length`. Padding after a segment in an HSAM data set of fixed-length records is
  still cut off.
* `oliviadb apply` refuses a change whose `ckey` is longer than the parents' keys, or is not
  empty for a root (exit 1; its unit of work is not applied). 0.7.0 ignored the surplus.
* An agent PSB with `HOW=(PARTIAL,n)` on a field of at most `n` characters stops the start:
  the field was shown whole. Use a smaller `n` or `REDACT`.
* A connection that has sent no request `header_timeout` (10 s) after it was made is closed,
  HTTP/2 included; 0.7.0 kept some of them for the idle timeout. A client that connects ahead
  of its first request reconnects.
* Enterprise: `oliviadb-migrate load --format hd|hisam|shisam` refuses an input that is not in
  key order; `--unsorted` loads it as 0.7.0 did. The MSDBINIT loader refuses an empty input, an
  unknown record type, a segment count that differs from the records present and a segment of
  another length than the DBD's. A data capture log record without a readable change section is
  refused.

## SQL: a damaged record that a row rule hides

Under a `ROWS` rule on the root segment, SQL answered `XX001` for a damaged database record that the
rule hides. It now answers no rows, as for an absent record and as HTTP, the binary protocol and MCP
do. A damaged record the user sees is refused as before, and `oliviadb check` still names the damage.

## A similar name and an entity without a record

A similar name joins an existing entity only if that entity has a record the caller can read; to join
two names otherwise, declare one as an alias of the other (`POST /v1/admin/memory/aliases`,
`memory_add_alias`, admin).

## Offline commands and a damaged data directory

`oliviadb pitr begin`, `archive` and `end` now refuse a server's data directory that a newer
version wrote, or whose `memory/FORMAT` cannot be read, as the server's start and `upgrade` do.

A command that writes a server's data directory (`schema apply`, `migrate`, `load`, `apply`,
`serve`, `check --remove-bad-paths`, `pitr`, `backup`, `upgrade`, `oliviadb-server memory-index`,
`oliviadb-mcp`) now checks the directory against its last orderly stop marker before acting, as
the server's start does, and refuses with the same message when a log or manifest holds less than
recorded, leaving the directory unchanged. Nothing changes for a directory that the server starts
on, or after a crash.

What changes compared to 0.7.0:

* `oliviadb backup` on such a stopped directory is now refused, where 0.7.0 took a backup. For a
  rescue of the stopped directory as it is, make a plain file copy of it; to back up what is left,
  follow [operations](operations.md#damaged-after-stop) on a copy before running `backup`.
* `oliviadb check --server-dir --online` on a stopped directory with this condition now reports the
  finding (exit 3) instead of reporting clean (exit 0).

## Deprecated names

These work as before. The command-line tools, `oliviadb-mcp` and the server say so on standard error
or in the log where the table says "warns"; in the OpenAPI document and the MCP tool schemas the
others are marked `deprecated`. The client libraries' names are in
[upgrading the clients](upgrade-sdk-0.7.1.md#deprecated).

| Deprecated | Use | |
|---|---|---|
| `oliviadb codegen --api 1`, also the default without `--api`, for Python, TypeScript and Rust | your classes as the model, or `--api 2` | warns |
| `POST /v1/aggregates:batch-get` | `POST /v1/aggregates:batchGet` | |
| `state_put` `expected_version` | `expected_revision` | |
| `memory_read` `before`, `after` | `before_count`, `after_count` | |
| the `profile` argument of the MCP read and transaction tools | `explain` | |
| `oliviadb-mcp --profiles` | `--scopes` | warns |
| the key scope `memory`, in `--scopes` or `api_keys[].scopes` | `write` | warns |

